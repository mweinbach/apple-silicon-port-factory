//! Native `nvapi64.dll` / `nvapi.dll` (NVIDIA NVAPI, Reflex Low Latency, and
//! D3D12 Cubin Compute) bridge for Apple Silicon Metal 4.
//!
//! Almost every major DX11/DX12 game loads `nvapi64.dll` and resolves functions
//! dynamically via `nvapi_QueryInterface(uint32_t id)` rather than PE exports.
//!
//! This bridge serves:
//! 1. **NVIDIA Reflex Low Latency** (`NvAPI_D3D_SetSleepMode`, `NvAPI_D3D_Sleep`,
//!    `NvAPI_D3D_GetLatency`, `NvAPI_D3D_SetLatencyMarker`).
//! 2. **GPU Enumeration, LUID & Arch Queries** (`NvAPI_EnumPhysicalGPUs`,
//!    `NvAPI_GetLogicalGPUFromPhysicalGPU`, `NvAPI_GPU_GetLogicalGpuInfo`,
//!    `NvAPI_GPU_GetArchInfo`, `NvAPI_D3D12_GetGraphicsCapabilities`).
//! 3. **D3D12 Shader Extension Queries** (`NvAPI_D3D12_IsNvShaderExtnOpCodeSupported`,
//!    `NvAPI_D3D12_SetNvShaderExtnSlotSpace`).
//! 4. **D3D12 Cubin Compute & CUDA Texture/Surface Objects** (backed by
//!    `d3d12-metal`'s fatbin/PTX-to-MSL runtime via safe `d3d12::cmdlist`
//!    wrappers — zero `objc2-metal` imports here), used when hosting a
//!    user-supplied `nvngx_dlssg.dll` under [`crate::dlssg_host`].

#![allow(non_snake_case, unused_variables)]

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const NVAPI_OK: i32 = 0;
const NVAPI_ERROR: i32 = -1;
const NVAPI_INVALID_ARGUMENT: i32 = -5;
const NVAPI_NVIDIA_DEVICE_NOT_FOUND: i32 = -6;
const NVAPI_END_ENUMERATION: i32 = -7;
const NVAPI_INVALID_HANDLE: i32 = -8;
const NVAPI_INCOMPATIBLE_STRUCT_VERSION: i32 = -9;
const NVAPI_INVALID_POINTER: i32 = -14;
const NVAPI_EXPECTED_LOGICAL_GPU_HANDLE: i32 = -100;
const NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE: i32 = -101;
const NVAPI_EXPECTED_DISPLAY_HANDLE: i32 = -102;
const NVAPI_STEREO_NOT_INITIALIZED: i32 = -140;
const NVAPI_STEREO_NOT_ENABLED: i32 = -144;
const NVAPI_STEREO_INVALID_DEVICE_INTERFACE: i32 = -146;
const NVAPI_SETTING_NOT_FOUND: i32 = -160;
const NVAPI_TOO_MANY_SETTINGS_IN_PROFILE: i32 = -162;
const NVAPI_PROFILE_NOT_FOUND: i32 = -163;
const NVAPI_EXECUTABLE_NOT_FOUND: i32 = -166;
const NVAPI_MOSAIC_NOT_ACTIVE: i32 = -176;
const NVAPI_INVALID_DISPLAY_ID: i32 = -187;

const NVAPI_SHORT_STRING_MAX: usize = 64;

const FAKE_PHYS_GPU: usize = 0x10DE_0001;
const FAKE_LOG_GPU: usize = 0x10DE_1001;
const FAKE_DRS_SESSION: usize = 0x10DE_2001;
const FAKE_DRS_PROFILE: usize = 0x10DE_2002;
const FAKE_DISPLAY_HANDLE_BASE: usize = 0x10DE_3000;

/// Synthetic `HMODULE` returned by `GetModuleHandleExW(FROM_ADDRESS)` during
/// scoped calls into an NGX snippet DLL (`nvngx_dlssg.dll`) whose caller
/// return address sits in the host-return sentinel rather than a guest PE.
pub(crate) const NGX_CORE_SYNTH_HMODULE: usize = 0x0000_0000_4E56_4E58;

static REFLEX_LOW_LATENCY_ENABLED: AtomicBool = AtomicBool::new(false);
static REFLEX_MIN_INTERVAL_US: AtomicU32 = AtomicU32::new(0);
static LAST_REFLEX_MARKER_FRAME: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static DLSSG_CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
    static LAST_UAV: Cell<(usize, u64, u64)> = const { Cell::new((0, 0, 0)) };
}

/// Run `f` inside a scoped NGX DLSS-G snippet call so `NvAPI_Initialize`,
/// `NvAPI_GPU_GetArchInfo` (Blackwell `0x1b0` for 2×–4× MFG), driver version,
/// and `GetModuleHandleExW(FROM_ADDRESS)` succeed for `nvngx_dlssg.dll`
/// without altering NVAPI visibility for the host game itself.
pub(crate) fn with_dlssg_call<R>(f: impl FnOnce() -> R) -> R {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            DLSSG_CALL_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
        }
    }
    DLSSG_CALL_DEPTH.with(|c| c.set(c.get().saturating_add(1)));
    let _g = Guard;
    f()
}

#[inline]
pub(crate) fn in_dlssg_call() -> bool {
    DLSSG_CALL_DEPTH.with(|c| c.get() > 0)
}

fn uav_formats() -> &'static Mutex<HashMap<u64, u32>> {
    static MAP: OnceLock<Mutex<HashMap<u64, u32>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn read_uav_key(cpu_handle: usize) -> u64 {
    if cpu_handle == 0 {
        return 0;
    }
    // Key by the 64-bit MTLResourceID inside the descriptor entry so format
    // tracking survives CopyDescriptors / CopyDescriptorsSimple across heaps.
    let bytes = std::ptr::read_unaligned(cpu_handle as *const [u8; 24]);
    let rw_id = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if rw_id != 0 { rw_id } else { cpu_handle as u64 }
}

unsafe fn lookup_uav_format(cpu_handle: usize) -> u32 {
    let key = read_uav_key(cpu_handle);
    if key == 0 {
        return 0;
    }
    uav_formats().lock().unwrap().get(&key).copied().unwrap_or(0)
}

/// Record the most recently created UAV during a scoped NGX snippet call for
/// `NvAPI_D3D12_CaptureUAVInfo` and `sust.b.2d.b32` packed format decoding.
#[inline]
pub(crate) fn note_uav_created(cpu_handle: usize, gpu_va: u64, size: u64, dxgi_fmt: u32) {
    LAST_UAV.with(|c| c.set((cpu_handle, gpu_va, size)));
    if cpu_handle != 0 && dxgi_fmt != 0 {
        let key = unsafe { read_uav_key(cpu_handle) };
        if key != 0 {
            let mut m = uav_formats().lock().unwrap();
            if m.len() >= 16_384 {
                m.clear();
            }
            m.insert(key, dxgi_fmt);
        }
    }
}

// Known NVAPI QueryInterface Function IDs (from `nvapi_interface.h`)
pub const ID_NVAPI_INITIALIZE: u32 = 0x0150_E828;
const ID_NVAPI_INITIALIZE_EX: u32 = 0xAD29_8D3F;
pub const ID_NVAPI_UNLOAD: u32 = 0xD22B_DD7E;
pub const ID_NVAPI_GET_ERROR_MESSAGE: u32 = 0x6C2D_048C;
pub const ID_NVAPI_GET_INTERFACE_VERSION_STRING: u32 = 0x0105_3FA5;
pub const ID_NVAPI_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
pub const ID_NVAPI_ENUM_LOGICAL_GPUS: u32 = 0x48B3_EA59;
const ID_NVAPI_GET_LOGICAL_GPU_FROM_PHYSICAL_GPU: u32 = 0xADD6_04D1;
const ID_NVAPI_GPU_GET_LOGICAL_GPU_INFO: u32 = 0x842B_066E;
pub const ID_NVAPI_GPU_GET_FULL_NAME: u32 = 0xCEEE_8E9F;
pub const ID_NVAPI_GPU_GET_MEMORY_INFO: u32 = 0x07F9_B368;
pub const ID_NVAPI_GPU_GET_ARCH_INFO: u32 = 0xD826_5D24;
pub const ID_NVAPI_SYS_GET_DRIVER_AND_BRANCH_VERSION: u32 = 0x2926_AAAD;
pub const ID_NVAPI_D3D_GET_CURRENT_SLI_STATE: u32 = 0x4B70_8B54;
const ID_NVAPI_D3D_GET_OBJECT_HANDLE_FOR_RESOURCE: u32 = 0xFCEA_C864;
const ID_NVAPI_D3D_BEGIN_RESOURCE_RENDERING: u32 = 0x9112_3D6A;
const ID_NVAPI_D3D_END_RESOURCE_RENDERING: u32 = 0x37E7_191C;
const ID_NVAPI_D3D1X_GET_GRAPHICS_CAPS: u32 = 0x52B1_499A;
const ID_NVAPI_D3D12_GET_GRAPHICS_CAPS: u32 = 0x01E8_7354;

// NVIDIA Reflex Low Latency IDs
pub const ID_NVAPI_D3D_SET_SLEEP_MODE: u32 = 0xAC1C_A9E0;
const ID_NVAPI_D3D_GET_SLEEP_STATUS: u32 = 0xAEF9_6CA1;
pub const ID_NVAPI_D3D_SLEEP: u32 = 0x852C_D1D2;
pub const ID_NVAPI_D3D_GET_LATENCY: u32 = 0x1A58_7F9C;
pub const ID_NVAPI_D3D_SET_LATENCY_MARKER: u32 = 0xD998_4C05;
pub const ID_NVAPI_D3D12_SET_ASYNC_FRAME_MARKER: u32 = 0x13C9_8F73;

// D3D11/D3D12 Shader Extension & Raytracing Validation IDs
const ID_NVAPI_D3D11_IS_NV_SHADER_EXTN_OPCODE_SUPPORTED: u32 = 0x5F68_DA40;
const ID_NVAPI_D3D_QUERY_MODIFIED_W_SUPPORT: u32 = 0xCBF9_F4F5;
pub const ID_NVAPI_D3D12_IS_NV_SHADER_EXTN_OPCODE_SUPPORTED: u32 = 0x3DFA_CEC8;
pub const ID_NVAPI_D3D12_SET_NV_SHADER_EXTN_SLOT_SPACE: u32 = 0xAC2D_FEB5;
pub const ID_NVAPI_D3D12_SET_NV_SHADER_EXTN_SLOT_SPACE_LOCAL_THREAD: u32 = 0x43D8_67C0;
pub const ID_NVAPI_D3D12_GET_RAYTRACING_CAPS: u32 = 0x85A6_C2A0;

// D3D12 Cubin / CUDA Interop IDs (`nvapi.h`)
const ID_NVAPI_D3D12_CREATE_CUBIN_EX_V2: u32 = 0x299F_5FDC;
const ID_NVAPI_D3D12_CREATE_CUBIN: u32 = 0x2A2C_79E8;
const ID_NVAPI_D3D12_CREATE_CUBIN_EX: u32 = 0x3151_211B;
const ID_NVAPI_D3D12_CREATE_CUBIN_WITH_NAME: u32 = 0x1DC7_261F;
const ID_NVAPI_D3D12_LAUNCH_CUBIN: u32 = 0x5C52_BB86;
const ID_NVAPI_D3D12_DESTROY_CUBIN: u32 = 0x7FB7_85BA;
const ID_NVAPI_D3D12_GET_CUDA_TEXTURE_OBJECT: u32 = 0x8040_3FC9;
const ID_NVAPI_D3D12_GET_CUDA_SURFACE_OBJECT: u32 = 0x48F5_B2EE;
const ID_NVAPI_D3D12_GET_CUDA_MERGED_TEX_SMP: u32 = 0x329F_E6E0;
const ID_NVAPI_D3D12_GET_CUDA_INDEP_DESC: u32 = 0x0DDA_C234;
const ID_NVAPI_D3D12_IS_FATBIN_PTX_SUPPORTED: u32 = 0x70C0_7832;
const ID_NVAPI_D3D12_CAPTURE_UAV_INFO: u32 = 0x6E5E_A9DB;

// Display & Mosaic / Surround (`nvapi.h`, `nvapi_lite_surround.h`)
const ID_NVAPI_ENUM_NVIDIA_DISPLAY_HANDLE: u32 = 0x9ABD_D40D;
const ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_NAME: u32 = 0x22A7_8B05;
const ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_HANDLE: u32 = 0x35C2_9134;
const ID_NVAPI_GET_ASSOCIATED_DISPLAY_OUTPUT_ID: u32 = 0xD995_937E;
const ID_NVAPI_GET_PHYSICAL_GPUS_FROM_DISPLAY: u32 = 0x34EF_9506;
const ID_NVAPI_DISP_GET_GDI_PRIMARY_DISPLAY_ID: u32 = 0x1E9D_8A31;
const ID_NVAPI_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME: u32 = 0xAE45_7190;
const ID_NVAPI_MOSAIC_GET_DISPLAY_VIEWPORTS_BY_RESOLUTION: u32 = 0xDC6D_C8D3;

// Stereo (3D Vision — discontinued by NVIDIA; reported honestly as unavailable)
const ID_NVAPI_STEREO_GET_STEREO_SUPPORT: u32 = 0x296C_434D;
const ID_NVAPI_STEREO_DISABLE: u32 = 0x2EC5_0C2B;
const ID_NVAPI_STEREO_IS_ENABLED: u32 = 0x348F_F8E1;

// DRS (Driver Settings) IDs — default-only (no driver profile overrides)
const ID_NVAPI_DRS_CREATE_SESSION: u32 = 0x0694_D52E;
const ID_NVAPI_DRS_LOAD_SETTINGS: u32 = 0x375D_BD6B;
const ID_NVAPI_DRS_FIND_PROFILE_BY_NAME: u32 = 0x7E4A_9A0B;
const ID_NVAPI_DRS_GET_BASE_PROFILE: u32 = 0xDA84_66A0;
const ID_NVAPI_DRS_DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const ID_NVAPI_DRS_FIND_APP_BY_NAME: u32 = 0xEEE5_66B2;
const ID_NVAPI_DRS_GET_SETTING: u32 = 0x73BF_8338;

#[repr(C)]
pub struct NV_SLEEP_MODE_PARAMS {
    pub version: u32,
    pub bLowLatencyMode: u8,
    pub bLowLatencyBoost: u8,
    pub _pad0: [u8; 2],
    pub minimumIntervalUs: u32,
    pub bUseMarkersToOptimize: u8,
    pub _pad1: [u8; 3],
    pub rsvd: [u8; 32],
}

fn parse_bool_knob(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && !(t == "0"
            || t.eq_ignore_ascii_case("false")
            || t.eq_ignore_ascii_case("no")
            || t.eq_ignore_ascii_case("off"))
}

fn nvapi_enabled() -> bool {
    if in_dlssg_call() {
        return true;
    }
    if let Some(v) = std::env::var("PORT_ENABLE_NVAPI")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("AW2_ENABLE_NVAPI").ok().filter(|v| !v.is_empty()))
    {
        return parse_bool_knob(&v);
    }
    crate::dxgi::adapter::nvidia_vendor_override()
}

pub extern "win64" fn NvAPI_Initialize() -> i32 {
    if nvapi_enabled() {
        NVAPI_OK
    } else {
        NVAPI_NVIDIA_DEVICE_NOT_FOUND
    }
}

unsafe extern "win64" fn nvapi_initialize_ex(_flags: u32) -> i32 {
    if nvapi_enabled() {
        NVAPI_OK
    } else {
        NVAPI_NVIDIA_DEVICE_NOT_FOUND
    }
}

pub extern "win64" fn NvAPI_Unload() -> i32 {
    NVAPI_OK
}

fn nvapi_status_message(status: i32) -> &'static [u8] {
    match status {
        NVAPI_OK => b"NVAPI_OK\0",
        NVAPI_ERROR => b"NVAPI_ERROR\0",
        -2 => b"NVAPI_LIBRARY_NOT_FOUND\0",
        -3 => b"NVAPI_NO_IMPLEMENTATION\0",
        -4 => b"NVAPI_API_NOT_INITIALIZED\0",
        NVAPI_INVALID_ARGUMENT => b"NVAPI_INVALID_ARGUMENT\0",
        NVAPI_NVIDIA_DEVICE_NOT_FOUND => b"NVAPI_NVIDIA_DEVICE_NOT_FOUND\0",
        NVAPI_END_ENUMERATION => b"NVAPI_END_ENUMERATION\0",
        NVAPI_INVALID_HANDLE => b"NVAPI_INVALID_HANDLE\0",
        NVAPI_INCOMPATIBLE_STRUCT_VERSION => b"NVAPI_INCOMPATIBLE_STRUCT_VERSION\0",
        -10 => b"NVAPI_HANDLE_INVALIDATED\0",
        -11 => b"NVAPI_OPENGL_CONTEXT_NOT_CURRENT\0",
        NVAPI_INVALID_POINTER => b"NVAPI_INVALID_POINTER\0",
        NVAPI_EXPECTED_LOGICAL_GPU_HANDLE => b"NVAPI_EXPECTED_LOGICAL_GPU_HANDLE\0",
        NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE => b"NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE\0",
        NVAPI_EXPECTED_DISPLAY_HANDLE => b"NVAPI_EXPECTED_DISPLAY_HANDLE\0",
        -104 => b"NVAPI_NOT_SUPPORTED\0",
        NVAPI_STEREO_NOT_INITIALIZED => b"NVAPI_STEREO_NOT_INITIALIZED\0",
        NVAPI_STEREO_NOT_ENABLED => b"NVAPI_STEREO_NOT_ENABLED\0",
        NVAPI_STEREO_INVALID_DEVICE_INTERFACE => b"NVAPI_STEREO_INVALID_DEVICE_INTERFACE\0",
        NVAPI_SETTING_NOT_FOUND => b"NVAPI_SETTING_NOT_FOUND\0",
        NVAPI_TOO_MANY_SETTINGS_IN_PROFILE => b"NVAPI_TOO_MANY_SETTINGS_IN_PROFILE\0",
        NVAPI_PROFILE_NOT_FOUND => b"NVAPI_PROFILE_NOT_FOUND\0",
        NVAPI_EXECUTABLE_NOT_FOUND => b"NVAPI_EXECUTABLE_NOT_FOUND\0",
        NVAPI_MOSAIC_NOT_ACTIVE => b"NVAPI_MOSAIC_NOT_ACTIVE\0",
        NVAPI_INVALID_DISPLAY_ID => b"NVAPI_INVALID_DISPLAY_ID\0",
        _ => b"NVAPI_ERROR\0",
    }
}

pub extern "win64" fn NvAPI_GetErrorMessage(status: i32, desc_out: *mut u8) -> i32 {
    if !desc_out.is_null() {
        let msg = nvapi_status_message(status);
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), desc_out, msg.len());
        }
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_GetInterfaceVersionString(desc_out: *mut u8) -> i32 {
    if !desc_out.is_null() {
        let msg = b"NVAPI R572 (Apple Silicon Metal 4.1)\0";
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), desc_out, msg.len());
        }
    }
    NVAPI_OK
}

unsafe fn write_short_string(dst: *mut u8, s: &str) {
    let mut len = s.len().min(NVAPI_SHORT_STRING_MAX - 1);
    while len > 0 && !s.is_char_boundary(len) {
        len -= 1;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr(), dst, len);
    std::ptr::write(dst.add(len), 0);
}

pub extern "win64" fn NvAPI_EnumPhysicalGPUs(
    handles_out: *mut usize,
    count_out: *mut u32,
) -> i32 {
    if !handles_out.is_null() {
        unsafe { std::ptr::write_unaligned(handles_out, FAKE_PHYS_GPU) };
    }
    if !count_out.is_null() {
        unsafe { std::ptr::write_unaligned(count_out, 1) };
    }
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_enum_logical_gpus(
    handles_out: *mut usize,
    count_out: *mut u32,
) -> i32 {
    if handles_out.is_null() || count_out.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(handles_out, FAKE_LOG_GPU);
    std::ptr::write_unaligned(count_out, 1);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_get_logical_gpu_from_physical(
    _phys: usize,
    out_log: *mut usize,
) -> i32 {
    if out_log.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(out_log, FAKE_LOG_GPU);
    NVAPI_OK
}

#[repr(C)]
struct NvLogicalGpuDataV1 {
    version: u32,
    _pad: u32,
    p_os_adapter_id: *mut u64,
    physical_gpu_count: u32,
    _pad2: u32,
    physical_gpu_handles: [usize; 64],
}

unsafe extern "win64" fn nvapi_gpu_get_logical_gpu_info(
    _log: usize,
    data: *mut NvLogicalGpuDataV1,
) -> i32 {
    if data.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let p_luid = std::ptr::read_unaligned(std::ptr::addr_of!((*data).p_os_adapter_id));
    if !p_luid.is_null() {
        std::ptr::write_unaligned(p_luid, crate::dxgi::adapter::adapter_luid());
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*data).physical_gpu_count), 1);
    std::ptr::write_unaligned(
        std::ptr::addr_of_mut!((*data).physical_gpu_handles[0]),
        FAKE_PHYS_GPU,
    );
    NVAPI_OK
}

// `NV_DISPLAY_DRIVER_MEMORY_INFO_V1/V2/V3` (`nvapi_lite_common.h`).
const NV_DISPLAY_DRIVER_MEMORY_INFO_VER_1: u32 = (1 << 16) | 20;
const NV_DISPLAY_DRIVER_MEMORY_INFO_VER_2: u32 = (2 << 16) | 24;
const NV_DISPLAY_DRIVER_MEMORY_INFO_VER_3: u32 = (3 << 16) | 32;

// `NV_GPU_ARCH_INFO_V1/V2` (`nvapi.h`).
const NV_GPU_ARCH_INFO_VER_1: u32 = (1 << 16) | 16;
const NV_GPU_ARCH_INFO_VER_2: u32 = (2 << 16) | 16;

// `NV_GET_CURRENT_SLI_STATE_V1/V2` (`nvapi_lite_sli.h` — V2 intentionally keeps version tag 1).
const NV_GET_CURRENT_SLI_STATE_VER1: u32 = (1 << 16) | 28;
const NV_GET_CURRENT_SLI_STATE_VER2: u32 = (1 << 16) | 32;

pub extern "win64" fn NvAPI_GPU_GetFullName(gpu_handle: usize, name_out: *mut u8) -> i32 {
    if name_out.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    if gpu_handle != FAKE_PHYS_GPU {
        return NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE;
    }
    let name = crate::d3d12::mtl::device()
        .map(|d| d.name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Apple Silicon GPU (NVAPI Metal Bridge)");
    unsafe { write_short_string(name_out, name) };
    NVAPI_OK
}

pub extern "win64" fn NvAPI_GPU_GetMemoryInfo(gpu_handle: usize, mem_info: *mut u32) -> i32 {
    if mem_info.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    if gpu_handle != FAKE_PHYS_GPU {
        return NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE;
    }
    let ver = unsafe { std::ptr::read_unaligned(mem_info) };
    if !matches!(
        ver,
        NV_DISPLAY_DRIVER_MEMORY_INFO_VER_1
            | NV_DISPLAY_DRIVER_MEMORY_INFO_VER_2
            | NV_DISPLAY_DRIVER_MEMORY_INFO_VER_3
    ) {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    let (vram_bytes, avail_bytes, cur_avail_bytes) = match crate::d3d12::mtl::device() {
        Some(d) => {
            let vram = d.reported_vram();
            let (budget, used) = d.dynamic_vram_budget();
            let avail = budget.min(vram);
            (vram, avail, avail.saturating_sub(used))
        }
        None => (0, 0, 0),
    };
    let shared_bytes = crate::d3d12::mtl::physical_memory().saturating_sub(vram_bytes);
    let to_kb = |b: u64| (b / 1024).min(u32::MAX as u64) as u32;
    unsafe {
        std::ptr::write_unaligned(mem_info.add(1), to_kb(vram_bytes));
        std::ptr::write_unaligned(mem_info.add(2), to_kb(avail_bytes));
        std::ptr::write_unaligned(mem_info.add(3), 0); // systemVideoMemory
        std::ptr::write_unaligned(mem_info.add(4), to_kb(shared_bytes));
        if ver != NV_DISPLAY_DRIVER_MEMORY_INFO_VER_1 {
            std::ptr::write_unaligned(mem_info.add(5), to_kb(cur_avail_bytes));
        }
        if ver == NV_DISPLAY_DRIVER_MEMORY_INFO_VER_3 {
            std::ptr::write_unaligned(mem_info.add(6), 0); // dedicatedVideoMemoryEvictionsSize
            std::ptr::write_unaligned(mem_info.add(7), 0); // dedicatedVideoMemoryEvictionCount
        }
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_GPU_GetArchInfo(gpu_handle: usize, arch_info: *mut u32) -> i32 {
    if arch_info.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    if gpu_handle != FAKE_PHYS_GPU {
        return NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE;
    }
    let ver = unsafe { std::ptr::read_unaligned(arch_info) };
    if ver != NV_GPU_ARCH_INFO_VER_1 && ver != NV_GPU_ARCH_INFO_VER_2 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    // Inside `nvngx_dlssg.dll`, report Blackwell (`0x1b0`) so 2x-4x Multi
    // Frame Generation and fatbin PTX paths are unlocked; keep Ada (`0x190`)
    // for general callers.
    let arch = if in_dlssg_call() { 0x0000_01B0 } else { 0x0000_0190 };
    unsafe {
        std::ptr::write_unaligned(arch_info.add(1), arch);
        std::ptr::write_unaligned(arch_info.add(2), 0x0000_0002);
        std::ptr::write_unaligned(arch_info.add(3), 0x0000_0000);
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_SYS_GetDriverAndBranchVersion(
    driver_version: *mut u32,
    build_branch: *mut u8,
) -> i32 {
    // Newer NGX DLSS-RR builds (310.9.x, e.g. Preset_F / RR2) require >= 580.00
    // inside `in_dlssg_call()`, while general `PORT_GPU_VENDOR=nvidia` callers
    // stay aligned to 572.16.
    let (ver, branch): (u32, &[u8]) = if in_dlssg_call() {
        (58088, b"r580_00\0")
    } else if crate::dxgi::adapter::nvidia_vendor_override() {
        (57216, b"r572_00\0")
    } else {
        (56614, b"r566_00\0")
    };
    if !driver_version.is_null() {
        unsafe {
            std::ptr::write_unaligned(driver_version, ver);
        }
    }
    if !build_branch.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(branch.as_ptr(), build_branch, branch.len());
        }
    }
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_d3d_get_current_sli_state(dev: usize, state: *mut u32) -> i32 {
    if dev == 0 || state.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = std::ptr::read_unaligned(state);
    if ver != NV_GET_CURRENT_SLI_STATE_VER1 && ver != NV_GET_CURRENT_SLI_STATE_VER2 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    // NV_GET_CURRENT_SLI_STATE_V1/V2: version, maxNumAFRGroups, numAFRGroups, ...
    std::ptr::write_unaligned(state.add(1), 1);
    std::ptr::write_unaligned(state.add(2), 1);
    std::ptr::write_unaligned(state.add(3), 0);
    std::ptr::write_unaligned(state.add(4), 0);
    std::ptr::write_unaligned(state.add(5), 0);
    std::ptr::write_unaligned(state.add(6), 0);
    if ver == NV_GET_CURRENT_SLI_STATE_VER2 {
        std::ptr::write_unaligned(state.add(7), 0); // numVRSLIGpus
    }
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_d3d_get_object_handle_for_resource(
    _dev: usize,
    res: usize,
    out_handle: *mut usize,
) -> i32 {
    if out_handle.is_null() || res == 0 {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(out_handle, res);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_d3d_resource_rendering_noop(
    _dev: usize,
    _res_handle: usize,
    _flags: u32,
) -> i32 {
    NVAPI_OK
}

#[repr(C)]
struct NvD3d12GraphicsCapsV1 {
    flags: u32,
    major_sm: u16,
    minor_sm: u16,
    major_cuda_sm: u16,
    minor_cuda_sm: u16,
    reserved: [u32; 5],
}

const _: () = assert!(std::mem::size_of::<NvD3d12GraphicsCapsV1>() == 32);
const NV_D3D12_GRAPHICS_CAPS_VER1: u32 =
    (1 << 16) | (std::mem::size_of::<NvD3d12GraphicsCapsV1>() as u32);

unsafe extern "win64" fn nvapi_d3d12_get_graphics_caps(
    dev: usize,
    struct_ver: u32,
    caps: *mut NvD3d12GraphicsCapsV1,
) -> i32 {
    if dev == 0 || caps.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    if struct_ver != NV_D3D12_GRAPHICS_CAPS_VER1 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    let (maj, min) = if in_dlssg_call() { (12, 0) } else { (8, 9) };
    std::ptr::write_unaligned(
        caps,
        NvD3d12GraphicsCapsV1 {
            flags: 0,
            major_sm: maj,
            minor_sm: min,
            major_cuda_sm: maj,
            minor_cuda_sm: min,
            reserved: [0; 5],
        },
    );
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_d3d1x_get_graphics_caps(
    _dev: usize,
    struct_ver: u32,
    caps: *mut u8,
) -> i32 {
    if !caps.is_null() {
        let sz = (struct_ver & 0xFFFF) as usize;
        if (4..=256).contains(&sz) {
            std::ptr::write_bytes(caps, 0, sz);
        }
    }
    NVAPI_OK
}

// ============================================================================
// D3D12 Cubin Compute & CUDA Interop (`nvapi.h`)
// ============================================================================

#[repr(C)]
struct CreateCubinShaderParams {
    struct_size_in: usize,
    struct_size_out: usize,
    p_device: usize,
    p_cubin: *const u8,
    size: u32,
    block_x: u32,
    block_y: u32,
    block_z: u32,
    dyn_shared_mem_bytes: u32,
    _pad0: u32,
    p_shader_name: *const c_char,
    flags: u32,
    _pad1: u32,
    h_shader: u64,
}

unsafe fn create_cubin_impl(
    p_cubin: *const u8,
    size: u32,
    bx: u32,
    by: u32,
    bz: u32,
    dyn_smem: u32,
    p_name: *const c_char,
) -> Result<u64, String> {
    if p_cubin.is_null() || size == 0 {
        return Err("null or empty cubin blob".into());
    }
    let blob = std::slice::from_raw_parts(p_cubin, size as usize);
    let name = if p_name.is_null() {
        None
    } else {
        CStr::from_ptr(p_name).to_str().ok().filter(|s| !s.is_empty())
    };
    crate::d3d12::cmdlist::cubin_create_shader(blob, [bx, by, bz], name, dyn_smem)
}

unsafe extern "win64" fn nvapi_d3d12_create_cubin(
    _dev: usize,
    p_cubin: *const u8,
    size: u32,
    bx: u32,
    by: u32,
    bz: u32,
    out_h: *mut u64,
) -> i32 {
    if out_h.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match create_cubin_impl(p_cubin, size, bx, by, bz, 0, std::ptr::null()) {
        Ok(h) => {
            std::ptr::write_unaligned(out_h, h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_CreateCubinComputeShader: {e}");
            std::ptr::write_unaligned(out_h, 0);
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_create_cubin_with_name(
    _dev: usize,
    p_cubin: *const u8,
    size: u32,
    bx: u32,
    by: u32,
    bz: u32,
    p_name: *const c_char,
    out_h: *mut u64,
) -> i32 {
    if out_h.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match create_cubin_impl(p_cubin, size, bx, by, bz, 0, p_name) {
        Ok(h) => {
            std::ptr::write_unaligned(out_h, h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_CreateCubinComputeShaderWithName: {e}");
            std::ptr::write_unaligned(out_h, 0);
            NVAPI_ERROR
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "win64" fn nvapi_d3d12_create_cubin_ex(
    _dev: usize,
    p_cubin: *const u8,
    size: u32,
    bx: u32,
    by: u32,
    bz: u32,
    dyn_smem: u32,
    p_name: *const c_char,
    out_h: *mut u64,
) -> i32 {
    if out_h.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match create_cubin_impl(p_cubin, size, bx, by, bz, dyn_smem, p_name) {
        Ok(h) => {
            std::ptr::write_unaligned(out_h, h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_CreateCubinComputeShaderEx: {e}");
            std::ptr::write_unaligned(out_h, 0);
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_create_cubin_ex_v2(
    params: *mut CreateCubinShaderParams,
) -> i32 {
    if params.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let p = std::ptr::read_unaligned(params);
    if p.struct_size_in < std::mem::size_of::<CreateCubinShaderParams>() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match create_cubin_impl(
        p.p_cubin,
        p.size,
        p.block_x,
        p.block_y,
        p.block_z,
        p.dyn_shared_mem_bytes,
        p.p_shader_name,
    ) {
        Ok(h) => {
            std::ptr::write_unaligned(
                std::ptr::addr_of_mut!((*params).struct_size_out),
                std::mem::size_of::<CreateCubinShaderParams>(),
            );
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*params).h_shader), h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_CreateCubinComputeShaderExV2: {e}");
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*params).h_shader), 0);
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_destroy_cubin(_dev: usize, h_shader: u64) -> i32 {
    if crate::d3d12::cmdlist::cubin_destroy_shader(h_shader) {
        NVAPI_OK
    } else {
        NVAPI_INVALID_ARGUMENT
    }
}

unsafe extern "win64" fn nvapi_d3d12_launch_cubin(
    cmd_list: *mut c_void,
    h_shader: u64,
    gx: u32,
    gy: u32,
    gz: u32,
    p_params: *const u8,
    param_size: u32,
) -> i32 {
    if cmd_list.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let slice = if p_params.is_null() || param_size == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(p_params, param_size as usize)
    };
    match crate::d3d12::cmdlist::launch_cubin(cmd_list, h_shader, [gx, gy, gz], slice) {
        Ok(()) => NVAPI_OK,
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_LaunchCubinShader: {e}");
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_get_cuda_texture_object(
    _dev: usize,
    tex_desc: usize,
    smp_desc: usize,
    out_handle: *mut u32,
) -> i32 {
    if out_handle.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match crate::d3d12::cmdlist::cubin_register_texture(tex_desc, smp_desc) {
        Ok(h) => {
            std::ptr::write_unaligned(out_handle, h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_GetCudaTextureObject: {e}");
            std::ptr::write_unaligned(out_handle, 0);
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_get_cuda_surface_object(
    _dev: usize,
    uav_desc: usize,
    out_handle: *mut u32,
) -> i32 {
    if out_handle.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    match crate::d3d12::cmdlist::cubin_register_surface_with_format(uav_desc, lookup_uav_format(uav_desc)) {
        Ok(h) => {
            std::ptr::write_unaligned(out_handle, h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_GetCudaSurfaceObject: {e}");
            std::ptr::write_unaligned(out_handle, 0);
            NVAPI_ERROR
        }
    }
}

#[repr(C)]
struct MergedTexSmpParams {
    struct_size_in: usize,
    struct_size_out: usize,
    p_device: usize,
    tex_desc: usize,
    smp_desc: usize,
    texture_handle: u64,
}

unsafe extern "win64" fn nvapi_d3d12_get_cuda_merged_tex_smp(
    params: *mut MergedTexSmpParams,
) -> i32 {
    if params.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let p = std::ptr::read_unaligned(params);
    match crate::d3d12::cmdlist::cubin_register_texture(p.tex_desc, p.smp_desc) {
        Ok(h) => {
            std::ptr::write_unaligned(
                std::ptr::addr_of_mut!((*params).struct_size_out),
                std::mem::size_of::<MergedTexSmpParams>(),
            );
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*params).texture_handle), h as u64);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_GetCudaMergedTextureSamplerObject: {e}");
            NVAPI_ERROR
        }
    }
}

#[repr(C)]
struct IndepDescParams {
    struct_size_in: usize,
    struct_size_out: usize,
    p_device: usize,
    kind: u32,
    _pad: u32,
    desc: usize,
    handle: u64,
}

unsafe extern "win64" fn nvapi_d3d12_get_cuda_indep_desc(params: *mut IndepDescParams) -> i32 {
    if params.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let p = std::ptr::read_unaligned(params);
    let handle = match p.kind {
        0 => crate::d3d12::cmdlist::cubin_register_surface_with_format(p.desc, lookup_uav_format(p.desc)).map(|h| h as u64),
        1 => crate::d3d12::cmdlist::cubin_register_texture(p.desc, 0).map(|h| h as u64),
        2 => Ok(crate::d3d12::cmdlist::cubin_read_sampler_id(p.desc)),
        other => Err(format!("unknown independent descriptor kind {other}")),
    };
    match handle {
        Ok(h) => {
            std::ptr::write_unaligned(
                std::ptr::addr_of_mut!((*params).struct_size_out),
                std::mem::size_of::<IndepDescParams>(),
            );
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*params).handle), h);
            NVAPI_OK
        }
        Err(e) => {
            log::warn!(target: "d3d", "NvAPI_D3D12_GetCudaIndependentDescriptorObject: {e}");
            NVAPI_ERROR
        }
    }
}

unsafe extern "win64" fn nvapi_d3d12_is_fatbin_ptx_supported(
    _dev: usize,
    supported: *mut u8,
) -> i32 {
    if supported.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(supported, 1);
    NVAPI_OK
}

#[repr(C)]
struct NvapiUavInfoV2 {
    version: u32,
    surface_handle: u32,
    gpu_va_start: u64,
    gpu_va_size: u64,
    out_flags: u64,
}

unsafe extern "win64" fn nvapi_d3d12_capture_uav_info(
    _dev: usize,
    info: *mut NvapiUavInfoV2,
) -> i32 {
    if info.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = std::ptr::read_unaligned(std::ptr::addr_of!((*info).version));
    let (cpu_h, va, sz) = LAST_UAV.with(Cell::get);
    let surf = if va == 0 && cpu_h != 0 {
        crate::d3d12::cmdlist::cubin_register_surface_with_format(cpu_h, lookup_uav_format(cpu_h)).unwrap_or(0)
    } else {
        0
    };
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).surface_handle), surf);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).gpu_va_start), va);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).gpu_va_size), sz);
    if (ver >> 16) >= 2 {
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*info).out_flags), 0);
    }
    NVAPI_OK
}

// DRS (Driver Settings) — always fall back to snippet defaults.
unsafe extern "win64" fn nvapi_drs_create_session(out: *mut usize) -> i32 {
    if !out.is_null() {
        std::ptr::write_unaligned(out, FAKE_DRS_SESSION);
    }
    NVAPI_OK
}
unsafe extern "win64" fn nvapi_drs_ok_1(_a: usize) -> i32 {
    NVAPI_OK
}
unsafe extern "win64" fn nvapi_drs_get_base_profile(_s: usize, out: *mut usize) -> i32 {
    if !out.is_null() {
        std::ptr::write_unaligned(out, FAKE_DRS_PROFILE);
    }
    NVAPI_OK
}
unsafe extern "win64" fn nvapi_drs_find_profile_by_name(
    session: usize,
    profile_name: *const u16,
    out_profile: *mut usize,
) -> i32 {
    if session == 0 || profile_name.is_null() || out_profile.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    NVAPI_PROFILE_NOT_FOUND
}
unsafe extern "win64" fn nvapi_drs_find_app(_s: usize, _name: *const u16, _p: *mut usize, _a: *mut u8) -> i32 {
    NVAPI_EXECUTABLE_NOT_FOUND
}
unsafe extern "win64" fn nvapi_drs_get_setting(_s: usize, _p: usize, _id: u32, _out: *mut u8) -> i32 {
    NVAPI_SETTING_NOT_FOUND
}

// ============================================================================
// NVIDIA Reflex Low Latency Implementation
// ============================================================================

pub extern "win64" fn NvAPI_D3D_SetSleepMode(
    _dev: usize,
    params: *const NV_SLEEP_MODE_PARAMS,
) -> i32 {
    if !params.is_null() {
        let p = unsafe { std::ptr::read_unaligned(params) };
        REFLEX_LOW_LATENCY_ENABLED.store(p.bLowLatencyMode != 0, Ordering::Relaxed);
        REFLEX_MIN_INTERVAL_US.store(p.minimumIntervalUs, Ordering::Relaxed);
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D_Sleep(_dev: usize) -> i32 {
    let interval_us = REFLEX_MIN_INTERVAL_US.load(Ordering::Relaxed);
    if interval_us > 0 && interval_us <= 33_333 {
        std::thread::yield_now();
    }
    NVAPI_OK
}

// `NV_LATENCY_RESULT_PARAMS_V1` (`nvapi.h`, `#pragma pack(push, 8)`):
// `version` (4) + pad (4) + `FrameReport[64]` (64 * 240) + `rsvd[32]`.
const NV_LATENCY_RESULT_PARAMS_V1_SIZE: usize = 4 + 4 + 64 * 240 + 32;
const NV_LATENCY_RESULT_PARAMS_VER1: u32 =
    (1 << 16) | (NV_LATENCY_RESULT_PARAMS_V1_SIZE as u32);
const _: () = assert!(NV_LATENCY_RESULT_PARAMS_V1_SIZE == 15_400);

#[repr(C)]
struct NvGetSleepStatusParamsV1 {
    version: u32,
    b_low_latency_mode: u8,
    b_fs_vrr: u8,
    b_cpl_vsync_on: u8,
    _pad0: u8,
    sleep_interval_us: u32,
    b_use_game_sleep: u8,
    b_fullscreen_iflip: u8,
    fg_multiplier: u8,
    b_dfg_control: u8,
    dfg_frame_time_target_us: u32,
    rsvd: [u8; 114],
    _pad1: [u8; 2],
}
const _: () = assert!(std::mem::size_of::<NvGetSleepStatusParamsV1>() == 136);
const NV_GET_SLEEP_STATUS_PARAMS_VER1: u32 =
    (1 << 16) | (std::mem::size_of::<NvGetSleepStatusParamsV1>() as u32);

unsafe extern "win64" fn nvapi_d3d_get_sleep_status(
    dev: usize,
    params: *mut NvGetSleepStatusParamsV1,
) -> i32 {
    if dev == 0 || params.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = std::ptr::read_unaligned(std::ptr::addr_of!((*params).version));
    if ver != NV_GET_SLEEP_STATUS_PARAMS_VER1 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    let enabled = u8::from(REFLEX_LOW_LATENCY_ENABLED.load(Ordering::Relaxed));
    std::ptr::write_unaligned(
        params,
        NvGetSleepStatusParamsV1 {
            version: ver,
            b_low_latency_mode: enabled,
            b_fs_vrr: 0,
            b_cpl_vsync_on: 0,
            _pad0: 0,
            sleep_interval_us: 0,
            b_use_game_sleep: 0,
            b_fullscreen_iflip: 0,
            fg_multiplier: 0,
            b_dfg_control: 0,
            dfg_frame_time_target_us: 0,
            rsvd: [0; 114],
            _pad1: [0; 2],
        },
    );
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D_GetLatency(dev: usize, latency_status: *mut u8) -> i32 {
    if dev == 0 || latency_status.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = unsafe { std::ptr::read_unaligned(latency_status as *const u32) };
    if ver != NV_LATENCY_RESULT_PARAMS_VER1 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    unsafe {
        std::ptr::write_bytes(latency_status.add(4), 0, NV_LATENCY_RESULT_PARAMS_V1_SIZE - 4);
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D_SetLatencyMarker(_dev: usize, marker_params: *const u64) -> i32 {
    if !marker_params.is_null() {
        let frame_id = unsafe { std::ptr::read_unaligned(marker_params.add(1)) };
        LAST_REFLEX_MARKER_FRAME.store(frame_id, Ordering::Relaxed);
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D12_SetAsyncFrameMarker(
    _queue: usize,
    _marker_params: *const u64,
) -> i32 {
    NVAPI_OK
}

pub(crate) fn set_reflex_options_raw(enabled: bool, min_interval_us: u32) {
    REFLEX_LOW_LATENCY_ENABLED.store(enabled, Ordering::Relaxed);
    REFLEX_MIN_INTERVAL_US.store(min_interval_us, Ordering::Relaxed);
}

pub(crate) fn note_reflex_marker(frame_id: u64) {
    LAST_REFLEX_MARKER_FRAME.store(frame_id, Ordering::Relaxed);
}

// ============================================================================
// D3D11/D3D12 Shader Extension & Raytracing Queries
// ============================================================================

#[repr(C)]
struct NvQueryModifiedWSupportParamsV1 {
    version: u32,
    b_modified_w_supported: u32,
}
const _: () = assert!(std::mem::size_of::<NvQueryModifiedWSupportParamsV1>() == 8);
const NV_QUERY_MODIFIED_W_SUPPORT_PARAMS_VER1: u32 =
    (1 << 16) | (std::mem::size_of::<NvQueryModifiedWSupportParamsV1>() as u32);

unsafe extern "win64" fn nvapi_d3d11_is_nv_shader_extn_opcode_supported(
    dev: usize,
    _opcode: u32,
    supported_out: *mut u8,
) -> i32 {
    if dev == 0 || supported_out.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(supported_out, 0);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_d3d_query_modified_w_support(
    dev: usize,
    params: *mut NvQueryModifiedWSupportParamsV1,
) -> i32 {
    if dev == 0 || params.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = std::ptr::read_unaligned(std::ptr::addr_of!((*params).version));
    if ver != NV_QUERY_MODIFIED_W_SUPPORT_PARAMS_VER1 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*params).b_modified_w_supported), 0);
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D12_IsNvShaderExtnOpCodeSupported(
    _dev: usize,
    _opcode: u32,
    supported_out: *mut u8,
) -> i32 {
    if !supported_out.is_null() {
        unsafe { std::ptr::write_unaligned(supported_out, 0) };
    }
    NVAPI_OK
}

pub extern "win64" fn NvAPI_D3D12_SetNvShaderExtnSlotSpace(
    _dev: usize,
    _uav_slot: u32,
    _uav_space: u32,
) -> i32 {
    NVAPI_OK
}

/// `NvAPI_D3D12_GetRaytracingCaps` (`nvapi.h`): vendor-specific DXR extensions
/// (SER, OMM, DMM, cluster ops, PTLAS, spheres, LSS, capture/replay) are not
/// exposed here, so valid queries zero the exact capability payload (`*_NONE`).
pub extern "win64" fn NvAPI_D3D12_GetRaytracingCaps(
    dev: usize,
    caps_type: u32,
    caps_out: *mut u32,
    caps_size: usize,
) -> i32 {
    if dev == 0 || caps_out.is_null() {
        return NVAPI_INVALID_POINTER;
    }
    let expected = match caps_type {
        // 0..=6 are 4-byte `NVAPI_D3D12_RAYTRACING_*_CAPS` enums (`0 == *_NONE`).
        0..=6 => 4,
        // 7: `NVAPI_D3D12_RAYTRACING_SHADER_IDENTIFIER_CAPTURE_REPLAY_CAPS_DATA` (Win64).
        7 => 32,
        _ => return NVAPI_INVALID_ARGUMENT,
    };
    if caps_size != expected {
        return NVAPI_INVALID_ARGUMENT;
    }
    unsafe { std::ptr::write_bytes(caps_out as *mut u8, 0, expected) };
    NVAPI_OK
}

#[repr(C)]
struct NvRect {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

#[repr(C)]
struct NvapiStereoCapsV1 {
    version: u32,
    flags: u32,
    reserved2: [u32; 3],
}

const NVAPI_STEREO_CAPS_VER1: u32 =
    (1 << 16) | (std::mem::size_of::<NvapiStereoCapsV1>() as u32);

#[inline]
fn nvapi_display_handle(idx: usize) -> usize {
    FAKE_DISPLAY_HANDLE_BASE | idx.saturating_add(1)
}

fn resolve_display_handle(handle: usize, count: usize) -> Option<usize> {
    if (handle & !0xFFF) != FAKE_DISPLAY_HANDLE_BASE {
        return None;
    }
    let idx = (handle & 0xFFF).checked_sub(1)?;
    (idx < count).then_some(idx)
}

fn primary_monitor_index(ms: &[crate::macos::display::Monitor]) -> Option<usize> {
    ms.iter()
        .position(|m| m.primary)
        .or_else(|| (!ms.is_empty()).then_some(0))
}

#[inline]
fn nvapi_display_id(idx: usize, m: &crate::macos::display::Monitor) -> u32 {
    if m.id != 0 {
        m.id
    } else {
        (idx as u32).saturating_add(1)
    }
}

fn parse_display_device_index(name: &str) -> Option<usize> {
    let stripped = name
        .strip_prefix(r"\\.\")
        .or_else(|| name.strip_prefix(r"\\"))?;
    let rest = stripped
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("DISPLAY"))
        .and_then(|_| stripped.get(7..))?;
    let one_based: usize = rest.parse().ok()?;
    one_based.checked_sub(1)
}

unsafe extern "win64" fn nvapi_enum_nvidia_display_handle(
    this_enum: u32,
    out_handle: *mut usize,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if out_handle.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    let idx = this_enum as usize;
    if idx >= ms.len() {
        return NVAPI_END_ENUMERATION;
    }
    std::ptr::write_unaligned(out_handle, nvapi_display_handle(idx));
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_get_associated_nvidia_display_handle(
    display_name: *const c_char,
    out_handle: *mut usize,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if display_name.is_null() || out_handle.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let Ok(name) = CStr::from_ptr(display_name).to_str() else {
        return NVAPI_INVALID_ARGUMENT;
    };
    let Some(idx) = parse_display_device_index(name) else {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    };
    let ms = crate::user32::monitor::guest_monitors(false);
    if idx >= ms.len() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    std::ptr::write_unaligned(out_handle, nvapi_display_handle(idx));
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_get_associated_nvidia_display_name(
    handle: usize,
    name_out: *mut u8,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if name_out.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    let Some(idx) = resolve_display_handle(handle, ms.len()) else {
        return NVAPI_EXPECTED_DISPLAY_HANDLE;
    };
    let name = format!(r"\\.\DISPLAY{}", idx + 1);
    write_short_string(name_out, &name);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_get_associated_display_output_id(
    handle: usize,
    output_id: *mut u32,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if output_id.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    let idx = if handle == 0 {
        // Per `nvapi.h`, `NVAPI_DEFAULT_HANDLE` (0) selects the primary display.
        match primary_monitor_index(&ms) {
            Some(i) => i,
            None => return NVAPI_NVIDIA_DEVICE_NOT_FOUND,
        }
    } else {
        match resolve_display_handle(handle, ms.len()) {
            Some(i) => i,
            None => return NVAPI_EXPECTED_DISPLAY_HANDLE,
        }
    };
    // Per `nvapi.h`, `outputId` is a single-bit mask for the active output.
    std::ptr::write_unaligned(output_id, 1u32 << (idx & 31));
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_get_physical_gpus_from_display(
    handle: usize,
    handles_out: *mut usize,
    count_out: *mut u32,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if handles_out.is_null() || count_out.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    if resolve_display_handle(handle, ms.len()).is_none() {
        return NVAPI_EXPECTED_DISPLAY_HANDLE;
    }
    std::ptr::write_unaligned(handles_out, FAKE_PHYS_GPU);
    std::ptr::write_unaligned(count_out, 1);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_disp_get_gdi_primary_display_id(display_id: *mut u32) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if display_id.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    let Some(idx) = primary_monitor_index(&ms) else {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    };
    std::ptr::write_unaligned(display_id, nvapi_display_id(idx, &ms[idx]));
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_disp_get_display_id_by_display_name(
    display_name: *const c_char,
    display_id: *mut u32,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if display_name.is_null() || display_id.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let Ok(name) = CStr::from_ptr(display_name).to_str() else {
        return NVAPI_INVALID_ARGUMENT;
    };
    let Some(idx) = parse_display_device_index(name) else {
        return NVAPI_INVALID_ARGUMENT;
    };
    let ms = crate::user32::monitor::guest_monitors(false);
    let Some(m) = ms.get(idx) else {
        return NVAPI_INVALID_ARGUMENT;
    };
    std::ptr::write_unaligned(display_id, nvapi_display_id(idx, m));
    NVAPI_OK
}

/// `NvAPI_Mosaic_GetDisplayViewportsByResolution` (`nvapi_lite_surround.h`).
///
/// macOS/iOS expose independent displays rather than an NVIDIA Mosaic/Surround
/// spanned topology, so valid queries return `NVAPI_MOSAIC_NOT_ACTIVE` (`-176`),
/// matching NVIDIA's driver and `dxvk-nvapi` when Surround is inactive.
unsafe extern "win64" fn nvapi_mosaic_get_display_viewports_by_resolution(
    display_id: u32,
    src_width: u32,
    src_height: u32,
    viewports: *mut NvRect,
    bezel_corrected: *mut u8,
) -> i32 {
    if !nvapi_enabled() {
        return NVAPI_NVIDIA_DEVICE_NOT_FOUND;
    }
    if display_id == 0 || viewports.is_null() || (src_width == 0) != (src_height == 0) {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ms = crate::user32::monitor::guest_monitors(false);
    let known = ms
        .iter()
        .enumerate()
        .any(|(idx, m)| nvapi_display_id(idx, m) == display_id);
    if !known {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(viewports, NvRect { left: 0, top: 0, right: 0, bottom: 0 });
    if !bezel_corrected.is_null() {
        std::ptr::write_unaligned(bezel_corrected, 0);
    }
    NVAPI_MOSAIC_NOT_ACTIVE
}

unsafe extern "win64" fn nvapi_stereo_is_enabled(is_enabled: *mut u8) -> i32 {
    if is_enabled.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    std::ptr::write_unaligned(is_enabled, 0);
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_stereo_disable() -> i32 {
    NVAPI_OK
}

unsafe extern "win64" fn nvapi_stereo_get_stereo_support(
    _monitor: usize,
    caps: *mut NvapiStereoCapsV1,
) -> i32 {
    if caps.is_null() {
        return NVAPI_INVALID_ARGUMENT;
    }
    let ver = std::ptr::read_unaligned(std::ptr::addr_of!((*caps).version));
    if ver != NVAPI_STEREO_CAPS_VER1 {
        return NVAPI_INCOMPATIBLE_STRUCT_VERSION;
    }
    // Per `nvapi.h`, return 0 for all stereo modes when stereoscopic output is unsupported.
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*caps).flags), 0);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*caps).reserved2), [0; 3]);
    NVAPI_OK
}

/// Primary entry point exported by `nvapi64.dll`: maps 32-bit hash IDs to function pointers.
pub extern "win64" fn nvapi_QueryInterface(id: u32) -> usize {
    let addr = match id {
        ID_NVAPI_INITIALIZE => NvAPI_Initialize as *const () as usize,
        ID_NVAPI_INITIALIZE_EX => nvapi_initialize_ex as *const () as usize,
        ID_NVAPI_UNLOAD => NvAPI_Unload as *const () as usize,
        ID_NVAPI_GET_ERROR_MESSAGE => NvAPI_GetErrorMessage as *const () as usize,
        ID_NVAPI_GET_INTERFACE_VERSION_STRING => {
            NvAPI_GetInterfaceVersionString as *const () as usize
        }
        ID_NVAPI_ENUM_PHYSICAL_GPUS => NvAPI_EnumPhysicalGPUs as *const () as usize,
        ID_NVAPI_ENUM_LOGICAL_GPUS => nvapi_enum_logical_gpus as *const () as usize,
        ID_NVAPI_GET_LOGICAL_GPU_FROM_PHYSICAL_GPU => {
            nvapi_get_logical_gpu_from_physical as *const () as usize
        }
        ID_NVAPI_GPU_GET_LOGICAL_GPU_INFO => nvapi_gpu_get_logical_gpu_info as *const () as usize,
        ID_NVAPI_GPU_GET_FULL_NAME => NvAPI_GPU_GetFullName as *const () as usize,
        ID_NVAPI_GPU_GET_MEMORY_INFO => NvAPI_GPU_GetMemoryInfo as *const () as usize,
        ID_NVAPI_GPU_GET_ARCH_INFO => NvAPI_GPU_GetArchInfo as *const () as usize,
        ID_NVAPI_SYS_GET_DRIVER_AND_BRANCH_VERSION => {
            NvAPI_SYS_GetDriverAndBranchVersion as *const () as usize
        }
        ID_NVAPI_D3D_GET_CURRENT_SLI_STATE => nvapi_d3d_get_current_sli_state as *const () as usize,
        ID_NVAPI_D3D_GET_OBJECT_HANDLE_FOR_RESOURCE => {
            nvapi_d3d_get_object_handle_for_resource as *const () as usize
        }
        ID_NVAPI_D3D_BEGIN_RESOURCE_RENDERING | ID_NVAPI_D3D_END_RESOURCE_RENDERING => {
            nvapi_d3d_resource_rendering_noop as *const () as usize
        }
        ID_NVAPI_D3D12_GET_GRAPHICS_CAPS => nvapi_d3d12_get_graphics_caps as *const () as usize,
        ID_NVAPI_D3D1X_GET_GRAPHICS_CAPS => nvapi_d3d1x_get_graphics_caps as *const () as usize,
        ID_NVAPI_D3D12_CREATE_CUBIN => nvapi_d3d12_create_cubin as *const () as usize,
        ID_NVAPI_D3D12_CREATE_CUBIN_WITH_NAME => {
            nvapi_d3d12_create_cubin_with_name as *const () as usize
        }
        ID_NVAPI_D3D12_CREATE_CUBIN_EX => nvapi_d3d12_create_cubin_ex as *const () as usize,
        ID_NVAPI_D3D12_CREATE_CUBIN_EX_V2 => nvapi_d3d12_create_cubin_ex_v2 as *const () as usize,
        ID_NVAPI_D3D12_DESTROY_CUBIN => nvapi_d3d12_destroy_cubin as *const () as usize,
        ID_NVAPI_D3D12_LAUNCH_CUBIN => nvapi_d3d12_launch_cubin as *const () as usize,
        ID_NVAPI_D3D12_GET_CUDA_TEXTURE_OBJECT => {
            nvapi_d3d12_get_cuda_texture_object as *const () as usize
        }
        ID_NVAPI_D3D12_GET_CUDA_SURFACE_OBJECT => {
            nvapi_d3d12_get_cuda_surface_object as *const () as usize
        }
        ID_NVAPI_D3D12_GET_CUDA_MERGED_TEX_SMP => {
            nvapi_d3d12_get_cuda_merged_tex_smp as *const () as usize
        }
        ID_NVAPI_D3D12_GET_CUDA_INDEP_DESC => nvapi_d3d12_get_cuda_indep_desc as *const () as usize,
        ID_NVAPI_D3D12_IS_FATBIN_PTX_SUPPORTED => {
            nvapi_d3d12_is_fatbin_ptx_supported as *const () as usize
        }
        ID_NVAPI_D3D12_CAPTURE_UAV_INFO => nvapi_d3d12_capture_uav_info as *const () as usize,
        ID_NVAPI_DRS_CREATE_SESSION => nvapi_drs_create_session as *const () as usize,
        ID_NVAPI_DRS_LOAD_SETTINGS | ID_NVAPI_DRS_DESTROY_SESSION => {
            nvapi_drs_ok_1 as *const () as usize
        }
        ID_NVAPI_DRS_FIND_PROFILE_BY_NAME => nvapi_drs_find_profile_by_name as *const () as usize,
        ID_NVAPI_DRS_GET_BASE_PROFILE => nvapi_drs_get_base_profile as *const () as usize,
        ID_NVAPI_DRS_FIND_APP_BY_NAME => nvapi_drs_find_app as *const () as usize,
        ID_NVAPI_DRS_GET_SETTING => nvapi_drs_get_setting as *const () as usize,
        ID_NVAPI_D3D_SET_SLEEP_MODE => NvAPI_D3D_SetSleepMode as *const () as usize,
        ID_NVAPI_D3D_GET_SLEEP_STATUS => nvapi_d3d_get_sleep_status as *const () as usize,
        ID_NVAPI_D3D_SLEEP => NvAPI_D3D_Sleep as *const () as usize,
        ID_NVAPI_D3D_GET_LATENCY => NvAPI_D3D_GetLatency as *const () as usize,
        ID_NVAPI_D3D_SET_LATENCY_MARKER => NvAPI_D3D_SetLatencyMarker as *const () as usize,
        ID_NVAPI_D3D12_SET_ASYNC_FRAME_MARKER => {
            NvAPI_D3D12_SetAsyncFrameMarker as *const () as usize
        }
        ID_NVAPI_D3D11_IS_NV_SHADER_EXTN_OPCODE_SUPPORTED => {
            nvapi_d3d11_is_nv_shader_extn_opcode_supported as *const () as usize
        }
        ID_NVAPI_D3D_QUERY_MODIFIED_W_SUPPORT => {
            nvapi_d3d_query_modified_w_support as *const () as usize
        }
        ID_NVAPI_D3D12_IS_NV_SHADER_EXTN_OPCODE_SUPPORTED => {
            NvAPI_D3D12_IsNvShaderExtnOpCodeSupported as *const () as usize
        }
        ID_NVAPI_D3D12_SET_NV_SHADER_EXTN_SLOT_SPACE
        | ID_NVAPI_D3D12_SET_NV_SHADER_EXTN_SLOT_SPACE_LOCAL_THREAD => {
            NvAPI_D3D12_SetNvShaderExtnSlotSpace as *const () as usize
        }
        ID_NVAPI_D3D12_GET_RAYTRACING_CAPS => NvAPI_D3D12_GetRaytracingCaps as *const () as usize,
        ID_NVAPI_ENUM_NVIDIA_DISPLAY_HANDLE => {
            nvapi_enum_nvidia_display_handle as *const () as usize
        }
        ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_NAME => {
            nvapi_get_associated_nvidia_display_name as *const () as usize
        }
        ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_HANDLE => {
            nvapi_get_associated_nvidia_display_handle as *const () as usize
        }
        ID_NVAPI_GET_ASSOCIATED_DISPLAY_OUTPUT_ID => {
            nvapi_get_associated_display_output_id as *const () as usize
        }
        ID_NVAPI_GET_PHYSICAL_GPUS_FROM_DISPLAY => {
            nvapi_get_physical_gpus_from_display as *const () as usize
        }
        ID_NVAPI_DISP_GET_GDI_PRIMARY_DISPLAY_ID => {
            nvapi_disp_get_gdi_primary_display_id as *const () as usize
        }
        ID_NVAPI_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME => {
            nvapi_disp_get_display_id_by_display_name as *const () as usize
        }
        ID_NVAPI_MOSAIC_GET_DISPLAY_VIEWPORTS_BY_RESOLUTION => {
            nvapi_mosaic_get_display_viewports_by_resolution as *const () as usize
        }
        ID_NVAPI_STEREO_GET_STEREO_SUPPORT => {
            nvapi_stereo_get_stereo_support as *const () as usize
        }
        ID_NVAPI_STEREO_DISABLE => nvapi_stereo_disable as *const () as usize,
        ID_NVAPI_STEREO_IS_ENABLED => nvapi_stereo_is_enabled as *const () as usize,
        _ => {
            if nvapi_enabled() {
                static UNKNOWN: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
                let mut g = UNKNOWN.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
                if g.insert(id) {
                    let ctx = if in_dlssg_call() { " (in dlssg call)" } else { "" };
                    log::debug!(target: "d3d", "nvapi64: unknown QueryInterface id {id:#010x}{ctx}");
                }
            }
            0
        }
    };
    if addr != 0 {
        crate::register_native_va(addr as u64, addr);
        crate::debug_assert_guest_callable(addr, "nvapi64::nvapi_QueryInterface");
    }
    addr
}

/// Secondary `nvapi64.dll` entry point queried by NVAPI's static loader for
/// `INvAPI_DirectD3D12GraphicsCommandList` direct dispatch (`nvapi.h`):
/// * `3` — `INvAPI_DirectD3D12GraphicsCommandList::DispatchGraphics(NvU32)`
/// * `4` — `INvAPI_DirectD3D12GraphicsCommandList::SetMarker(void*, NvU32)`
///
/// `DispatchGraphics` is an undocumented NVIDIA driver-only command-list extension
/// returning `void`, and `NvAPI_DirectD3D12GraphicsCommandList_Create` is kept
/// unimplemented (`NVAPI_NO_IMPLEMENTATION`) so callers are never handed a handle
/// that silently drops GPU work. Returning `0` lets NVAPI's static wrapper skip
/// cleanly without printing a missing-export warning or faking support.
pub extern "win64" fn nvapi_Direct_GetMethod(id: u32) -> usize {
    if nvapi_enabled() {
        static UNKNOWN_DIRECT: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
        let mut g = UNKNOWN_DIRECT.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
        if g.insert(id) {
            let name = match id {
                3 => " (INvAPI_DirectD3D12GraphicsCommandList::DispatchGraphics)",
                4 => " (INvAPI_DirectD3D12GraphicsCommandList::SetMarker)",
                _ => "",
            };
            log::debug!(target: "d3d", "nvapi64: unsupported Direct_GetMethod id {id:#x}{name}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvapi_query_interface_resolves_reflex_and_core() {
        let init_ptr = nvapi_QueryInterface(ID_NVAPI_INITIALIZE);
        assert_ne!(init_ptr, 0);
        let sleep_ptr = nvapi_QueryInterface(ID_NVAPI_D3D_SET_SLEEP_MODE);
        assert_eq!(sleep_ptr, NvAPI_D3D_SetSleepMode as *const () as usize);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D12_CREATE_CUBIN_WITH_NAME), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D12_LAUNCH_CUBIN), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D12_IS_FATBIN_PTX_SUPPORTED), 0);
    }

    #[test]
    fn scoped_dlssg_call_reports_blackwell_and_enables_init() {
        let mut arch = [0u32; 4];
        assert_eq!(NvAPI_GPU_GetArchInfo(FAKE_PHYS_GPU, arch.as_mut_ptr()), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
        assert_eq!(NvAPI_GPU_GetArchInfo(FAKE_LOG_GPU, arch.as_mut_ptr()), NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE);
        assert_eq!(NvAPI_GPU_GetArchInfo(FAKE_PHYS_GPU, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
        arch[0] = NV_GPU_ARCH_INFO_VER_1;
        assert_eq!(NvAPI_GPU_GetArchInfo(FAKE_PHYS_GPU, arch.as_mut_ptr()), NVAPI_OK);
        assert_eq!(arch[1], 0x190);
        with_dlssg_call(|| {
            assert_eq!(NvAPI_Initialize(), NVAPI_OK);
            arch[0] = NV_GPU_ARCH_INFO_VER_2;
            assert_eq!(NvAPI_GPU_GetArchInfo(FAKE_PHYS_GPU, arch.as_mut_ptr()), NVAPI_OK);
            assert_eq!(arch[1], 0x1B0);
        });
    }

    #[test]
    fn nvapi_enabled_precedence_and_vendor_override() {
        struct Restore(
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
            Option<std::ffi::OsString>,
        );
        impl Drop for Restore {
            fn drop(&mut self) {
                for (k, v) in [
                    ("PORT_ENABLE_NVAPI", &self.0),
                    ("AW2_ENABLE_NVAPI", &self.1),
                    ("PORT_GPU_VENDOR", &self.2),
                ] {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
        let _restore = Restore(
            std::env::var_os("PORT_ENABLE_NVAPI"),
            std::env::var_os("AW2_ENABLE_NVAPI"),
            std::env::var_os("PORT_GPU_VENDOR"),
        );

        std::env::remove_var("PORT_ENABLE_NVAPI");
        std::env::remove_var("AW2_ENABLE_NVAPI");
        std::env::remove_var("PORT_GPU_VENDOR");
        assert_eq!(NvAPI_Initialize(), NVAPI_NVIDIA_DEVICE_NOT_FOUND);

        // `PORT_GPU_VENDOR=nvidia` enables NVAPI and aligns driver version to 572.16.
        std::env::set_var("PORT_GPU_VENDOR", "nvidia");
        assert_eq!(NvAPI_Initialize(), NVAPI_OK);
        let mut drv = 0u32;
        let mut branch = [0u8; 64];
        assert_eq!(NvAPI_SYS_GetDriverAndBranchVersion(&mut drv, branch.as_mut_ptr()), NVAPI_OK);
        assert_eq!(drv, 57216);
        assert_eq!(CStr::from_bytes_until_nul(&branch).unwrap().to_str().unwrap(), "r572_00");

        // Scoped NGX snippet calls report 580.88 so 310.9.x RR2/Preset_F checks pass.
        with_dlssg_call(|| {
            assert_eq!(NvAPI_SYS_GetDriverAndBranchVersion(&mut drv, branch.as_mut_ptr()), NVAPI_OK);
            assert_eq!(drv, 58088);
            assert_eq!(CStr::from_bytes_until_nul(&branch).unwrap().to_str().unwrap(), "r580_00");
        });

        // Explicit `PORT_ENABLE_NVAPI=0` overrides `PORT_GPU_VENDOR=nvidia` and legacy alias.
        std::env::set_var("AW2_ENABLE_NVAPI", "1");
        std::env::set_var("PORT_ENABLE_NVAPI", "0");
        assert_eq!(NvAPI_Initialize(), NVAPI_NVIDIA_DEVICE_NOT_FOUND);

        // Empty canonical falls back to legacy alias.
        std::env::set_var("PORT_ENABLE_NVAPI", "");
        assert_eq!(NvAPI_Initialize(), NVAPI_OK);

        // Canonical `PORT_ENABLE_NVAPI=1` enables even on default Apple vendor.
        std::env::remove_var("PORT_GPU_VENDOR");
        std::env::remove_var("AW2_ENABLE_NVAPI");
        std::env::set_var("PORT_ENABLE_NVAPI", "1");
        assert_eq!(NvAPI_Initialize(), NVAPI_OK);

        // Scoped hosted NGX calls stay enabled even when `PORT_ENABLE_NVAPI=0`.
        std::env::set_var("PORT_ENABLE_NVAPI", "0");
        assert_eq!(NvAPI_Initialize(), NVAPI_NVIDIA_DEVICE_NOT_FOUND);
        with_dlssg_call(|| {
            assert_eq!(NvAPI_Initialize(), NVAPI_OK);
        });
    }

    #[test]
    fn nvapi_error_message_direct_get_method_and_stereo() {
        let mut buf = [0xAAu8; 64];
        assert_eq!(NvAPI_GetErrorMessage(-3, buf.as_mut_ptr()), NVAPI_OK);
        assert_eq!(
            CStr::from_bytes_until_nul(&buf).unwrap().to_str().unwrap(),
            "NVAPI_NO_IMPLEMENTATION"
        );
        assert_eq!(NvAPI_GetErrorMessage(NVAPI_NVIDIA_DEVICE_NOT_FOUND, buf.as_mut_ptr()), NVAPI_OK);
        assert_eq!(
            CStr::from_bytes_until_nul(&buf).unwrap().to_str().unwrap(),
            "NVAPI_NVIDIA_DEVICE_NOT_FOUND"
        );
        assert_eq!(NvAPI_GetErrorMessage(NVAPI_OK, buf.as_mut_ptr()), NVAPI_OK);
        assert_eq!(CStr::from_bytes_until_nul(&buf).unwrap().to_str().unwrap(), "NVAPI_OK");
        assert_eq!(NvAPI_GetErrorMessage(-3, std::ptr::null_mut()), NVAPI_OK);

        assert_eq!(nvapi_Direct_GetMethod(3), 0);
        assert_eq!(nvapi_Direct_GetMethod(4), 0);

        let stereo_ptr = nvapi_QueryInterface(ID_NVAPI_STEREO_IS_ENABLED);
        assert_ne!(stereo_ptr, 0);
        let mut enabled = 1u8;
        unsafe {
            assert_eq!(nvapi_stereo_is_enabled(std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_stereo_is_enabled(&mut enabled), NVAPI_OK);
        }
        assert_eq!(enabled, 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_STEREO_DISABLE), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_STEREO_GET_STEREO_SUPPORT), 0);
        assert_eq!(std::mem::size_of::<NvapiStereoCapsV1>(), 20);
        assert_eq!(NVAPI_STEREO_CAPS_VER1, 0x0001_0014);
        let mut caps = NvapiStereoCapsV1 { version: 0, flags: 7, reserved2: [1, 2, 3] };
        unsafe {
            assert_eq!(nvapi_stereo_disable(), NVAPI_OK);
            assert_eq!(nvapi_stereo_get_stereo_support(0, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_stereo_get_stereo_support(0, &mut caps), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
            caps.version = NVAPI_STEREO_CAPS_VER1;
            assert_eq!(nvapi_stereo_get_stereo_support(0, &mut caps), NVAPI_OK);
        }
        assert_eq!(caps.flags, 0);
        assert_eq!(caps.reserved2, [0, 0, 0]);
    }

    #[test]
    fn nvapi_disp_ids_mosaic_and_status_codes() {
        assert_eq!(std::mem::size_of::<NvRect>(), 16);
        assert_eq!(NVAPI_SETTING_NOT_FOUND, -160);
        assert_eq!(NVAPI_EXECUTABLE_NOT_FOUND, -166);
        assert_eq!(NVAPI_MOSAIC_NOT_ACTIVE, -176);

        let mut msg = [0u8; 64];
        assert_eq!(NvAPI_GetErrorMessage(NVAPI_MOSAIC_NOT_ACTIVE, msg.as_mut_ptr()), NVAPI_OK);
        assert_eq!(CStr::from_bytes_until_nul(&msg).unwrap().to_str().unwrap(), "NVAPI_MOSAIC_NOT_ACTIVE");
        assert_eq!(NvAPI_GetErrorMessage(NVAPI_SETTING_NOT_FOUND, msg.as_mut_ptr()), NVAPI_OK);
        assert_eq!(CStr::from_bytes_until_nul(&msg).unwrap().to_str().unwrap(), "NVAPI_SETTING_NOT_FOUND");
        assert_eq!(NvAPI_GetErrorMessage(NVAPI_EXECUTABLE_NOT_FOUND, msg.as_mut_ptr()), NVAPI_OK);
        assert_eq!(CStr::from_bytes_until_nul(&msg).unwrap().to_str().unwrap(), "NVAPI_EXECUTABLE_NOT_FOUND");

        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                for (k, v) in [
                    ("PORT_ENABLE_NVAPI", &self.0),
                    ("AW2_ENABLE_NVAPI", &self.1),
                    ("PORT_GPU_VENDOR", &self.2),
                ] {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
        let _restore = Restore(
            std::env::var_os("PORT_ENABLE_NVAPI"),
            std::env::var_os("AW2_ENABLE_NVAPI"),
            std::env::var_os("PORT_GPU_VENDOR"),
        );
        std::env::remove_var("PORT_ENABLE_NVAPI");
        std::env::remove_var("AW2_ENABLE_NVAPI");
        std::env::remove_var("PORT_GPU_VENDOR");

        let mut id = 0u32;
        unsafe {
            assert_eq!(nvapi_disp_get_gdi_primary_display_id(&mut id), NVAPI_NVIDIA_DEVICE_NOT_FOUND);
            assert_eq!(
                nvapi_disp_get_display_id_by_display_name(c"\\\\.\\DISPLAY1".as_ptr(), &mut id),
                NVAPI_NVIDIA_DEVICE_NOT_FOUND
            );
        }

        std::env::set_var("PORT_GPU_VENDOR", "nvidia");
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_DISP_GET_GDI_PRIMARY_DISPLAY_ID), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_MOSAIC_GET_DISPLAY_VIEWPORTS_BY_RESOLUTION), 0);

        unsafe {
            assert_eq!(nvapi_disp_get_gdi_primary_display_id(std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
            // Unaligned output write.
            let mut raw = [0u8; 8];
            assert_eq!(
                nvapi_disp_get_gdi_primary_display_id(raw[1..].as_mut_ptr() as *mut u32),
                NVAPI_OK
            );
            id = u32::from_le_bytes(raw[1..5].try_into().unwrap());
            assert_ne!(id, 0);

            let mut by_name = 0u32;
            assert_eq!(
                nvapi_disp_get_display_id_by_display_name(c"\\\\.\\display1".as_ptr(), &mut by_name),
                NVAPI_OK
            );
            assert_eq!(by_name, id);
            assert_eq!(
                nvapi_disp_get_display_id_by_display_name(c"\\\\DISPLAY1".as_ptr(), &mut by_name),
                NVAPI_OK
            );
            assert_eq!(by_name, id);
            assert_eq!(
                nvapi_disp_get_display_id_by_display_name(c"DISPLAY1".as_ptr(), &mut by_name),
                NVAPI_INVALID_ARGUMENT
            );
            assert_eq!(
                nvapi_disp_get_display_id_by_display_name(c"\\\\.\\DISPLAY999".as_ptr(), &mut by_name),
                NVAPI_INVALID_ARGUMENT
            );

            let mut vp = NvRect { left: 1, top: 2, right: 3, bottom: 4 };
            let mut bezel = 9u8;
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(0, 1920, 1080, &mut vp, &mut bezel),
                NVAPI_INVALID_ARGUMENT
            );
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(id, 1920, 0, &mut vp, &mut bezel),
                NVAPI_INVALID_ARGUMENT
            );
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(id, 1920, 1080, std::ptr::null_mut(), &mut bezel),
                NVAPI_INVALID_ARGUMENT
            );
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(0xDEAD_BEEF, 1920, 1080, &mut vp, &mut bezel),
                NVAPI_INVALID_ARGUMENT
            );
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(id, 0, 0, &mut vp, &mut bezel),
                NVAPI_MOSAIC_NOT_ACTIVE
            );
            assert_eq!((vp.left, vp.top, vp.right, vp.bottom, bezel), (0, 0, 0, 0, 0));
            assert_eq!(
                nvapi_mosaic_get_display_viewports_by_resolution(id, 1920, 1080, &mut vp, std::ptr::null_mut()),
                NVAPI_MOSAIC_NOT_ACTIVE
            );

            // Display handle enumeration and display -> name / outputId / GPU queries.
            for qid in [
                ID_NVAPI_ENUM_NVIDIA_DISPLAY_HANDLE,
                ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_NAME,
                ID_NVAPI_GET_ASSOCIATED_NVIDIA_DISPLAY_HANDLE,
                ID_NVAPI_GET_ASSOCIATED_DISPLAY_OUTPUT_ID,
                ID_NVAPI_GET_PHYSICAL_GPUS_FROM_DISPLAY,
            ] {
                assert_ne!(nvapi_QueryInterface(qid), 0);
            }
            let mut h = 0usize;
            assert_eq!(nvapi_enum_nvidia_display_handle(0, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_enum_nvidia_display_handle(0, &mut h), NVAPI_OK);
            assert_ne!(h, 0);
            assert_eq!(nvapi_enum_nvidia_display_handle(999, &mut h), NVAPI_END_ENUMERATION);

            let mut h_by_name = 0usize;
            assert_eq!(
                nvapi_get_associated_nvidia_display_handle(c"\\\\.\\display1".as_ptr(), &mut h_by_name),
                NVAPI_OK
            );
            assert_eq!(h_by_name, h);
            assert_eq!(
                nvapi_get_associated_nvidia_display_handle(c"\\\\.\\DISPLAY999".as_ptr(), &mut h_by_name),
                NVAPI_NVIDIA_DEVICE_NOT_FOUND
            );
            assert_eq!(
                nvapi_get_associated_nvidia_display_handle(std::ptr::null(), &mut h_by_name),
                NVAPI_INVALID_ARGUMENT
            );

            let mut disp_name = [0xAAu8; NVAPI_SHORT_STRING_MAX];
            assert_eq!(nvapi_get_associated_nvidia_display_name(0, disp_name.as_mut_ptr()), NVAPI_EXPECTED_DISPLAY_HANDLE);
            assert_eq!(nvapi_get_associated_nvidia_display_name(h, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_get_associated_nvidia_display_name(h, disp_name.as_mut_ptr()), NVAPI_OK);
            assert_eq!(CStr::from_bytes_until_nul(&disp_name).unwrap().to_str().unwrap(), r"\\.\DISPLAY1");

            let mut out_id_raw = [0xFFu8; 8];
            assert_eq!(
                nvapi_get_associated_display_output_id(h, out_id_raw[1..].as_mut_ptr() as *mut u32),
                NVAPI_OK
            );
            let out_id = u32::from_le_bytes(out_id_raw[1..5].try_into().unwrap());
            assert_eq!(out_id, 1);
            let mut default_out_id = 0u32;
            assert_eq!(nvapi_get_associated_display_output_id(0, &mut default_out_id), NVAPI_OK);
            assert_eq!(default_out_id.count_ones(), 1);
            assert_eq!(nvapi_get_associated_display_output_id(0xDEAD_BEEF, &mut default_out_id), NVAPI_EXPECTED_DISPLAY_HANDLE);
            assert_eq!(nvapi_get_associated_display_output_id(h, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);

            let mut gpus = [0usize; 64];
            let mut gpu_count = 0u32;
            assert_eq!(nvapi_get_physical_gpus_from_display(0, gpus.as_mut_ptr(), &mut gpu_count), NVAPI_EXPECTED_DISPLAY_HANDLE);
            assert_eq!(nvapi_get_physical_gpus_from_display(h, std::ptr::null_mut(), &mut gpu_count), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_get_physical_gpus_from_display(h, gpus.as_mut_ptr(), &mut gpu_count), NVAPI_OK);
            assert_eq!(gpu_count, 1);
            assert_eq!(gpus[0], FAKE_PHYS_GPU);
        }
    }

    #[test]
    fn nvapi_hashes_handles_memory_latency_rt_caps_and_queries() {
        // Official `nvapi_interface.h` hashes.
        assert_eq!(ID_NVAPI_D3D12_GET_RAYTRACING_CAPS, 0x85A6_C2A0);
        assert_eq!(ID_NVAPI_D3D12_SET_NV_SHADER_EXTN_SLOT_SPACE_LOCAL_THREAD, 0x43D8_67C0);
        assert_ne!(nvapi_QueryInterface(0x85A6_C2A0), 0);
        assert_ne!(nvapi_QueryInterface(0x43D8_67C0), 0);
        assert_eq!(nvapi_QueryInterface(0x84C7_2246), 0);
        assert_eq!(nvapi_QueryInterface(0x096E_836E), 0);

        // Logical vs physical GPU enumeration return distinct handles.
        let mut phys = 0usize;
        let mut log = 0usize;
        let mut count = 0u32;
        assert_eq!(NvAPI_EnumPhysicalGPUs(&mut phys, &mut count), NVAPI_OK);
        assert_eq!((phys, count), (FAKE_PHYS_GPU, 1));
        unsafe {
            assert_eq!(nvapi_enum_logical_gpus(std::ptr::null_mut(), &mut count), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_enum_logical_gpus(&mut log, &mut count), NVAPI_OK);
        }
        assert_eq!((log, count), (FAKE_LOG_GPU, 1));

        // Full GPU name matches active Metal device (or fallback) and rejects invalid handle/null.
        let mut full_name = [0xCCu8; NVAPI_SHORT_STRING_MAX];
        assert_eq!(NvAPI_GPU_GetFullName(FAKE_PHYS_GPU, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
        assert_eq!(NvAPI_GPU_GetFullName(FAKE_LOG_GPU, full_name.as_mut_ptr()), NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE);
        assert_eq!(NvAPI_GPU_GetFullName(FAKE_PHYS_GPU, full_name.as_mut_ptr()), NVAPI_OK);
        let name_str = CStr::from_bytes_until_nul(&full_name).unwrap().to_str().unwrap();
        assert!(!name_str.is_empty());
        if let Some(dev) = crate::d3d12::mtl::device() {
            assert_eq!(name_str, dev.name.as_str());
        }

        // Memory info validates version/handle and never writes past V1 (20 bytes).
        assert_eq!(NvAPI_GPU_GetMemoryInfo(FAKE_PHYS_GPU, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
        let mut mem_v1 = [0xDEAD_BEEFu32; 8];
        mem_v1[0] = 0;
        assert_eq!(NvAPI_GPU_GetMemoryInfo(FAKE_LOG_GPU, mem_v1.as_mut_ptr()), NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE);
        assert_eq!(NvAPI_GPU_GetMemoryInfo(FAKE_PHYS_GPU, mem_v1.as_mut_ptr()), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
        mem_v1[0] = NV_DISPLAY_DRIVER_MEMORY_INFO_VER_1;
        assert_eq!(NvAPI_GPU_GetMemoryInfo(FAKE_PHYS_GPU, mem_v1.as_mut_ptr()), NVAPI_OK);
        assert_eq!(mem_v1[3], 0); // systemVideoMemory
        assert_eq!(mem_v1[5], 0xDEAD_BEEF, "V1 must not write past 20 bytes");
        assert!(mem_v1[2] <= mem_v1[1]);
        if let Some(dev) = crate::d3d12::mtl::device() {
            assert_eq!(mem_v1[1], (dev.reported_vram() / 1024).min(u32::MAX as u64) as u32);
        }

        let mut mem_v3 = [0xDEAD_BEEFu32; 8];
        mem_v3[0] = NV_DISPLAY_DRIVER_MEMORY_INFO_VER_3;
        assert_eq!(NvAPI_GPU_GetMemoryInfo(FAKE_PHYS_GPU, mem_v3.as_mut_ptr()), NVAPI_OK);
        assert!(mem_v3[5] <= mem_v3[2]);
        assert_eq!((mem_v3[6], mem_v3[7]), (0, 0));

        // SLI state V1/V2 and D3D12 graphics caps version checks.
        let mut sli = [0xAAu32; 8];
        unsafe {
            assert_eq!(nvapi_d3d_get_current_sli_state(0, sli.as_mut_ptr()), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_d3d_get_current_sli_state(1, sli.as_mut_ptr()), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
            sli[0] = NV_GET_CURRENT_SLI_STATE_VER1;
            assert_eq!(nvapi_d3d_get_current_sli_state(1, sli.as_mut_ptr()), NVAPI_OK);
            assert_eq!((sli[1], sli[2], sli[7]), (1, 1, 0xAA));
            sli[0] = NV_GET_CURRENT_SLI_STATE_VER2;
            assert_eq!(nvapi_d3d_get_current_sli_state(1, sli.as_mut_ptr()), NVAPI_OK);
            assert_eq!(sli[7], 0);

            let mut gcaps = NvD3d12GraphicsCapsV1 {
                flags: 1,
                major_sm: 0,
                minor_sm: 0,
                major_cuda_sm: 0,
                minor_cuda_sm: 0,
                reserved: [9; 5],
            };
            assert_eq!(nvapi_d3d12_get_graphics_caps(0, NV_D3D12_GRAPHICS_CAPS_VER1, &mut gcaps), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_d3d12_get_graphics_caps(1, 0, &mut gcaps), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
            assert_eq!(nvapi_d3d12_get_graphics_caps(1, NV_D3D12_GRAPHICS_CAPS_VER1, &mut gcaps), NVAPI_OK);
            assert_eq!((gcaps.flags, gcaps.major_sm, gcaps.minor_sm), (0, 8, 9));
        }

        // `NvAPI_D3D_GetLatency` clears the full 15,400-byte V1 struct (including unaligned).
        let mut latency = vec![0x5Au8; NV_LATENCY_RESULT_PARAMS_V1_SIZE + 2];
        assert_eq!(NvAPI_D3D_GetLatency(0, latency[1..].as_mut_ptr()), NVAPI_INVALID_ARGUMENT);
        assert_eq!(NvAPI_D3D_GetLatency(1, std::ptr::null_mut()), NVAPI_INVALID_ARGUMENT);
        latency[1..5].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(NvAPI_D3D_GetLatency(1, latency[1..].as_mut_ptr()), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
        latency[1..5].copy_from_slice(&NV_LATENCY_RESULT_PARAMS_VER1.to_le_bytes());
        assert_eq!(NvAPI_D3D_GetLatency(1, latency[1..].as_mut_ptr()), NVAPI_OK);
        assert_eq!(latency[0], 0x5A);
        assert_eq!(latency[NV_LATENCY_RESULT_PARAMS_V1_SIZE + 1], 0x5A);
        assert!(latency[5..NV_LATENCY_RESULT_PARAMS_V1_SIZE + 1].iter().all(|&b| b == 0));

        // `NvAPI_D3D_GetSleepStatus`.
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D_GET_SLEEP_STATUS), 0);
        let prev_ll = REFLEX_LOW_LATENCY_ENABLED.load(Ordering::Relaxed);
        let prev_iv = REFLEX_MIN_INTERVAL_US.load(Ordering::Relaxed);
        set_reflex_options_raw(true, 1000);
        let mut status_raw = [0xEEu8; std::mem::size_of::<NvGetSleepStatusParamsV1>() + 2];
        unsafe {
            let p = status_raw[1..].as_mut_ptr() as *mut NvGetSleepStatusParamsV1;
            assert_eq!(nvapi_d3d_get_sleep_status(0, p), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_d3d_get_sleep_status(1, p), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
            status_raw[1..5].copy_from_slice(&NV_GET_SLEEP_STATUS_PARAMS_VER1.to_le_bytes());
            assert_eq!(nvapi_d3d_get_sleep_status(1, p), NVAPI_OK);
            let s = std::ptr::read_unaligned(p);
            assert_eq!(s.version, NV_GET_SLEEP_STATUS_PARAMS_VER1);
            assert_eq!(s.b_low_latency_mode, 1);
            assert_eq!(s.sleep_interval_us, 0);
            assert!(s.rsvd.iter().all(|&b| b == 0));
        }
        set_reflex_options_raw(prev_ll, prev_iv);

        // `NvAPI_D3D12_GetRaytracingCaps` validates pointers, type, and exact payload size.
        let mut rt_enum = 0xFFFF_FFFFu32;
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(0, 0, &mut rt_enum, 4), NVAPI_INVALID_POINTER);
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 0, std::ptr::null_mut(), 4), NVAPI_INVALID_POINTER);
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 0, &mut rt_enum, 0), NVAPI_INVALID_ARGUMENT);
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 0, &mut rt_enum, 8), NVAPI_INVALID_ARGUMENT);
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 99, &mut rt_enum, 4), NVAPI_INVALID_ARGUMENT);
        for t in 0..=6 {
            rt_enum = 0xFFFF_FFFF;
            assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, t, &mut rt_enum, 4), NVAPI_OK);
            assert_eq!(rt_enum, 0);
        }
        let mut rt_replay = [0x77u8; 34];
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 7, rt_replay[1..].as_mut_ptr() as *mut u32, 4), NVAPI_INVALID_ARGUMENT);
        assert_eq!(NvAPI_D3D12_GetRaytracingCaps(1, 7, rt_replay[1..].as_mut_ptr() as *mut u32, 32), NVAPI_OK);
        assert_eq!((rt_replay[0], rt_replay[33]), (0x77, 0x77));
        assert!(rt_replay[1..33].iter().all(|&b| b == 0));

        // DRS profile lookup, D3D11 shader extn, and Modified-W queries.
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_DRS_FIND_PROFILE_BY_NAME), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D11_IS_NV_SHADER_EXTN_OPCODE_SUPPORTED), 0);
        assert_ne!(nvapi_QueryInterface(ID_NVAPI_D3D_QUERY_MODIFIED_W_SUPPORT), 0);
        unsafe {
            let mut prof = 0usize;
            let pname = [b'x' as u16, 0];
            assert_eq!(nvapi_drs_find_profile_by_name(0, pname.as_ptr(), &mut prof), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_drs_find_profile_by_name(FAKE_DRS_SESSION, pname.as_ptr(), &mut prof), NVAPI_PROFILE_NOT_FOUND);

            let mut sup = 1u8;
            assert_eq!(nvapi_d3d11_is_nv_shader_extn_opcode_supported(0, 1, &mut sup), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_d3d11_is_nv_shader_extn_opcode_supported(1, 1, &mut sup), NVAPI_OK);
            assert_eq!(sup, 0);

            let mut mw = NvQueryModifiedWSupportParamsV1 { version: 0, b_modified_w_supported: 1 };
            assert_eq!(nvapi_d3d_query_modified_w_support(0, &mut mw), NVAPI_INVALID_ARGUMENT);
            assert_eq!(nvapi_d3d_query_modified_w_support(1, &mut mw), NVAPI_INCOMPATIBLE_STRUCT_VERSION);
            mw.version = NV_QUERY_MODIFIED_W_SUPPORT_PARAMS_VER1;
            assert_eq!(nvapi_d3d_query_modified_w_support(1, &mut mw), NVAPI_OK);
            assert_eq!(mw.b_modified_w_supported, 0);
        }
    }
}
