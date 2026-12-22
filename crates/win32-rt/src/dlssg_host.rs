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
//!    MFG), driver version `580.88`, `NvAPI_D3D12_IsFatbinPTXSupported`, and the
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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::misc::nvapi64::with_dlssg_call;
use crate::misc::nvngx_dlss::{
    alloc_raw_params, destroy_raw_params, param_get_i, param_get_ptr, param_get_ui, param_reset,
    param_set_f, param_set_i, param_set_ptr, param_set_ui, param_set_ull,
    NVSDK_NGX_FEATURE_FRAME_GENERATION, NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION,
    NVSDK_NGX_FEATURE_SUPER_SAMPLING, NVSDK_NGX_RESULT_SUCCESS,
};

/// Which NVIDIA NGX snippet DLL / feature to discover and host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NgxKind {
    SuperResolution,
    RayReconstruction,
    FrameGeneration,
}

impl NgxKind {
    fn dll_name(self) -> &'static str {
        match self {
            Self::SuperResolution => "nvngx_dlss.dll",
            Self::RayReconstruction => "nvngx_dlssd.dll",
            Self::FrameGeneration => "nvngx_dlssg.dll",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::SuperResolution => "dlss",
            Self::RayReconstruction => "dlssd",
            Self::FrameGeneration => "dlssg",
        }
    }

    fn feature_id(self) -> u32 {
        match self {
            Self::SuperResolution => NVSDK_NGX_FEATURE_SUPER_SAMPLING,
            Self::RayReconstruction => NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION,
            Self::FrameGeneration => NVSDK_NGX_FEATURE_FRAME_GENERATION,
        }
    }

    fn env_mode(self) -> &'static str {
        match self {
            Self::SuperResolution => "PORT_DLSS",
            Self::RayReconstruction => "PORT_DLSSD",
            Self::FrameGeneration => "PORT_DLSSG",
        }
    }

    fn explicit_dll_env(self) -> Option<PathBuf> {
        let keys: &[&str] = match self {
            Self::SuperResolution => &["PORT_DLSS_DLL", "PORT_DLSS_PATH", "PORT_DLSS45_DLL", "PORT_DLSS45_PATH"],
            Self::RayReconstruction => &["PORT_DLSSD_DLL", "PORT_DLSSD_PATH"],
            Self::FrameGeneration => &["PORT_DLSSG_DLL", "PORT_DLSSG_PATH"],
        };
        for key in keys {
            if let Some(v) = std::env::var_os(key).filter(|s| !s.is_empty()) {
                return Some(PathBuf::from(v));
            }
        }
        None
    }
}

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

fn parse_tri_env(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let t = v.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return None;
    }
    Some(!matches!(
        t.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    ))
}

/// True when `path` is a real x86-64 PE DLL large enough (`>= 64 KiB`) to hold
/// an NVIDIA NGX snippet (filters out 0-byte or tiny synthetic placeholder files).
fn is_real_ngx_dll(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 64 * 1024 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 64];
    if f.read_exact(&mut dos).is_err() || &dos[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if pe_off + 6 > meta.len() {
        return false;
    }
    if f.seek(SeekFrom::Start(pe_off)).is_err() {
        return false;
    }
    let mut hdr = [0u8; 6];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    &hdr[0..4] == b"PE\0\0" && u16::from_le_bytes([hdr[4], hdr[5]]) == 0x8664
}

/// Search `roots` (direct entries first, then a bounded breadth-first scan up
/// to depth 8 / 16,384 entries, skipping symlinks) for `file_name` passing
/// [`is_real_ngx_dll`].
fn discover_dll_in_roots(roots: &[PathBuf], file_name: &str) -> Option<PathBuf> {
    const MAX_DEPTH: usize = 8;
    const MAX_ENTRIES: usize = 16_384;
    let mut queue = std::collections::VecDeque::new();
    let mut visited = std::collections::HashSet::new();
    for r in roots {
        if !r.is_dir() {
            continue;
        }
        let direct = r.join(file_name);
        if is_real_ngx_dll(&direct) {
            return Some(direct);
        }
        if let Ok(canon) = std::fs::canonicalize(r) {
            if visited.insert(canon) {
                queue.push_back((r.clone(), 0usize));
            }
        }
    }
    let mut scanned = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if depth > MAX_DEPTH || scanned >= MAX_ENTRIES {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in rd.flatten() {
            scanned += 1;
            if scanned > MAX_ENTRIES {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            if ft.is_file() {
                if name.to_string_lossy().eq_ignore_ascii_case(file_name) {
                    let p = entry.path();
                    if is_real_ngx_dll(&p) {
                        return Some(p);
                    }
                }
            } else if ft.is_dir() && depth < MAX_DEPTH {
                let ns = name.to_string_lossy();
                if matches!(ns.as_ref(), ".git" | "node_modules" | "__pycache__") {
                    continue;
                }
                subdirs.push(entry.path());
            }
        }
        subdirs.sort();
        for sd in subdirs {
            if let Ok(canon) = std::fs::canonicalize(&sd) {
                if visited.insert(canon) {
                    queue.push_back((sd, depth + 1));
                }
            }
        }
    }
    None
}

fn exe_dir_to_roots(dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![dir.to_path_buf()];
    let name_lower = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default()
    };
    let mut push_unique = |p: &Path| {
        if p.components().count() >= 3 && !roots.iter().any(|r| r == p) {
            roots.push(p.to_path_buf());
        }
    };
    let leaf = name_lower(dir);
    let is_arch_bin = matches!(leaf.as_str(), "win64" | "x64" | "x86_64" | "bin" | "bin64" | "shipping");
    if is_arch_bin {
        if let Some(p1) = dir.parent() {
            push_unique(p1);
            let p1_name = name_lower(p1);
            if matches!(p1_name.as_str(), "binaries" | "bin" | "bin64") {
                if let Some(p2) = p1.parent() {
                    push_unique(p2);
                    // Unreal layout: `<GameRoot>/<Project>/Binaries/Win64/` with sibling `Engine/`.
                    if let Some(p3) = p2.parent() {
                        if p3.join("Engine").is_dir() {
                            push_unique(p3);
                        }
                    }
                }
            }
        }
    }
    roots
}

fn discovery_roots() -> (Vec<PathBuf>, bool) {
    let mut roots = Vec::new();
    let mut loader_ready = false;
    if let Some(loader) = crate::try_loader() {
        loader_ready = true;
        if let Some(win_exe) = loader.module_path(None) {
            if let Some(host_exe) = crate::path::to_host(&win_exe) {
                if let Some(dir) = host_exe.parent() {
                    roots.extend(exe_dir_to_roots(dir));
                }
            }
        }
    }
    for key in ["PORT_GAME_DIR", "AW2_GAME_DIR"] {
        if let Some(v) = std::env::var_os(key).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(v);
            if !roots.contains(&p) {
                roots.push(p);
            }
        }
    }
    (roots, loader_ready)
}

fn discovery_cache(kind: NgxKind) -> &'static OnceLock<Option<PathBuf>> {
    static SR: OnceLock<Option<PathBuf>> = OnceLock::new();
    static RR: OnceLock<Option<PathBuf>> = OnceLock::new();
    static FG: OnceLock<Option<PathBuf>> = OnceLock::new();
    match kind {
        NgxKind::SuperResolution => &SR,
        NgxKind::RayReconstruction => &RR,
        NgxKind::FrameGeneration => &FG,
    }
}

/// Resolve the host path to an NVIDIA NGX snippet DLL (`PORT_DLSS{,D,G}_DLL`
/// override, otherwise auto-discovered from the game executable directory, its
/// parent, and `PORT_GAME_DIR`).
pub fn discover_dll(kind: NgxKind) -> Option<PathBuf> {
    if let Some(p) = kind.explicit_dll_env() {
        return Some(p);
    }
    let cache = discovery_cache(kind);
    if let Some(hit) = cache.get() {
        return hit.clone();
    }
    let (roots, loader_ready) = discovery_roots();
    let found = discover_dll_in_roots(&roots, kind.dll_name());
    if let Some(ref p) = found {
        log::info!(target: "d3d", "{}: auto-discovered {}", kind.tag(), p.display());
    }
    if loader_ready {
        let _ = cache.set(found.clone());
    }
    found
}

/// True when hosting the real NVIDIA NGX snippet DLL for `kind` is enabled
/// (`PORT_DLSS{,D,G}` = `1`, explicit DLL override set, or `auto` with a real
/// DLL discovered in the game directory).
pub fn kind_enabled(kind: NgxKind) -> bool {
    if let Some(b) = parse_tri_env(kind.env_mode()) {
        return b;
    }
    if kind.explicit_dll_env().is_some() {
        return true;
    }
    discover_dll(kind).is_some()
}

/// True when the real `nvngx_dlssg.dll` host is enabled (explicitly or via `auto` discovery).
pub fn is_enabled() -> bool {
    kind_enabled(NgxKind::FrameGeneration)
}

/// True when real DLSS Super Resolution (`nvngx_dlss.dll`) is enabled (explicitly or via `auto`).
pub fn sr_enabled() -> bool {
    kind_enabled(NgxKind::SuperResolution)
}

/// True when real DLSS Ray Reconstruction (`nvngx_dlssd.dll`) is enabled (explicitly or via `auto`).
pub fn rr_enabled() -> bool {
    kind_enabled(NgxKind::RayReconstruction)
}

/// Register any discovered `nvngx_dlss.dll` with the native Metal DLSS 4.5 engine
/// so explicit `PORT_DLSS45=1` works without `PORT_DLSS45_DLL`.
pub fn register_discovered_sr_with_dlss45() {
    if let Some(p) = discover_dll(NgxKind::SuperResolution) {
        crate::d3d12::cmdlist::dlss45_register_discovered_dll(p);
    }
}

/// True when the discovered `nvngx_dlss.dll` supports native Metal DLSS 4.5
/// (rrlite preset M/L) and the caller requested `auto` (`0`), `L` (`12`), or
/// `M` (`13`). Older DLLs and presets A–K return `false` so callers run the
/// unmodified `nvngx_dlss.dll` via the PTX-to-MSL cubin host instead.
pub(crate) fn try_use_native_dlss45(render_preset: u32) -> bool {
    if !matches!(render_preset, 0 | 12 | 13) {
        return false;
    }
    let Some(p) = discover_dll(NgxKind::SuperResolution) else {
        return false;
    };
    crate::d3d12::cmdlist::dlss45_try_activate_for_dll(&p)
}

/// Resolve the host path to `nvngx_dlssg.dll`.
pub fn resolve_dll_path() -> Option<PathBuf> {
    discover_dll(NgxKind::FrameGeneration)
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

static D3D_DEVICE: AtomicUsize = AtomicUsize::new(0);

/// Record the `ID3D12Device*` provided by `slSetD3DDevice` or `NVSDK_NGX_D3D12_Init*`.
pub(crate) fn set_device(dev: *mut c_void) {
    if !dev.is_null() {
        D3D_DEVICE.store(dev as usize, Ordering::Release);
    }
    if sr_enabled() || crate::d3d12::cmdlist::dlss45_enabled() {
        register_discovered_sr_with_dlss45();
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
        1 if trimmed.contains("Error:") => log::warn!(target: "d3d", "dlssg-dll: {trimmed}"),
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
    fn_optimal_settings: usize,
    opt_params: Mutex<usize>,
    pub max_frames_to_generate: u32,
}

unsafe fn proc_addr(loader: &dyn crate::LoaderOps, hmod: usize, name: &str) -> Result<usize, String> {
    loader
        .get_proc_address(hmod, crate::ProcName::Name(name))
        .ok_or_else(|| format!("dlssg: missing export {name} in nvngx_dlssg.dll"))
}

/// Load and initialize `nvngx_dlssg.dll` once against `dev`.
pub unsafe fn ensure_loaded(dev: *mut c_void) -> Result<&'static DlssgDll, String> {
    ensure_kind_loaded(NgxKind::FrameGeneration, dev)
}

/// Load and initialize the requested NGX snippet DLL (`SR`, `RR`, or `FG`) once
/// against `dev` (or the recorded/singleton `ID3D12Device`). Failures are logged
/// once and cached per feature so frames never retry-stall.
pub unsafe fn ensure_kind_loaded(kind: NgxKind, dev: *mut c_void) -> Result<&'static DlssgDll, String> {
    static INIT_SR: OnceLock<Result<DlssgDll, String>> = OnceLock::new();
    static INIT_RR: OnceLock<Result<DlssgDll, String>> = OnceLock::new();
    static INIT_FG: OnceLock<Result<DlssgDll, String>> = OnceLock::new();
    let slot = match kind {
        NgxKind::SuperResolution => &INIT_SR,
        NgxKind::RayReconstruction => &INIT_RR,
        NgxKind::FrameGeneration => &INIT_FG,
    };
    slot.get_or_init(|| init_once(kind, dev)).as_ref().map_err(Clone::clone)
}

unsafe fn init_once(kind: NgxKind, dev: *mut c_void) -> Result<DlssgDll, String> {
    let tag = kind.tag();
    let path = discover_dll(kind).ok_or_else(|| {
        format!("{tag}: {} not found in game directory (set {}_DLL)", kind.dll_name(), kind.env_mode())
    })?;
    let loader = crate::try_loader()
        .ok_or_else(|| format!("{tag}: Win32 PE loader is not initialized"))?;

    struct OwnedDev(*mut c_void);
    impl Drop for OwnedDev {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { crate::d3d12::com::com_release(self.0) };
            }
        }
    }
    let mut _owned_dev = OwnedDev(std::ptr::null_mut());
    let device = if !dev.is_null() {
        dev
    } else {
        let cached = D3D_DEVICE.load(Ordering::Acquire) as *mut c_void;
        if !cached.is_null() {
            cached
        } else {
            let cur = crate::d3d12::device::current_device_iface();
            if cur.is_null() {
                return Err(format!("{tag}: no active ID3D12Device"));
            }
            _owned_dev.0 = cur;
            cur
        }
    };

    let t0 = std::time::Instant::now();
    let hmod = with_dlssg_call(|| loader.load_host_library(&path))
        .map_err(|e| format!("{tag}: load_host_library({}) failed (win32 err {e})", path.display()))?;

    let fn_init_ext = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_D3D12_Init_Ext"))
        .unwrap_or(0);
    let fn_init_legacy = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_D3D12_Init"))
        .unwrap_or(0);
    if fn_init_ext == 0 && fn_init_legacy == 0 {
        return Err(format!("{tag}: missing NVSDK_NGX_D3D12_Init[_Ext] in {}", kind.dll_name()));
    }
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

    let init_res = if fn_init_ext != 0 {
        with_dlssg_call(|| {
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
        })
    } else {
        with_dlssg_call(|| {
            crate::call_guest8(
                fn_init_legacy,
                1,
                app_data_w.as_ptr() as u64,
                device as u64,
                0, // InFeatureInfo
                NVSDK_NGX_VERSION_API,
                0,
                0,
                0,
            ) as i32
        })
    };
    drop(_owned_dev);
    if init_res != NVSDK_NGX_RESULT_SUCCESS {
        destroy_raw_params(init_params);
        let msg = format!(
            "{tag}: NVSDK_NGX_D3D12_Init_Ext({}) failed: {init_res:#x}",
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
    let avail = match kind {
        NgxKind::SuperResolution => param_get_i(cap_params, "SuperSampling.Available")
            .or_else(|| param_get_i(cap_params, "DLSS.Available"))
            .unwrap_or(1),
        NgxKind::RayReconstruction => param_get_i(cap_params, "SuperSamplingDenoising.Available")
            .or_else(|| param_get_i(cap_params, "DLSSD.Available"))
            .unwrap_or(1),
        NgxKind::FrameGeneration => param_get_i(cap_params, "DLSSG.Available")
            .or_else(|| param_get_i(cap_params, "FrameGeneration.Available"))
            .unwrap_or(1),
    };
    let max_mfg = param_get_ui(cap_params, "DLSSG.MultiFrameCountMax")
        .unwrap_or(3)
        .clamp(1, 5);
    let fn_optimal_settings = match kind {
        NgxKind::SuperResolution => {
            param_get_ptr(cap_params, "DLSSOptimalSettingsCallback").unwrap_or(0)
        }
        NgxKind::RayReconstruction => {
            param_get_ptr(cap_params, "DLSSDOptimalSettingsCallback").unwrap_or(0)
        }
        NgxKind::FrameGeneration => 0,
    };
    let opt_params = if fn_optimal_settings != 0 {
        cap_params
    } else {
        destroy_raw_params(cap_params);
        0
    };
    destroy_raw_params(init_params);

    log::info!(
        target: "d3d",
        "{tag}: loaded {} in {:.0} ms (available={avail}{})",
        path.display(),
        t0.elapsed().as_secs_f64() * 1000.0,
        if kind == NgxKind::FrameGeneration {
            format!(", max_frames_to_generate={max_mfg}")
        } else {
            String::new()
        },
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
        fn_optimal_settings,
        opt_params: Mutex::new(opt_params),
        max_frames_to_generate: max_mfg,
    })
}

/// Query the hosted `nvngx_dlss.dll` / `nvngx_dlssd.dll` optimal and dynamic
/// render-size bounds via `DLSS[D]OptimalSettingsCallback`, caching results per
/// `(kind, perf_quality, out_w, out_h)`.
///
/// Returns `None` when the DLL is disabled or when no PE loader / `ID3D12Device`
/// is registered yet (so callers fall back without poisoning initialization).
pub(crate) unsafe fn query_optimal_settings(
    kind: NgxKind,
    perf_quality: i32,
    out_w: u32,
    out_h: u32,
) -> Option<(u32, u32, u32, u32, u32, u32)> {
    if kind == NgxKind::FrameGeneration || out_w == 0 || out_h == 0 || !kind_enabled(kind) {
        return None;
    }
    if crate::try_loader().is_none() || D3D_DEVICE.load(Ordering::Acquire) == 0 {
        return None;
    }
    type Key = (NgxKind, i32, u32, u32);
    type Bounds = (u32, u32, u32, u32, u32, u32);
    static CACHE: OnceLock<Mutex<HashMap<Key, Option<Bounds>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (kind, perf_quality, out_w, out_h);
    if let Some(&hit) = cache.lock().unwrap().get(&key) {
        return hit;
    }
    let dll = ensure_kind_loaded(kind, std::ptr::null_mut()).ok()?;
    let cb = dll.fn_optimal_settings;
    let p_guard = dll.opt_params.lock().unwrap();
    let p = *p_guard;
    if cb == 0 || p == 0 {
        cache.lock().unwrap().insert(key, None);
        return None;
    }
    param_set_ui(p, "Width", out_w);
    param_set_ui(p, "Height", out_h);
    param_set_i(p, "PerfQualityValue", perf_quality);
    param_set_i(p, "RTXValue", 0);
    param_set_ui(p, "OutWidth", 0);
    param_set_ui(p, "OutHeight", 0);
    param_set_ui(p, "DLSS.Get.Dynamic.Min.Render.Width", 0);
    param_set_ui(p, "DLSS.Get.Dynamic.Min.Render.Height", 0);
    param_set_ui(p, "DLSS.Get.Dynamic.Max.Render.Width", 0);
    param_set_ui(p, "DLSS.Get.Dynamic.Max.Render.Height", 0);
    let res = with_dlssg_call(|| crate::call_guest8(cb, p as u64, 0, 0, 0, 0, 0, 0, 0) as i32);
    let result = if res == NVSDK_NGX_RESULT_SUCCESS {
        let opt_w = param_get_ui(p, "OutWidth").unwrap_or(0);
        let opt_h = param_get_ui(p, "OutHeight").unwrap_or(0);
        if opt_w > 0 && opt_h > 0 {
            let min_w = param_get_ui(p, "DLSS.Get.Dynamic.Min.Render.Width")
                .filter(|&v| v > 0)
                .unwrap_or(opt_w)
                .min(opt_w);
            let min_h = param_get_ui(p, "DLSS.Get.Dynamic.Min.Render.Height")
                .filter(|&v| v > 0)
                .unwrap_or(opt_h)
                .min(opt_h);
            let max_w = param_get_ui(p, "DLSS.Get.Dynamic.Max.Render.Width")
                .filter(|&v| v > 0)
                .unwrap_or(opt_w)
                .max(opt_w);
            let max_h = param_get_ui(p, "DLSS.Get.Dynamic.Max.Render.Height")
                .filter(|&v| v > 0)
                .unwrap_or(opt_h)
                .max(opt_h);
            log::info!(
                target: "d3d",
                "{}: optimal settings pq={perf_quality} out={out_w}x{out_h} -> opt={opt_w}x{opt_h} min={min_w}x{min_h} max={max_w}x{max_h}",
                kind.tag(),
            );
            Some((opt_w, opt_h, min_w, min_h, max_w, max_h))
        } else {
            log::debug!(
                target: "d3d",
                "{}: optimal settings callback returned zero dims (pq={perf_quality} out={out_w}x{out_h})",
                kind.tag(),
            );
            None
        }
    } else {
        log::debug!(
            target: "d3d",
            "{}: optimal settings callback failed: {res:#x} (pq={perf_quality} out={out_w}x{out_h})",
            kind.tag(),
        );
        None
    };
    drop(p_guard);
    cache.lock().unwrap().insert(key, result);
    result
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

        let res = call_evaluate(dll.fn_evaluate, cmd_list, sess.handle, p, 0);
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

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_CreateFeature` on any hosted snippet.
pub(crate) unsafe fn ngx_create_feature_for(
    kind: NgxKind,
    cmd_list: usize,
    params: usize,
) -> Result<usize, i32> {
    let Ok(dll) = ensure_kind_loaded(kind, std::ptr::null_mut()) else {
        return Err(0xBAD0_0001u32 as i32);
    };
    let mut handle: usize = 0;
    let res = with_dlssg_call(|| {
        crate::call_guest8(
            dll.fn_create,
            cmd_list as u64,
            kind.feature_id() as u64,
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

/// `NVSDK_NGX_Result_Fail_PlatformError`, returned if a hosted DLL reports success
/// after swallowing an `NVAPI_ERROR` from a failed cubin encode.
const NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR: i32 = 0xBAD0_0002u32 as i32;

unsafe fn call_evaluate(
    fn_evaluate: usize,
    cmd_list: *mut c_void,
    handle: usize,
    params: usize,
    callback: usize,
) -> i32 {
    let _ = crate::d3d12::cmdlist::take_cubin_failed(cmd_list);
    let res = with_dlssg_call(|| {
        crate::call_guest8(
            fn_evaluate,
            cmd_list as u64,
            handle as u64,
            params as u64,
            callback as u64,
            0,
            0,
            0,
            0,
        ) as i32
    });
    if res == NVSDK_NGX_RESULT_SUCCESS && crate::d3d12::cmdlist::take_cubin_failed(cmd_list) {
        NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR
    } else {
        res
    }
}

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_EvaluateFeature` on any hosted snippet.
pub(crate) unsafe fn ngx_evaluate_feature_for(
    kind: NgxKind,
    cmd_list: usize,
    handle: usize,
    params: usize,
    callback: usize,
) -> i32 {
    let Ok(dll) = ensure_kind_loaded(kind, std::ptr::null_mut()) else {
        return 0xBAD0_0001u32 as i32;
    };
    call_evaluate(dll.fn_evaluate, cmd_list as *mut c_void, handle, params, callback)
}

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_ReleaseFeature` on any hosted snippet.
pub(crate) unsafe fn ngx_release_feature_for(kind: NgxKind, handle: usize) -> i32 {
    let Ok(dll) = ensure_kind_loaded(kind, std::ptr::null_mut()) else {
        return NVSDK_NGX_RESULT_SUCCESS;
    };
    with_dlssg_call(|| crate::call_guest8(dll.fn_release, handle as u64, 0, 0, 0, 0, 0, 0, 0) as i32)
}

/// Inputs for Streamline `kFeatureDLSS` (Super Resolution) evaluated via `nvngx_dlss.dll`.
#[derive(Clone, Copy)]
pub(crate) struct SrEvalInputs {
    pub vp_id: u32,
    pub perf_quality: i32,
    pub render_preset: u32,
    pub optimal_render_size: [u32; 2],
    pub render_size: [u32; 2],
    pub out_size: [u32; 2],
    pub color: *mut c_void,
    pub color_rect: Subrect,
    pub output: *mut c_void,
    pub output_rect: Subrect,
    pub depth: *mut c_void,
    pub depth_rect: Subrect,
    pub mvec: *mut c_void,
    pub mvec_rect: Subrect,
    pub exposure: *mut c_void,
    pub reactive: *mut c_void,
    pub reactive_rect: Subrect,
    pub jitter: [f32; 2],
    pub mv_scale: [f32; 2],
    pub pre_exposure: f32,
    pub exposure_scale: f32,
    pub is_hdr: bool,
    pub auto_exposure: bool,
    pub depth_inverted: bool,
    pub mv_low_res: bool,
    pub mv_jittered: bool,
    pub alpha_upscaling: bool,
    pub reset: bool,
}

/// Inputs for Streamline `kFeatureDLSS_RR` (Ray Reconstruction) evaluated via `nvngx_dlssd.dll`.
#[derive(Clone, Copy)]
pub(crate) struct RrEvalInputs {
    pub base: SrEvalInputs,
    pub diffuse_albedo: *mut c_void,
    pub diffuse_rect: Subrect,
    pub specular_albedo: *mut c_void,
    pub specular_rect: Subrect,
    pub normals: *mut c_void,
    pub normals_rect: Subrect,
    pub roughness: *mut c_void,
    pub roughness_rect: Subrect,
    pub specular_hit_dist: *mut c_void,
    pub specular_hit_rect: Subrect,
    pub specular_mvec: *mut c_void,
    pub transparency_layer: *mut c_void,
    pub transparency_rect: Subrect,
    pub sss_guide: *mut c_void,
    pub sss_guide_rect: Subrect,
    pub dof_guide: *mut c_void,
    pub dof_guide_rect: Subrect,
    pub normal_roughness_mode: u32,
    pub use_hw_depth: bool,
    pub world_to_view: [f32; 16],
    pub view_to_clip: [f32; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UpscaleKey {
    opt_w: u32,
    opt_h: u32,
    out_w: u32,
    out_h: u32,
    pq: i32,
    flags: u32,
    preset: u32,
    enable_output_subrects: bool,
    rr_roughness_mode: u32,
    rr_hw_depth: bool,
}

struct UpscaleSession {
    handle: usize,
    params: usize,
    matrices: Box<[[f32; 16]; 2]>,
    key: UpscaleKey,
}
unsafe impl Send for UpscaleSession {}

fn sr_sessions() -> &'static Mutex<HashMap<u32, UpscaleSession>> {
    static MAP: OnceLock<Mutex<HashMap<u32, UpscaleSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rr_sessions() -> &'static Mutex<HashMap<u32, UpscaleSession>> {
    static MAP: OnceLock<Mutex<HashMap<u32, UpscaleSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn preset_key(kind: NgxKind, pq: i32) -> &'static str {
    match (kind, pq) {
        (NgxKind::RayReconstruction, 0) => "RayReconstruction.Hint.Render.Preset.Performance",
        (NgxKind::RayReconstruction, 1) => "RayReconstruction.Hint.Render.Preset.Balanced",
        (NgxKind::RayReconstruction, 2) => "RayReconstruction.Hint.Render.Preset.Quality",
        (NgxKind::RayReconstruction, 3) => "RayReconstruction.Hint.Render.Preset.UltraPerformance",
        (NgxKind::RayReconstruction, 4) => "RayReconstruction.Hint.Render.Preset.UltraQuality",
        (NgxKind::RayReconstruction, 5) => "RayReconstruction.Hint.Render.Preset.DLAA",
        (NgxKind::RayReconstruction, _) => "RayReconstruction.Hint.Render.Preset.Quality",
        (_, 0) => "DLSS.Hint.Render.Preset.Performance",
        (_, 1) => "DLSS.Hint.Render.Preset.Balanced",
        (_, 2) => "DLSS.Hint.Render.Preset.Quality",
        (_, 3) => "DLSS.Hint.Render.Preset.UltraPerformance",
        (_, 4) => "DLSS.Hint.Render.Preset.UltraQuality",
        (_, 5) => "DLSS.Hint.Render.Preset.DLAA",
        (_, _) => "DLSS.Hint.Render.Preset.Quality",
    }
}

fn build_create_flags(b: &SrEvalInputs) -> u32 {
    let mut f = 0u32;
    if b.is_hdr { f |= 1 << 0; }
    if b.mv_low_res { f |= 1 << 1; }
    if b.mv_jittered { f |= 1 << 2; }
    if b.depth_inverted { f |= 1 << 3; }
    if b.auto_exposure { f |= 1 << 6; }
    if b.alpha_upscaling { f |= 1 << 7; }
    f
}

fn set_dlss_subrect_base(params: usize, prefix: &str, r: Subrect) {
    param_set_ui(params, &format!("{prefix}.Subrect.Base.X"), r.left);
    param_set_ui(params, &format!("{prefix}.Subrect.Base.Y"), r.top);
}

fn upscale_key(b: &SrEvalInputs, rr: Option<&RrEvalInputs>) -> UpscaleKey {
    let in_w = b.render_size[0].max(1);
    let in_h = b.render_size[1].max(1);
    let opt_w = if b.optimal_render_size[0] > 0 { b.optimal_render_size[0] } else { in_w };
    let opt_h = if b.optimal_render_size[1] > 0 { b.optimal_render_size[1] } else { in_h };
    UpscaleKey {
        opt_w,
        opt_h,
        out_w: b.out_size[0].max(1),
        out_h: b.out_size[1].max(1),
        pq: b.perf_quality,
        flags: build_create_flags(b),
        preset: b.render_preset,
        enable_output_subrects: b.output_rect.left != 0 || b.output_rect.top != 0,
        rr_roughness_mode: rr.map_or(0, |r| u32::from(r.normal_roughness_mode != 0)),
        rr_hw_depth: rr.is_some_and(|r| r.use_hw_depth),
    }
}

unsafe fn evaluate_streamline_upscale(
    kind: NgxKind,
    cmd_list: *mut c_void,
    b: &SrEvalInputs,
    rr: Option<&RrEvalInputs>,
) -> Result<(), String> {
    if cmd_list.is_null() || b.color.is_null() || b.output.is_null() {
        return Err(format!("{}: null command list or color/output", kind.tag()));
    }
    let dll = ensure_kind_loaded(kind, std::ptr::null_mut())?;
    let in_w = b.render_size[0].max(1);
    let in_h = b.render_size[1].max(1);
    let key = upscale_key(b, rr);
    let (opt_w, opt_h, out_w, out_h, flags) = (key.opt_w, key.opt_h, key.out_w, key.out_h, key.flags);
    let map_lock = if kind == NgxKind::RayReconstruction {
        rr_sessions()
    } else {
        sr_sessions()
    };
    let mut map = map_lock.lock().unwrap();
    if map.get(&b.vp_id).is_none_or(|s| s.key != key) {
        if let Some(old) = map.remove(&b.vp_id) {
            if old.handle != 0 {
                let _ = with_dlssg_call(|| {
                    crate::call_guest8(dll.fn_release, old.handle as u64, 0, 0, 0, 0, 0, 0, 0)
                });
            }
            destroy_raw_params(old.params);
        }
        let params = alloc_raw_params(false);
        param_set_ui(params, "Width", opt_w);
        param_set_ui(params, "Height", opt_h);
        param_set_ui(params, "OutWidth", out_w);
        param_set_ui(params, "OutHeight", out_h);
        param_set_i(params, "PerfQualityValue", b.perf_quality);
        param_set_i(params, "DLSS.Feature.Create.Flags", flags as i32);
        param_set_ui(params, "CreationNodeMask", 1);
        param_set_ui(params, "VisibilityNodeMask", 1);
        param_set_i(params, "FreeMemOnReleaseFeature", 1);
        param_set_ui(
            params,
            "DLSS.Enable.Output.Subrects",
            u32::from(key.enable_output_subrects),
        );
        if b.render_preset != 0 {
            param_set_ui(params, preset_key(kind, b.perf_quality), b.render_preset);
        }
        if let Some(ri) = rr {
            param_set_ui(params, "DLSS.Denoise.Mode", 1); // DLUnified
            param_set_ui(params, "DLSS.Roughness.Mode", u32::from(ri.normal_roughness_mode != 0));
            param_set_ui(params, "DLSS.Use.HW.Depth", u32::from(ri.use_hw_depth));
        }
        let mut handle: usize = 0;
        let t0 = std::time::Instant::now();
        let res = with_dlssg_call(|| {
            crate::call_guest8(
                dll.fn_create,
                cmd_list as u64,
                kind.feature_id() as u64,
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
                "{}: CreateFeature({opt_w}x{opt_h}->{out_w}x{out_h}, render={in_w}x{in_h}, pq={}, flags={flags:#x}) failed: {res:#x}",
                kind.tag(),
                b.perf_quality,
            ));
        }
        log::info!(
            target: "d3d",
            "{}: created feature vp={} {opt_w}x{opt_h}->{out_w}x{out_h} (render={in_w}x{in_h}) pq={} preset={} flags={flags:#x} in {:.0} ms",
            kind.tag(),
            b.vp_id,
            b.perf_quality,
            b.render_preset,
            t0.elapsed().as_secs_f64() * 1000.0,
        );
        map.insert(
            b.vp_id,
            UpscaleSession {
                handle,
                params,
                matrices: Box::new([[0.0; 16]; 2]),
                key,
            },
        );
    }
    let sess = map.get_mut(&b.vp_id).unwrap();
    let p = sess.params;
    param_reset(p);
    param_set_ptr(p, "Color", b.color as usize);
    param_set_ptr(p, "Output", b.output as usize);
    if !b.depth.is_null() {
        param_set_ptr(p, "Depth", b.depth as usize);
        set_dlss_subrect_base(p, "DLSS.Input.Depth", b.depth_rect);
    }
    if !b.mvec.is_null() {
        param_set_ptr(p, "MotionVectors", b.mvec as usize);
        set_dlss_subrect_base(p, "DLSS.Input.MV", b.mvec_rect);
    }
    if !b.exposure.is_null() {
        param_set_ptr(p, "ExposureTexture", b.exposure as usize);
    }
    if !b.reactive.is_null() {
        param_set_ptr(p, "DLSS.Input.Bias.Current.Color.Mask", b.reactive as usize);
        set_dlss_subrect_base(p, "DLSS.Input.Bias.Current.Color", b.reactive_rect);
    }
    set_dlss_subrect_base(p, "DLSS.Input.Color", b.color_rect);
    set_dlss_subrect_base(p, "DLSS.Output", b.output_rect);
    param_set_ui(p, "DLSS.Render.Subrect.Dimensions.Width", in_w);
    param_set_ui(p, "DLSS.Render.Subrect.Dimensions.Height", in_h);
    param_set_f(p, "Jitter.Offset.X", b.jitter[0]);
    param_set_f(p, "Jitter.Offset.Y", b.jitter[1]);
    param_set_f(p, "MV.Scale.X", b.mv_scale[0]);
    param_set_f(p, "MV.Scale.Y", b.mv_scale[1]);
    param_set_f(p, "DLSS.Pre.Exposure", b.pre_exposure);
    param_set_f(p, "DLSS.Exposure.Scale", b.exposure_scale);
    param_set_f(p, "Sharpness", 0.0);
    param_set_i(p, "Reset", i32::from(b.reset));

    if let Some(ri) = rr {
        if !ri.diffuse_albedo.is_null() {
            param_set_ptr(p, "DLSS.Input.DiffuseAlbedo", ri.diffuse_albedo as usize);
            set_dlss_subrect_base(p, "DLSS.Input.DiffuseAlbedo", ri.diffuse_rect);
        }
        if !ri.specular_albedo.is_null() {
            param_set_ptr(p, "DLSS.Input.SpecularAlbedo", ri.specular_albedo as usize);
            set_dlss_subrect_base(p, "DLSS.Input.SpecularAlbedo", ri.specular_rect);
        }
        if !ri.normals.is_null() {
            param_set_ptr(p, "GBuffer.Normals", ri.normals as usize);
            set_dlss_subrect_base(p, "DLSS.Input.Normals", ri.normals_rect);
        }
        if !ri.roughness.is_null() {
            param_set_ptr(p, "GBuffer.Roughness", ri.roughness as usize);
            set_dlss_subrect_base(p, "DLSS.Input.Roughness", ri.roughness_rect);
        }
        if !ri.specular_hit_dist.is_null() {
            param_set_ptr(p, "DLSSD.SpecularHitDistance", ri.specular_hit_dist as usize);
            set_dlss_subrect_base(p, "DLSSD.SpecularHitDistance", ri.specular_hit_rect);
        }
        if !ri.specular_mvec.is_null() {
            param_set_ptr(p, "GBuffer.SpecularMvec", ri.specular_mvec as usize);
        }
        if !ri.transparency_layer.is_null() {
            param_set_ptr(p, "DLSS.TransparencyLayer", ri.transparency_layer as usize);
            set_dlss_subrect_base(p, "DLSS.TransparencyLayer", ri.transparency_rect);
        }
        if !ri.sss_guide.is_null() {
            param_set_ptr(
                p,
                "DLSSD.ScreenSpaceSubsurfaceScatteringGuide",
                ri.sss_guide as usize,
            );
            set_dlss_subrect_base(
                p,
                "DLSSD.ScreenSpaceSubsurfaceScatteringGuide",
                ri.sss_guide_rect,
            );
        }
        if !ri.dof_guide.is_null() {
            param_set_ptr(p, "DLSSD.DepthOfFieldGuide", ri.dof_guide as usize);
            set_dlss_subrect_base(p, "DLSSD.DepthOfFieldGuide", ri.dof_guide_rect);
        }
        sess.matrices[0] = ri.world_to_view;
        sess.matrices[1] = ri.view_to_clip;
        param_set_ptr(p, "WorldToViewMatrix", sess.matrices[0].as_ptr() as usize);
        param_set_ptr(p, "ViewToClipMatrix", sess.matrices[1].as_ptr() as usize);
    }

    let handle = sess.handle;
    let res = call_evaluate(dll.fn_evaluate, cmd_list, handle, p, 0);
    if res == NVSDK_NGX_RESULT_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "{}: EvaluateFeature failed: {res:#x} (render={in_w}x{in_h} opt={opt_w}x{opt_h} out={out_w}x{out_h} pq={} flags={flags:#x})",
            kind.tag(),
            b.perf_quality,
        ))
    }
}

pub(crate) unsafe fn evaluate_streamline_sr(cmd_list: *mut c_void, inp: &SrEvalInputs) -> Result<(), String> {
    evaluate_streamline_upscale(NgxKind::SuperResolution, cmd_list, inp, None)
}

pub(crate) unsafe fn evaluate_streamline_rr(cmd_list: *mut c_void, inp: &RrEvalInputs) -> Result<(), String> {
    evaluate_streamline_upscale(NgxKind::RayReconstruction, cmd_list, &inp.base, Some(inp))
}

unsafe fn release_viewport_upscale(kind: NgxKind, vp_id: u32) {
    let map_lock = if kind == NgxKind::RayReconstruction {
        rr_sessions()
    } else {
        sr_sessions()
    };
    let Some(sess) = map_lock.lock().unwrap().remove(&vp_id) else {
        return;
    };
    if sess.handle != 0 {
        if let Ok(dll) = ensure_kind_loaded(kind, std::ptr::null_mut()) {
            let _ = with_dlssg_call(|| {
                crate::call_guest8(dll.fn_release, sess.handle as u64, 0, 0, 0, 0, 0, 0, 0)
            });
        }
    }
    destroy_raw_params(sess.params);
}

pub(crate) unsafe fn release_viewport_sr(vp_id: u32) {
    release_viewport_upscale(NgxKind::SuperResolution, vp_id);
}

pub(crate) unsafe fn release_viewport_rr(vp_id: u32) {
    release_viewport_upscale(NgxKind::RayReconstruction, vp_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fake_pe64(path: &Path, size: usize, machine: u16) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        let mut buf = vec![0u8; size];
        buf[0..2].copy_from_slice(b"MZ");
        buf[60..64].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        std::fs::write(path, buf).unwrap();
    }

    #[test]
    fn discovers_real_ngx_dlls_and_skips_stubs() {
        let base = std::env::temp_dir().join(format!("port_ngx_disc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("Game");
        let stub = root.join("nvngx_dlss.dll");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&stub, b"MZtiny").unwrap();
        assert!(!is_real_ngx_dll(&stub));

        let x86 = root.join("x86").join("nvngx_dlss.dll");
        make_fake_pe64(&x86, 128 * 1024, 0x014c);
        assert!(!is_real_ngx_dll(&x86));

        let nested = root
            .join("Engine/Plugins/Runtime/Nvidia/DLSS/Binaries/ThirdParty/Win64/NVNGX_DLSS.dll");
        make_fake_pe64(&nested, 128 * 1024, 0x8664);
        assert!(is_real_ngx_dll(&nested));

        let found = discover_dll_in_roots(std::slice::from_ref(&root), "nvngx_dlss.dll").unwrap();
        assert_eq!(
            std::fs::canonicalize(&found).unwrap(),
            std::fs::canonicalize(&nested).unwrap()
        );
        assert!(discover_dll_in_roots(std::slice::from_ref(&root), "nvngx_dlssd.dll").is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn exe_dir_roots_climb_bin_folders_only() {
        let base = std::env::temp_dir().join(format!("port_ngx_roots_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        // Flat install must NOT climb to the parent launcher directory.
        let flat = base.join("Heroic").join("SomeGame");
        std::fs::create_dir_all(&flat).unwrap();
        assert_eq!(exe_dir_to_roots(&flat), vec![flat.clone()]);

        // Standard Unreal install (`MyGame/Proj/Binaries/Win64` + `MyGame/Engine`).
        let ue_root = base.join("MyGame");
        let ue_proj = ue_root.join("Proj");
        let ue_bin = ue_proj.join("Binaries");
        let ue_win64 = ue_bin.join("Win64");
        std::fs::create_dir_all(&ue_win64).unwrap();
        std::fs::create_dir_all(ue_root.join("Engine")).unwrap();
        let roots = exe_dir_to_roots(&ue_win64);
        assert_eq!(roots, vec![ue_win64, ue_bin, ue_proj, ue_root]);

        // `bin/x64` layout without `Engine/` stops at the game folder, not `base`.
        let game = base.join("OtherGame");
        let bin = game.join("bin");
        let x64 = bin.join("x64");
        std::fs::create_dir_all(&x64).unwrap();
        assert_eq!(exe_dir_to_roots(&x64), vec![x64, bin, game]);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn upscale_key_ignores_drs_render_size_and_tracks_output_subrects() {
        let mk = |render_size: [u32; 2], optimal_render_size: [u32; 2], out_left: u32| SrEvalInputs {
            vp_id: 0,
            perf_quality: 1,
            render_preset: 5,
            optimal_render_size,
            render_size,
            out_size: [1920, 1080],
            color: std::ptr::null_mut(),
            color_rect: Subrect::default(),
            output: std::ptr::null_mut(),
            output_rect: Subrect { left: out_left, top: 0, width: 1920, height: 1080 },
            depth: std::ptr::null_mut(),
            depth_rect: Subrect::default(),
            mvec: std::ptr::null_mut(),
            mvec_rect: Subrect::default(),
            exposure: std::ptr::null_mut(),
            reactive: std::ptr::null_mut(),
            reactive_rect: Subrect::default(),
            jitter: [0.0; 2],
            mv_scale: [-1.0; 2],
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            is_hdr: true,
            auto_exposure: true,
            depth_inverted: true,
            mv_low_res: true,
            mv_jittered: false,
            alpha_upscaling: false,
            reset: false,
        };
        let a = upscale_key(&mk([1920, 1080], [1114, 626], 0), None);
        let b = upscale_key(&mk([648, 368], [1114, 626], 0), None);
        assert_eq!(a, b);
        assert_eq!((a.opt_w, a.opt_h), (1114, 626));
        assert_ne!(a, upscale_key(&mk([648, 368], [1114, 626], 16), None));
        let fallback = upscale_key(&mk([1280, 720], [0, 0], 0), None);
        assert_eq!((fallback.opt_w, fallback.opt_h), (1280, 720));
    }

    #[test]
    fn query_optimal_settings_skips_without_device_and_param_get_ptr_roundtrips() {
        let p = alloc_raw_params(false);
        assert_eq!(param_get_ptr(p, "DLSSOptimalSettingsCallback"), None);
        param_set_ptr(p, "DLSSOptimalSettingsCallback", 0x1234_5678);
        assert_eq!(param_get_ptr(p, "DLSSOptimalSettingsCallback"), Some(0x1234_5678));
        destroy_raw_params(p);
        unsafe {
            assert_eq!(query_optimal_settings(NgxKind::FrameGeneration, 2, 1920, 1080), None);
            assert_eq!(query_optimal_settings(NgxKind::SuperResolution, 2, 0, 1080), None);
            assert_eq!(query_optimal_settings(NgxKind::SuperResolution, 2, 1920, 1080), None);
            assert_eq!(query_optimal_settings(NgxKind::RayReconstruction, 2, 1920, 1080), None);
        }
    }
}
