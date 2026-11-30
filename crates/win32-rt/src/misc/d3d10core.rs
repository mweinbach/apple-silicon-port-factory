// Ported from Wine 11.23 dlls/d3d10core/ (LGPL-2.1-or-later)
//! d3d10core.dll: Core Direct3D 10 / 10.1 COM runtime (`D3D10CoreCreateDevice`,
//! `D3D10CoreGetSupportedVersions`, `D3D10CoreRegisterLayers`) plus full
//! `ID3D10Device` / `ID3D10Device1`, `IDXGIDevice1` / `ID3D10Multithread`
//! tear-offs, resources, views, state objects, shaders, queries, and
//! `IDXGISwapChain` integration.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, name_iid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid, PrivateData,
    IID_IUnknown,
};
use crate::dxgi::adapter::{
    IID_IDXGIAdapter, IID_IDXGIDevice, IID_IDXGIDevice1, UMD_DRIVER_VERSION,
};
use crate::dxgi::swapchain::{
    IID_IDXGIDeviceSubObject, IID_IDXGISwapChain, SwapChainDesc,
};
use crate::dxgi::{CreateDXGIFactory, IID_IDXGIFactory, IID_IDXGIObject};
use crate::types::*;
use crate::user32::RECT;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & IIDs (<d3d10.idl>, <d3d10_1.idl>)
// ---------------------------------------------------------------------------

pub const D3D10_SDK_VERSION: u32 = 29;
pub const D3D10_1_SDK_VERSION: u32 = 0x20;

pub const D3D_FEATURE_LEVEL_9_1: u32 = 0x9100;
pub const D3D_FEATURE_LEVEL_9_2: u32 = 0x9200;
pub const D3D_FEATURE_LEVEL_9_3: u32 = 0x9300;
pub const D3D_FEATURE_LEVEL_10_0: u32 = 0xA000;
pub const D3D_FEATURE_LEVEL_10_1: u32 = 0xA100;

pub const D3D10_DRIVER_TYPE_HARDWARE: u32 = 0;
pub const D3D10_DRIVER_TYPE_REFERENCE: u32 = 1;
pub const D3D10_DRIVER_TYPE_NULL: u32 = 2;
pub const D3D10_DRIVER_TYPE_SOFTWARE: u32 = 3;
pub const D3D10_DRIVER_TYPE_WARP: u32 = 5;

pub const D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT: usize = 14;
pub const D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT: usize = 128;
pub const D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT: usize = 16;
pub const D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT: usize = 16;
pub const D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT: usize = 8;
pub const D3D10_SO_BUFFER_SLOT_COUNT: usize = 4;
pub const D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE: usize = 16;

pub const D3D10_RESOURCE_DIMENSION_UNKNOWN: u32 = 0;
pub const D3D10_RESOURCE_DIMENSION_BUFFER: u32 = 1;
pub const D3D10_RESOURCE_DIMENSION_TEXTURE1D: u32 = 2;
pub const D3D10_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
pub const D3D10_RESOURCE_DIMENSION_TEXTURE3D: u32 = 4;

const DXGI_ERROR_INVALID_CALL: HRESULT = 0x887A_0001u32 as i32;
const DXGI_ERROR_UNSUPPORTED: HRESULT = 0x887A_0004u32 as i32;

pub const IID_ID3D10DeviceChild: Guid = guid("9b7e4c00-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Resource: Guid = guid("9b7e4c01-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Buffer: Guid = guid("9b7e4c02-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Texture1D: Guid = guid("9b7e4c03-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Texture2D: Guid = guid("9b7e4c04-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Texture3D: Guid = guid("9b7e4c05-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10View: Guid = guid("c902b03f-60a7-49ba-9936-2a3ab37a7e33");
pub const IID_ID3D10ShaderResourceView: Guid = guid("9b7e4c07-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10ShaderResourceView1: Guid = guid("9b7e4c87-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10RenderTargetView: Guid = guid("9b7e4c08-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10DepthStencilView: Guid = guid("9b7e4c09-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10VertexShader: Guid = guid("9b7e4c0a-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10InputLayout: Guid = guid("9b7e4c0b-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10SamplerState: Guid = guid("9b7e4c0c-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Asynchronous: Guid = guid("9b7e4c0d-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Query: Guid = guid("9b7e4c0e-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Device: Guid = guid("9b7e4c0f-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Device1: Guid = guid("9b7e4c8f-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Predicate: Guid = guid("9b7e4c10-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10Counter: Guid = guid("9b7e4c11-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D10BlendState: Guid = guid("edad8d19-8a35-4d6d-8566-2ea276cde161");
pub const IID_ID3D10BlendState1: Guid = guid("edad8d99-8a35-4d6d-8566-2ea276cde161");
pub const IID_ID3D10DepthStencilState: Guid = guid("2b4b1cc8-a4ad-41f8-8322-ca86fc3ec675");
pub const IID_ID3D10GeometryShader: Guid = guid("6316be88-54cd-4040-ab44-20461bc81f68");
pub const IID_ID3D10PixelShader: Guid = guid("4968b601-9d00-4cde-8346-8e7f675819b6");
pub const IID_ID3D10RasterizerState: Guid = guid("a2a07292-89af-4345-be2e-c53d9fbb6e9f");
pub const IID_ID3D10Multithread: Guid = guid("9b7e4e00-342c-4106-a19f-4f2704f689f0");

pub(crate) fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        crate::dxgi::register_names();
        for (g, n) in [
            (IID_ID3D10DeviceChild, "ID3D10DeviceChild"),
            (IID_ID3D10Resource, "ID3D10Resource"),
            (IID_ID3D10Buffer, "ID3D10Buffer"),
            (IID_ID3D10Texture1D, "ID3D10Texture1D"),
            (IID_ID3D10Texture2D, "ID3D10Texture2D"),
            (IID_ID3D10Texture3D, "ID3D10Texture3D"),
            (IID_ID3D10View, "ID3D10View"),
            (IID_ID3D10ShaderResourceView, "ID3D10ShaderResourceView"),
            (IID_ID3D10ShaderResourceView1, "ID3D10ShaderResourceView1"),
            (IID_ID3D10RenderTargetView, "ID3D10RenderTargetView"),
            (IID_ID3D10DepthStencilView, "ID3D10DepthStencilView"),
            (IID_ID3D10VertexShader, "ID3D10VertexShader"),
            (IID_ID3D10InputLayout, "ID3D10InputLayout"),
            (IID_ID3D10SamplerState, "ID3D10SamplerState"),
            (IID_ID3D10Asynchronous, "ID3D10Asynchronous"),
            (IID_ID3D10Query, "ID3D10Query"),
            (IID_ID3D10Device, "ID3D10Device"),
            (IID_ID3D10Device1, "ID3D10Device1"),
            (IID_ID3D10Predicate, "ID3D10Predicate"),
            (IID_ID3D10Counter, "ID3D10Counter"),
            (IID_ID3D10BlendState, "ID3D10BlendState"),
            (IID_ID3D10BlendState1, "ID3D10BlendState1"),
            (IID_ID3D10DepthStencilState, "ID3D10DepthStencilState"),
            (IID_ID3D10GeometryShader, "ID3D10GeometryShader"),
            (IID_ID3D10PixelShader, "ID3D10PixelShader"),
            (IID_ID3D10RasterizerState, "ID3D10RasterizerState"),
            (IID_ID3D10Multithread, "ID3D10Multithread"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// Exact Win64 ABI Structs (<d3d10.idl>, <d3d10_1.idl>)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3D10_VIEWPORT {
    pub top_left_x: i32,
    pub top_left_y: i32,
    pub width: u32,
    pub height: u32,
    pub min_depth: f32,
    pub max_depth: f32,
}
const _: () = assert!(std::mem::size_of::<D3D10_VIEWPORT>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_BUFFER_DESC {
    pub byte_width: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_BUFFER_DESC>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_TEXTURE1D_DESC {
    pub width: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_TEXTURE1D_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXGI_SAMPLE_DESC {
    pub count: u32,
    pub quality: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_TEXTURE2D_DESC {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub array_size: u32,
    pub format: u32,
    pub sample_desc: DXGI_SAMPLE_DESC,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_TEXTURE2D_DESC>() == 44);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_TEXTURE3D_DESC {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mip_levels: u32,
    pub format: u32,
    pub usage: u32,
    pub bind_flags: u32,
    pub cpu_access_flags: u32,
    pub misc_flags: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_TEXTURE3D_DESC>() == 36);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3D10_SUBRESOURCE_DATA {
    pub sys_mem: *const c_void,
    pub sys_mem_pitch: u32,
    pub sys_mem_slice_pitch: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_SUBRESOURCE_DATA>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3D10_MAPPED_TEXTURE2D {
    pub data: *mut c_void,
    pub row_pitch: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_MAPPED_TEXTURE2D>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3D10_MAPPED_TEXTURE3D {
    pub data: *mut c_void,
    pub row_pitch: u32,
    pub depth_pitch: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_MAPPED_TEXTURE3D>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_BOX {
    pub left: u32,
    pub top: u32,
    pub front: u32,
    pub right: u32,
    pub bottom: u32,
    pub back: u32,
}
const _: () = assert!(std::mem::size_of::<D3D10_BOX>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_SHADER_RESOURCE_VIEW_DESC {
    pub format: u32,
    pub view_dimension: u32,
    pub union_words: [u32; 4],
}
const _: () = assert!(std::mem::size_of::<D3D10_SHADER_RESOURCE_VIEW_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_RENDER_TARGET_VIEW_DESC {
    pub format: u32,
    pub view_dimension: u32,
    pub union_words: [u32; 3],
}
const _: () = assert!(std::mem::size_of::<D3D10_RENDER_TARGET_VIEW_DESC>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_DEPTH_STENCIL_VIEW_DESC {
    pub format: u32,
    pub view_dimension: u32,
    pub union_words: [u32; 3],
}
const _: () = assert!(std::mem::size_of::<D3D10_DEPTH_STENCIL_VIEW_DESC>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_BLEND_DESC {
    pub alpha_to_coverage_enable: BOOL,
    pub blend_enable: [BOOL; 8],
    pub src_blend: u32,
    pub dest_blend: u32,
    pub blend_op: u32,
    pub src_blend_alpha: u32,
    pub dest_blend_alpha: u32,
    pub blend_op_alpha: u32,
    pub render_target_write_mask: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<D3D10_BLEND_DESC>() == 68);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_RENDER_TARGET_BLEND_DESC1 {
    pub blend_enable: BOOL,
    pub src_blend: u32,
    pub dest_blend: u32,
    pub blend_op: u32,
    pub src_blend_alpha: u32,
    pub dest_blend_alpha: u32,
    pub blend_op_alpha: u32,
    pub render_target_write_mask: u8,
}
const _: () = assert!(std::mem::size_of::<D3D10_RENDER_TARGET_BLEND_DESC1>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_BLEND_DESC1 {
    pub alpha_to_coverage_enable: BOOL,
    pub independent_blend_enable: BOOL,
    pub render_target: [D3D10_RENDER_TARGET_BLEND_DESC1; 8],
}
const _: () = assert!(std::mem::size_of::<D3D10_BLEND_DESC1>() == 264);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_DEPTH_STENCILOP_DESC {
    pub stencil_fail_op: u32,
    pub stencil_depth_fail_op: u32,
    pub stencil_pass_op: u32,
    pub stencil_func: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_DEPTH_STENCIL_DESC {
    pub depth_enable: BOOL,
    pub depth_write_mask: u32,
    pub depth_func: u32,
    pub stencil_enable: BOOL,
    pub stencil_read_mask: u8,
    pub stencil_write_mask: u8,
    pub front_face: D3D10_DEPTH_STENCILOP_DESC,
    pub back_face: D3D10_DEPTH_STENCILOP_DESC,
}
const _: () = assert!(std::mem::size_of::<D3D10_DEPTH_STENCIL_DESC>() == 52);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3D10_RASTERIZER_DESC {
    pub fill_mode: u32,
    pub cull_mode: u32,
    pub front_counter_clockwise: BOOL,
    pub depth_bias: i32,
    pub depth_bias_clamp: f32,
    pub slope_scaled_depth_bias: f32,
    pub depth_clip_enable: BOOL,
    pub scissor_enable: BOOL,
    pub multisample_enable: BOOL,
    pub antialiased_line_enable: BOOL,
}
const _: () = assert!(std::mem::size_of::<D3D10_RASTERIZER_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3D10_SAMPLER_DESC {
    pub filter: u32,
    pub address_u: u32,
    pub address_v: u32,
    pub address_w: u32,
    pub mip_lod_bias: f32,
    pub max_anisotropy: u32,
    pub comparison_func: u32,
    pub border_color: [f32; 4],
    pub min_lod: f32,
    pub max_lod: f32,
}
const _: () = assert!(std::mem::size_of::<D3D10_SAMPLER_DESC>() == 52);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_QUERY_DESC {
    pub query: u32,
    pub misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_COUNTER_DESC {
    pub counter: u32,
    pub misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3D10_COUNTER_INFO {
    pub last_device_dependent_counter: u32,
    pub num_simultaneous_counters: u32,
    pub num_detectable_parallel_units: u8,
}
const _: () = assert!(std::mem::size_of::<D3D10_COUNTER_INFO>() == 12);

// ---------------------------------------------------------------------------
// Helper: DXGI bytes per pixel estimate for CPU backing buffers
// ---------------------------------------------------------------------------

fn dxgi_format_bpp(fmt: u32) -> usize {
    match fmt {
        // 128-bit formats (R32G32B32A32_*)
        1..=4 => 16,
        // 96-bit formats (R32G32B32_*)
        5..=8 => 12,
        // 64-bit formats (R16G16B16A16_*, R32G32_*, R32G8X24_*)
        9..=22 => 8,
        // 32-bit formats (R10G10B10A2_*, R11G11B10_*, R8G8B8A8_*, R16G16_*, R32_*, D24S8, B8G8R8A8, etc.)
        23..=47 | 87..=93 => 4,
        // 16-bit formats (R8G8_*, R16_*, D16_*, B5G6R5, B5G5R5A1)
        48..=59 | 85..=86 => 2,
        // 8-bit formats (R8_*, A8_*)
        60..=65 => 1,
        _ => 4,
    }
}

// ---------------------------------------------------------------------------
// Safe COM pointer slot helpers (NEVER call AddRef/Release while holding lock!)
// ---------------------------------------------------------------------------

unsafe fn release_ptrs(ptrs: Vec<*mut c_void>) {
    for p in ptrs {
        if !p.is_null() {
            com_call_release(p);
        }
    }
}

unsafe fn set_slot_range(
    lock: &Mutex<DevicePipelineState>,
    start: usize,
    count: usize,
    src: *const *mut c_void,
    select: fn(&mut DevicePipelineState) -> &mut [*mut c_void],
) {
    if count == 0 {
        return;
    }
    let mut incoming = Vec::with_capacity(count);
    for i in 0..count {
        let p = if src.is_null() {
            std::ptr::null_mut()
        } else {
            std::ptr::read_unaligned(src.add(i))
        };
        if !p.is_null() {
            com_call_add_ref(p);
        }
        incoming.push(p);
    }
    let mut to_release = Vec::new();
    {
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let slots = select(&mut st);
        for (i, p) in incoming.into_iter().enumerate() {
            if let Some(slot) = slots.get_mut(start + i) {
                let old = std::mem::replace(slot, p);
                if !old.is_null() {
                    to_release.push(old);
                }
            } else if !p.is_null() {
                to_release.push(p);
            }
        }
    }
    release_ptrs(to_release);
}

unsafe fn get_slot_range(
    lock: &Mutex<DevicePipelineState>,
    start: usize,
    count: usize,
    dst: *mut *mut c_void,
    select: fn(&DevicePipelineState) -> &[*mut c_void],
) {
    if dst.is_null() || count == 0 {
        return;
    }
    let mut out = Vec::with_capacity(count);
    {
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let slots = select(&st);
        for i in 0..count {
            out.push(slots.get(start + i).copied().unwrap_or(std::ptr::null_mut()));
        }
    }
    for (i, p) in out.into_iter().enumerate() {
        if !p.is_null() {
            com_call_add_ref(p);
        }
        std::ptr::write_unaligned(dst.add(i), p);
    }
}

unsafe fn set_single_slot(
    lock: &Mutex<DevicePipelineState>,
    p: *mut c_void,
    select: fn(&mut DevicePipelineState) -> &mut *mut c_void,
) {
    if !p.is_null() {
        com_call_add_ref(p);
    }
    let old = {
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(select(&mut st), p)
    };
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe fn get_single_slot(
    lock: &Mutex<DevicePipelineState>,
    dst: *mut *mut c_void,
    select: fn(&DevicePipelineState) -> *mut c_void,
) {
    if dst.is_null() {
        return;
    }
    let p = {
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        select(&st)
    };
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(dst, p);
}

// ---------------------------------------------------------------------------
// Device Pipeline State & Device Core
// ---------------------------------------------------------------------------

struct DevicePipelineState {
    vs: *mut c_void,
    vs_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    vs_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    vs_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],

    gs: *mut c_void,
    gs_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    gs_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    gs_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],

    ps: *mut c_void,
    ps_cbs: [*mut c_void; D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
    ps_srvs: [*mut c_void; D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
    ps_samplers: [*mut c_void; D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],

    ia_il: *mut c_void,
    ia_vbs: [*mut c_void; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_vb_strides: [u32; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_vb_offsets: [u32; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
    ia_ib: *mut c_void,
    ia_ib_format: u32,
    ia_ib_offset: u32,
    ia_topology: u32,

    om_rtvs: [*mut c_void; D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT],
    om_dsv: *mut c_void,
    om_blend_state: *mut c_void,
    om_blend_factor: [f32; 4],
    om_sample_mask: u32,
    om_dss: *mut c_void,
    om_stencil_ref: u32,

    so_targets: [*mut c_void; D3D10_SO_BUFFER_SLOT_COUNT],
    so_offsets: [u32; D3D10_SO_BUFFER_SLOT_COUNT],

    rs_state: *mut c_void,
    rs_viewports: Vec<D3D10_VIEWPORT>,
    rs_scissors: Vec<RECT>,

    predicate: *mut c_void,
    predicate_value: BOOL,

    text_filter_w: u32,
    text_filter_h: u32,
    draw_calls: u64,
}

unsafe impl Send for DevicePipelineState {}
unsafe impl Sync for DevicePipelineState {}

impl Default for DevicePipelineState {
    fn default() -> Self {
        Self {
            vs: std::ptr::null_mut(),
            vs_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            vs_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            vs_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            gs: std::ptr::null_mut(),
            gs_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            gs_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            gs_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            ps: std::ptr::null_mut(),
            ps_cbs: [std::ptr::null_mut(); D3D10_COMMONSHADER_CONSTANT_BUFFER_API_SLOT_COUNT],
            ps_srvs: [std::ptr::null_mut(); D3D10_COMMONSHADER_INPUT_RESOURCE_SLOT_COUNT],
            ps_samplers: [std::ptr::null_mut(); D3D10_COMMONSHADER_SAMPLER_SLOT_COUNT],
            ia_il: std::ptr::null_mut(),
            ia_vbs: [std::ptr::null_mut(); D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_vb_strides: [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_vb_offsets: [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT],
            ia_ib: std::ptr::null_mut(),
            ia_ib_format: 0,
            ia_ib_offset: 0,
            ia_topology: 0,
            om_rtvs: [std::ptr::null_mut(); D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT],
            om_dsv: std::ptr::null_mut(),
            om_blend_state: std::ptr::null_mut(),
            om_blend_factor: [1.0, 1.0, 1.0, 1.0],
            om_sample_mask: 0xFFFF_FFFF,
            om_dss: std::ptr::null_mut(),
            om_stencil_ref: 0,
            so_targets: [std::ptr::null_mut(); D3D10_SO_BUFFER_SLOT_COUNT],
            so_offsets: [0; D3D10_SO_BUFFER_SLOT_COUNT],
            rs_state: std::ptr::null_mut(),
            rs_viewports: Vec::new(),
            rs_scissors: Vec::new(),
            predicate: std::ptr::null_mut(),
            predicate_value: FALSE,
            text_filter_w: 1,
            text_filter_h: 1,
            draw_calls: 0,
        }
    }
}

impl DevicePipelineState {
    fn take_all_bound_ptrs(&mut self) -> Vec<*mut c_void> {
        let mut out = Vec::new();
        fn take_one(out: &mut Vec<*mut c_void>, p: &mut *mut c_void) {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                out.push(old);
            }
        }
        fn take_slice(out: &mut Vec<*mut c_void>, s: &mut [*mut c_void]) {
            for p in s.iter_mut() {
                let old = std::mem::replace(p, std::ptr::null_mut());
                if !old.is_null() {
                    out.push(old);
                }
            }
        }
        take_one(&mut out, &mut self.vs);
        take_slice(&mut out, &mut self.vs_cbs);
        take_slice(&mut out, &mut self.vs_srvs);
        take_slice(&mut out, &mut self.vs_samplers);
        take_one(&mut out, &mut self.gs);
        take_slice(&mut out, &mut self.gs_cbs);
        take_slice(&mut out, &mut self.gs_srvs);
        take_slice(&mut out, &mut self.gs_samplers);
        take_one(&mut out, &mut self.ps);
        take_slice(&mut out, &mut self.ps_cbs);
        take_slice(&mut out, &mut self.ps_srvs);
        take_slice(&mut out, &mut self.ps_samplers);
        take_one(&mut out, &mut self.ia_il);
        take_slice(&mut out, &mut self.ia_vbs);
        take_one(&mut out, &mut self.ia_ib);
        take_slice(&mut out, &mut self.om_rtvs);
        take_one(&mut out, &mut self.om_dsv);
        take_one(&mut out, &mut self.om_blend_state);
        take_one(&mut out, &mut self.om_dss);
        take_slice(&mut out, &mut self.so_targets);
        take_one(&mut out, &mut self.rs_state);
        take_one(&mut out, &mut self.predicate);

        self.ia_vb_strides = [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT];
        self.ia_vb_offsets = [0; D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT];
        self.ia_ib_format = 0;
        self.ia_ib_offset = 0;
        self.ia_topology = 0;
        self.om_blend_factor = [1.0; 4];
        self.om_sample_mask = 0xFFFF_FFFF;
        self.om_stencil_ref = 0;
        self.so_offsets = [0; D3D10_SO_BUFFER_SLOT_COUNT];
        self.rs_viewports.clear();
        self.rs_scissors.clear();
        self.predicate_value = FALSE;
        out
    }
}

pub(crate) struct D3d10DeviceInner {
    pub(crate) feature_level: u32,
    pub(crate) creation_flags: u32,
    exception_mode: AtomicU32,
    removed_reason: AtomicI32,
    max_frame_latency: AtomicU32,
    gpu_thread_priority: AtomicI32,
    multithread_protected: AtomicBool,
    multithread_lock: (Mutex<Option<(std::thread::ThreadId, u32)>>, Condvar),
    adapter: Mutex<*mut c_void>,
    private: Mutex<PrivateData>,
    state: Mutex<DevicePipelineState>,
}

unsafe impl Send for D3d10DeviceInner {}
unsafe impl Sync for D3d10DeviceInner {}

impl Drop for D3d10DeviceInner {
    fn drop(&mut self) {
        let ptrs = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.take_all_bound_ptrs()
        };
        let adapter = {
            let mut ad = self.adapter.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *ad, std::ptr::null_mut())
        };
        unsafe {
            release_ptrs(ptrs);
            if !adapter.is_null() {
                com_call_release(adapter);
            }
        }
    }
}

type PDevice = *mut ComObj<D3d10DeviceInner>;

/// Query the feature level of a host `ID3D10Device` / `ID3D10Device1` pointer.
pub(crate) unsafe fn device_feature_level(dev: *mut c_void) -> Option<u32> {
    ComObj::<D3d10DeviceInner>::from_iface(dev, d3d10_device_vtbl())
        .map(|o| o.inner.feature_level)
}

// ---------------------------------------------------------------------------
// Tear-off: IDXGIDevice / IDXGIDevice1 (14 slots)
// ---------------------------------------------------------------------------

struct DxgiDeviceTearOff {
    device: PDevice,
}
unsafe impl Send for DxgiDeviceTearOff {}
unsafe impl Sync for DxgiDeviceTearOff {}

impl Drop for DxgiDeviceTearOff {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PDxgiDev = *mut ComObj<DxgiDeviceTearOff>;

unsafe extern "win64" fn dxgi_dev_qi(
    this: PDxgiDev,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    dev_qi(ComObj::inner(this).device, riid, ppv)
}

unsafe extern "win64" fn dxgi_dev_set_private_data(
    this: PDxgiDev,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    dev_set_private_data(ComObj::inner(this).device, g, size, data)
}

unsafe extern "win64" fn dxgi_dev_set_private_data_interface(
    this: PDxgiDev,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    dev_set_private_data_interface(ComObj::inner(this).device, g, p)
}

unsafe extern "win64" fn dxgi_dev_get_private_data(
    this: PDxgiDev,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    dev_get_private_data(ComObj::inner(this).device, g, size, data)
}

unsafe extern "win64" fn dxgi_dev_get_parent(
    this: PDxgiDev,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    let dev = ComObj::inner(this).device;
    let adapter = { *ComObj::inner(dev).adapter.lock().unwrap_or_else(|e| e.into_inner()) };
    if adapter.is_null() {
        return E_NOINTERFACE;
    }
    com_call_qi(adapter, riid, ppv)
}

unsafe extern "win64" fn dxgi_dev_get_adapter(
    this: PDxgiDev,
    out_adapter: *mut *mut c_void,
) -> HRESULT {
    dxgi_dev_get_parent(this, &IID_IDXGIAdapter, out_adapter)
}

unsafe extern "win64" fn dxgi_dev_create_surface(
    _this: PDxgiDev,
    _desc: *const c_void,
    _num: u32,
    _usage: u32,
    _shared: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn dxgi_dev_query_resource_residency(
    _this: PDxgiDev,
    _resources: *const *mut c_void,
    status: *mut u32,
    num: u32,
) -> HRESULT {
    if status.is_null() && num > 0 {
        return E_INVALIDARG;
    }
    for i in 0..num as usize {
        // DXGI_RESIDENCY_FULLY_RESIDENT = 1
        std::ptr::write_unaligned(status.add(i), 1);
    }
    S_OK
}

unsafe extern "win64" fn dxgi_dev_set_gpu_priority(this: PDxgiDev, prio: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !(-7..=7).contains(&prio) {
        return E_INVALIDARG;
    }
    ComObj::inner(ComObj::inner(this).device)
        .gpu_thread_priority
        .store(prio, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn dxgi_dev_get_gpu_priority(this: PDxgiDev, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let p = ComObj::inner(ComObj::inner(this).device)
        .gpu_thread_priority
        .load(Ordering::Acquire);
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn dxgi_dev_set_max_frame_latency(this: PDxgiDev, max_lat: u32) -> HRESULT {
    if this.is_null() || max_lat > 16 {
        return DXGI_ERROR_INVALID_CALL;
    }
    let val = if max_lat == 0 { 3 } else { max_lat };
    ComObj::inner(ComObj::inner(this).device)
        .max_frame_latency
        .store(val, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn dxgi_dev_get_max_frame_latency(
    this: PDxgiDev,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let val = ComObj::inner(ComObj::inner(this).device)
        .max_frame_latency
        .load(Ordering::Acquire);
    std::ptr::write_unaligned(out, val);
    S_OK
}

fn dxgi_device_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dxgi_dev_qi as *const () as usize,
            com_add_ref::<DxgiDeviceTearOff> as *const () as usize,
            com_release::<DxgiDeviceTearOff> as *const () as usize,
            dxgi_dev_set_private_data as *const () as usize,
            dxgi_dev_set_private_data_interface as *const () as usize,
            dxgi_dev_get_private_data as *const () as usize,
            dxgi_dev_get_parent as *const () as usize,
            dxgi_dev_get_adapter as *const () as usize,
            dxgi_dev_create_surface as *const () as usize,
            dxgi_dev_query_resource_residency as *const () as usize,
            dxgi_dev_set_gpu_priority as *const () as usize,
            dxgi_dev_get_gpu_priority as *const () as usize,
            dxgi_dev_set_max_frame_latency as *const () as usize,
            dxgi_dev_get_max_frame_latency as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Tear-off: ID3D10Multithread (7 slots)
// ---------------------------------------------------------------------------

struct MultithreadTearOff {
    device: PDevice,
}
unsafe impl Send for MultithreadTearOff {}
unsafe impl Sync for MultithreadTearOff {}

impl Drop for MultithreadTearOff {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PMultithread = *mut ComObj<MultithreadTearOff>;

unsafe extern "win64" fn mt_qi(
    this: PMultithread,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    dev_qi(ComObj::inner(this).device, riid, ppv)
}

unsafe extern "win64" fn mt_enter(this: PMultithread) {
    if this.is_null() {
        return;
    }
    let dev = ComObj::inner(ComObj::inner(this).device);
    if !dev.multithread_protected.load(Ordering::Acquire) {
        return;
    }
    let tid = std::thread::current().id();
    let (lock, cv) = &dev.multithread_lock;
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match *g {
            None => {
                *g = Some((tid, 1));
                break;
            }
            Some((owner, depth)) if owner == tid => {
                *g = Some((owner, depth.saturating_add(1)));
                break;
            }
            Some(_) => {
                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

unsafe extern "win64" fn mt_leave(this: PMultithread) {
    if this.is_null() {
        return;
    }
    let dev = ComObj::inner(ComObj::inner(this).device);
    let tid = std::thread::current().id();
    let (lock, cv) = &dev.multithread_lock;
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((owner, depth)) = *g {
        if owner == tid {
            if depth <= 1 {
                *g = None;
                cv.notify_one();
            } else {
                *g = Some((owner, depth - 1));
            }
        }
    }
}

unsafe extern "win64" fn mt_set_protected(this: PMultithread, enable: BOOL) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    let prev = ComObj::inner(ComObj::inner(this).device)
        .multithread_protected
        .swap(enable != 0, Ordering::AcqRel);
    if prev { TRUE } else { FALSE }
}

unsafe extern "win64" fn mt_get_protected(this: PMultithread) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if ComObj::inner(ComObj::inner(this).device)
        .multithread_protected
        .load(Ordering::Acquire)
    {
        TRUE
    } else {
        FALSE
    }
}

fn multithread_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mt_qi as *const () as usize,
            com_add_ref::<MultithreadTearOff> as *const () as usize,
            com_release::<MultithreadTearOff> as *const () as usize,
            mt_enter as *const () as usize,
            mt_leave as *const () as usize,
            mt_set_protected as *const () as usize,
            mt_get_protected as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// D3D10 Resources (Buffer, Texture1D, Texture2D, Texture3D)
// ---------------------------------------------------------------------------

enum ResourceKind {
    Buffer(D3D10_BUFFER_DESC),
    Tex1D(D3D10_TEXTURE1D_DESC),
    Tex2D(D3D10_TEXTURE2D_DESC),
    Tex3D(D3D10_TEXTURE3D_DESC),
}

struct ResourceData {
    bytes: Vec<u8>,
    row_pitch: u32,
    depth_pitch: u32,
    mapped: bool,
}

struct D3d10Resource {
    device: PDevice,
    kind: ResourceKind,
    eviction_priority: AtomicU32,
    private: Mutex<PrivateData>,
    data: Mutex<ResourceData>,
}

unsafe impl Send for D3d10Resource {}
unsafe impl Sync for D3d10Resource {}

impl Drop for D3d10Resource {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PRes = *mut ComObj<D3d10Resource>;

impl D3d10Resource {
    fn dimension(&self) -> u32 {
        match self.kind {
            ResourceKind::Buffer(_) => D3D10_RESOURCE_DIMENSION_BUFFER,
            ResourceKind::Tex1D(_) => D3D10_RESOURCE_DIMENSION_TEXTURE1D,
            ResourceKind::Tex2D(_) => D3D10_RESOURCE_DIMENSION_TEXTURE2D,
            ResourceKind::Tex3D(_) => D3D10_RESOURCE_DIMENSION_TEXTURE3D,
        }
    }
}

unsafe extern "win64" fn res_qi(
    this: PRes,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let specific = match ComObj::inner(this).kind {
        ResourceKind::Buffer(_) => IID_ID3D10Buffer,
        ResourceKind::Tex1D(_) => IID_ID3D10Texture1D,
        ResourceKind::Tex2D(_) => IID_ID3D10Texture2D,
        ResourceKind::Tex3D(_) => IID_ID3D10Texture3D,
    };
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_ID3D10DeviceChild, IID_ID3D10Resource, specific],
    )
}

unsafe extern "win64" fn res_get_device(this: PRes, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        ComObj::add_ref(dev);
    }
    std::ptr::write_unaligned(out, dev as *mut c_void);
}

unsafe extern "win64" fn res_get_private_data(
    this: PRes,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn res_set_private_data(
    this: PRes,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn res_set_private_data_interface(
    this: PRes,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn res_get_type(this: PRes, out: *mut u32) {
    if this.is_null() || out.is_null() {
        return;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).dimension());
}

unsafe extern "win64" fn res_set_eviction_priority(this: PRes, prio: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .eviction_priority
            .store(prio, Ordering::Release);
    }
}

unsafe extern "win64" fn res_get_eviction_priority(this: PRes) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .eviction_priority
        .load(Ordering::Acquire)
}

// ID3D10Buffer slots 10..12
unsafe extern "win64" fn buf_map(
    this: PRes,
    _map_type: u32,
    _map_flags: u32,
    out_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_data);
    if this.is_null() || out_data.is_null() {
        return E_INVALIDARG;
    }
    let mut d = ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    d.mapped = true;
    std::ptr::write_unaligned(out_data, d.bytes.as_mut_ptr() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn buf_unmap(this: PRes) {
    if !this.is_null() {
        ComObj::inner(this)
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mapped = false;
    }
}

unsafe extern "win64" fn buf_get_desc(this: PRes, out: *mut D3D10_BUFFER_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ResourceKind::Buffer(desc) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, desc);
    }
}

fn buffer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            res_qi as *const () as usize,
            com_add_ref::<D3d10Resource> as *const () as usize,
            com_release::<D3d10Resource> as *const () as usize,
            res_get_device as *const () as usize,
            res_get_private_data as *const () as usize,
            res_set_private_data as *const () as usize,
            res_set_private_data_interface as *const () as usize,
            res_get_type as *const () as usize,
            res_set_eviction_priority as *const () as usize,
            res_get_eviction_priority as *const () as usize,
            buf_map as *const () as usize,
            buf_unmap as *const () as usize,
            buf_get_desc as *const () as usize,
        ]
    })
}

// ID3D10Texture1D slots 10..12
unsafe extern "win64" fn tex1d_map(
    this: PRes,
    _subresource: u32,
    _map_type: u32,
    _map_flags: u32,
    out_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_data);
    if this.is_null() || out_data.is_null() {
        return E_INVALIDARG;
    }
    let mut d = ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    d.mapped = true;
    std::ptr::write_unaligned(out_data, d.bytes.as_mut_ptr() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tex_unmap(this: PRes, _subresource: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .data
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mapped = false;
    }
}

unsafe extern "win64" fn tex1d_get_desc(this: PRes, out: *mut D3D10_TEXTURE1D_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ResourceKind::Tex1D(desc) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, desc);
    }
}

fn tex1d_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            res_qi as *const () as usize,
            com_add_ref::<D3d10Resource> as *const () as usize,
            com_release::<D3d10Resource> as *const () as usize,
            res_get_device as *const () as usize,
            res_get_private_data as *const () as usize,
            res_set_private_data as *const () as usize,
            res_set_private_data_interface as *const () as usize,
            res_get_type as *const () as usize,
            res_set_eviction_priority as *const () as usize,
            res_get_eviction_priority as *const () as usize,
            tex1d_map as *const () as usize,
            tex_unmap as *const () as usize,
            tex1d_get_desc as *const () as usize,
        ]
    })
}

// ID3D10Texture2D slots 10..12
unsafe extern "win64" fn tex2d_map(
    this: PRes,
    _subresource: u32,
    _map_type: u32,
    _map_flags: u32,
    out_mapped: *mut D3D10_MAPPED_TEXTURE2D,
) -> HRESULT {
    if this.is_null() || out_mapped.is_null() {
        return E_INVALIDARG;
    }
    let mut d = ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    d.mapped = true;
    std::ptr::write_unaligned(
        out_mapped,
        D3D10_MAPPED_TEXTURE2D {
            data: d.bytes.as_mut_ptr() as *mut c_void,
            row_pitch: d.row_pitch,
        },
    );
    S_OK
}

unsafe extern "win64" fn tex2d_get_desc(this: PRes, out: *mut D3D10_TEXTURE2D_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ResourceKind::Tex2D(desc) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, desc);
    }
}

fn tex2d_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            res_qi as *const () as usize,
            com_add_ref::<D3d10Resource> as *const () as usize,
            com_release::<D3d10Resource> as *const () as usize,
            res_get_device as *const () as usize,
            res_get_private_data as *const () as usize,
            res_set_private_data as *const () as usize,
            res_set_private_data_interface as *const () as usize,
            res_get_type as *const () as usize,
            res_set_eviction_priority as *const () as usize,
            res_get_eviction_priority as *const () as usize,
            tex2d_map as *const () as usize,
            tex_unmap as *const () as usize,
            tex2d_get_desc as *const () as usize,
        ]
    })
}

// ID3D10Texture3D slots 10..12
unsafe extern "win64" fn tex3d_map(
    this: PRes,
    _subresource: u32,
    _map_type: u32,
    _map_flags: u32,
    out_mapped: *mut D3D10_MAPPED_TEXTURE3D,
) -> HRESULT {
    if this.is_null() || out_mapped.is_null() {
        return E_INVALIDARG;
    }
    let mut d = ComObj::inner(this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    d.mapped = true;
    std::ptr::write_unaligned(
        out_mapped,
        D3D10_MAPPED_TEXTURE3D {
            data: d.bytes.as_mut_ptr() as *mut c_void,
            row_pitch: d.row_pitch,
            depth_pitch: d.depth_pitch,
        },
    );
    S_OK
}

unsafe extern "win64" fn tex3d_get_desc(this: PRes, out: *mut D3D10_TEXTURE3D_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ResourceKind::Tex3D(desc) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, desc);
    }
}

fn tex3d_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            res_qi as *const () as usize,
            com_add_ref::<D3d10Resource> as *const () as usize,
            com_release::<D3d10Resource> as *const () as usize,
            res_get_device as *const () as usize,
            res_get_private_data as *const () as usize,
            res_set_private_data as *const () as usize,
            res_set_private_data_interface as *const () as usize,
            res_get_type as *const () as usize,
            res_set_eviction_priority as *const () as usize,
            res_get_eviction_priority as *const () as usize,
            tex3d_map as *const () as usize,
            tex_unmap as *const () as usize,
            tex3d_get_desc as *const () as usize,
        ]
    })
}

unsafe fn resource_from_ptr<'a>(p: *mut c_void) -> Option<&'a ComObj<D3d10Resource>> {
    ComObj::<D3d10Resource>::from_iface(p, buffer_vtbl())
        .or_else(|| ComObj::<D3d10Resource>::from_iface(p, tex1d_vtbl()))
        .or_else(|| ComObj::<D3d10Resource>::from_iface(p, tex2d_vtbl()))
        .or_else(|| ComObj::<D3d10Resource>::from_iface(p, tex3d_vtbl()))
}

// ---------------------------------------------------------------------------
// Views (SRV / SRV1, RTV, DSV)
// ---------------------------------------------------------------------------

enum ViewKind {
    Srv(D3D10_SHADER_RESOURCE_VIEW_DESC),
    Rtv(D3D10_RENDER_TARGET_VIEW_DESC),
    Dsv(D3D10_DEPTH_STENCIL_VIEW_DESC),
}

struct D3d10View {
    device: PDevice,
    resource: *mut c_void,
    kind: ViewKind,
    private: Mutex<PrivateData>,
}
unsafe impl Send for D3d10View {}
unsafe impl Sync for D3d10View {}

impl Drop for D3d10View {
    fn drop(&mut self) {
        unsafe {
            if !self.resource.is_null() {
                com_call_release(self.resource);
            }
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PView = *mut ComObj<D3d10View>;

unsafe extern "win64" fn view_qi(
    this: PView,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        ViewKind::Srv(_) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10View,
                IID_ID3D10ShaderResourceView,
                IID_ID3D10ShaderResourceView1,
            ],
        ),
        ViewKind::Rtv(_) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10View,
                IID_ID3D10RenderTargetView,
            ],
        ),
        ViewKind::Dsv(_) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10View,
                IID_ID3D10DepthStencilView,
            ],
        ),
    }
}

unsafe extern "win64" fn view_get_device(this: PView, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        ComObj::add_ref(dev);
    }
    std::ptr::write_unaligned(out, dev as *mut c_void);
}

unsafe extern "win64" fn view_get_private_data(
    this: PView,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn view_set_private_data(
    this: PView,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn view_set_private_data_interface(
    this: PView,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn view_get_resource(this: PView, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    let res = ComObj::inner(this).resource;
    if !res.is_null() {
        com_call_add_ref(res);
    }
    std::ptr::write_unaligned(out, res);
}

unsafe extern "win64" fn srv_get_desc(this: PView, out: *mut D3D10_SHADER_RESOURCE_VIEW_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ViewKind::Srv(d) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, d);
    }
}

unsafe extern "win64" fn rtv_get_desc(this: PView, out: *mut D3D10_RENDER_TARGET_VIEW_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ViewKind::Rtv(d) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, d);
    }
}

unsafe extern "win64" fn dsv_get_desc(this: PView, out: *mut D3D10_DEPTH_STENCIL_VIEW_DESC) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ViewKind::Dsv(d) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, d);
    }
}

fn srv_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<D3d10View> as *const () as usize,
            com_release::<D3d10View> as *const () as usize,
            view_get_device as *const () as usize,
            view_get_private_data as *const () as usize,
            view_set_private_data as *const () as usize,
            view_set_private_data_interface as *const () as usize,
            view_get_resource as *const () as usize,
            srv_get_desc as *const () as usize,
            srv_get_desc as *const () as usize, // GetDesc1 has identical 24-byte layout
        ]
    })
}

fn rtv_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<D3d10View> as *const () as usize,
            com_release::<D3d10View> as *const () as usize,
            view_get_device as *const () as usize,
            view_get_private_data as *const () as usize,
            view_set_private_data as *const () as usize,
            view_set_private_data_interface as *const () as usize,
            view_get_resource as *const () as usize,
            rtv_get_desc as *const () as usize,
        ]
    })
}

fn dsv_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            view_qi as *const () as usize,
            com_add_ref::<D3d10View> as *const () as usize,
            com_release::<D3d10View> as *const () as usize,
            view_get_device as *const () as usize,
            view_get_private_data as *const () as usize,
            view_set_private_data as *const () as usize,
            view_set_private_data_interface as *const () as usize,
            view_get_resource as *const () as usize,
            dsv_get_desc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// State Objects, Shaders, InputLayout
// ---------------------------------------------------------------------------

enum ChildKind {
    InputLayout,
    VertexShader(#[allow(dead_code)] Vec<u8>),
    GeometryShader(#[allow(dead_code)] Vec<u8>),
    PixelShader(#[allow(dead_code)] Vec<u8>),
    BlendState(D3D10_BLEND_DESC, D3D10_BLEND_DESC1),
    DepthStencilState(D3D10_DEPTH_STENCIL_DESC),
    RasterizerState(D3D10_RASTERIZER_DESC),
    SamplerState(D3D10_SAMPLER_DESC),
}

struct D3d10Child {
    device: PDevice,
    kind: ChildKind,
    private: Mutex<PrivateData>,
}
unsafe impl Send for D3d10Child {}
unsafe impl Sync for D3d10Child {}

impl Drop for D3d10Child {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PChild = *mut ComObj<D3d10Child>;

unsafe extern "win64" fn child_qi(
    this: PChild,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        ChildKind::InputLayout => {
            qi_helper(this, riid, ppv, &[IID_ID3D10DeviceChild, IID_ID3D10InputLayout])
        }
        ChildKind::VertexShader(_) => {
            qi_helper(this, riid, ppv, &[IID_ID3D10DeviceChild, IID_ID3D10VertexShader])
        }
        ChildKind::GeometryShader(_) => qi_helper(
            this,
            riid,
            ppv,
            &[IID_ID3D10DeviceChild, IID_ID3D10GeometryShader],
        ),
        ChildKind::PixelShader(_) => {
            qi_helper(this, riid, ppv, &[IID_ID3D10DeviceChild, IID_ID3D10PixelShader])
        }
        ChildKind::BlendState(_, _) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10BlendState,
                IID_ID3D10BlendState1,
            ],
        ),
        ChildKind::DepthStencilState(_) => qi_helper(
            this,
            riid,
            ppv,
            &[IID_ID3D10DeviceChild, IID_ID3D10DepthStencilState],
        ),
        ChildKind::RasterizerState(_) => qi_helper(
            this,
            riid,
            ppv,
            &[IID_ID3D10DeviceChild, IID_ID3D10RasterizerState],
        ),
        ChildKind::SamplerState(_) => qi_helper(
            this,
            riid,
            ppv,
            &[IID_ID3D10DeviceChild, IID_ID3D10SamplerState],
        ),
    }
}

unsafe extern "win64" fn child_get_device(this: PChild, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        ComObj::add_ref(dev);
    }
    std::ptr::write_unaligned(out, dev as *mut c_void);
}

unsafe extern "win64" fn child_get_private_data(
    this: PChild,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn child_set_private_data(
    this: PChild,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn child_set_private_data_interface(
    this: PChild,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn child_get_desc(this: PChild, out: *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    match ComObj::inner(this).kind {
        ChildKind::BlendState(d, _) => {
            std::ptr::write_unaligned(out as *mut D3D10_BLEND_DESC, d);
        }
        ChildKind::DepthStencilState(d) => {
            std::ptr::write_unaligned(out as *mut D3D10_DEPTH_STENCIL_DESC, d);
        }
        ChildKind::RasterizerState(d) => {
            std::ptr::write_unaligned(out as *mut D3D10_RASTERIZER_DESC, d);
        }
        ChildKind::SamplerState(d) => {
            std::ptr::write_unaligned(out as *mut D3D10_SAMPLER_DESC, d);
        }
        _ => {}
    }
}

unsafe extern "win64" fn blend_get_desc1(this: PChild, out: *mut D3D10_BLEND_DESC1) {
    if this.is_null() || out.is_null() {
        return;
    }
    if let ChildKind::BlendState(_, d1) = ComObj::inner(this).kind {
        std::ptr::write_unaligned(out, d1);
    }
}

fn plain_child_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            child_qi as *const () as usize,
            com_add_ref::<D3d10Child> as *const () as usize,
            com_release::<D3d10Child> as *const () as usize,
            child_get_device as *const () as usize,
            child_get_private_data as *const () as usize,
            child_set_private_data as *const () as usize,
            child_set_private_data_interface as *const () as usize,
        ]
    })
}

fn state_child_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            child_qi as *const () as usize,
            com_add_ref::<D3d10Child> as *const () as usize,
            com_release::<D3d10Child> as *const () as usize,
            child_get_device as *const () as usize,
            child_get_private_data as *const () as usize,
            child_set_private_data as *const () as usize,
            child_set_private_data_interface as *const () as usize,
            child_get_desc as *const () as usize,
        ]
    })
}

fn blend_state_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            child_qi as *const () as usize,
            com_add_ref::<D3d10Child> as *const () as usize,
            com_release::<D3d10Child> as *const () as usize,
            child_get_device as *const () as usize,
            child_get_private_data as *const () as usize,
            child_set_private_data as *const () as usize,
            child_set_private_data_interface as *const () as usize,
            child_get_desc as *const () as usize,
            blend_get_desc1 as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Queries / Predicates / Counters (ID3D10Asynchronous + GetDesc, 12 slots)
// ---------------------------------------------------------------------------

enum AsyncKind {
    Query(D3D10_QUERY_DESC, bool /* is_predicate */),
    Counter(D3D10_COUNTER_DESC),
}

struct D3d10Async {
    device: PDevice,
    kind: AsyncKind,
    ended: AtomicBool,
    private: Mutex<PrivateData>,
}
unsafe impl Send for D3d10Async {}
unsafe impl Sync for D3d10Async {}

impl Drop for D3d10Async {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PAsync = *mut ComObj<D3d10Async>;

unsafe extern "win64" fn async_qi(
    this: PAsync,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        AsyncKind::Query(_, false) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10Asynchronous,
                IID_ID3D10Query,
            ],
        ),
        AsyncKind::Query(_, true) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10Asynchronous,
                IID_ID3D10Query,
                IID_ID3D10Predicate,
            ],
        ),
        AsyncKind::Counter(_) => qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_ID3D10DeviceChild,
                IID_ID3D10Asynchronous,
                IID_ID3D10Counter,
            ],
        ),
    }
}

unsafe extern "win64" fn async_get_device(this: PAsync, out: *mut *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    let dev = ComObj::inner(this).device;
    if !dev.is_null() {
        ComObj::add_ref(dev);
    }
    std::ptr::write_unaligned(out, dev as *mut c_void);
}

unsafe extern "win64" fn async_get_private_data(
    this: PAsync,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn async_set_private_data(
    this: PAsync,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn async_set_private_data_interface(
    this: PAsync,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn async_begin(this: PAsync) {
    if !this.is_null() {
        ComObj::inner(this).ended.store(false, Ordering::Release);
    }
}

unsafe extern "win64" fn async_end(this: PAsync) {
    if !this.is_null() {
        ComObj::inner(this).ended.store(true, Ordering::Release);
    }
}

fn query_data_size(q: u32) -> u32 {
    match q {
        0 => 4,  // D3D10_QUERY_EVENT (BOOL)
        1 => 8,  // D3D10_QUERY_OCCLUSION (UINT64)
        2 => 8,  // D3D10_QUERY_TIMESTAMP (UINT64)
        3 => 16, // D3D10_QUERY_TIMESTAMP_DISJOINT
        4 => 64, // D3D10_QUERY_PIPELINE_STATISTICS
        5 => 4,  // D3D10_QUERY_OCCLUSION_PREDICATE (BOOL)
        6 => 16, // D3D10_QUERY_SO_STATISTICS
        7 => 4,  // D3D10_QUERY_SO_OVERFLOW_PREDICATE (BOOL)
        _ => 8,
    }
}

unsafe extern "win64" fn async_get_data_size(this: PAsync) -> u32 {
    if this.is_null() {
        return 0;
    }
    match ComObj::inner(this).kind {
        AsyncKind::Query(d, _) => query_data_size(d.query),
        AsyncKind::Counter(_) => 4,
    }
}

unsafe extern "win64" fn async_get_data(
    this: PAsync,
    data: *mut c_void,
    data_size: u32,
    _flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let expected = async_get_data_size(this);
    if !data.is_null() && data_size < expected {
        return E_INVALIDARG;
    }
    if !data.is_null() {
        std::ptr::write_bytes(data as *mut u8, 0, data_size as usize);
        match ComObj::inner(this).kind {
            AsyncKind::Query(d, _) => match d.query {
                0 => std::ptr::write_unaligned(data as *mut BOOL, TRUE),
                3 => {
                    std::ptr::write_unaligned(data as *mut u64, 1_000_000_000u64);
                    std::ptr::write_unaligned((data as *mut u8).add(8) as *mut BOOL, FALSE);
                }
                _ => {}
            },
            AsyncKind::Counter(_) => {}
        }
    }
    S_OK
}

unsafe extern "win64" fn async_get_desc(this: PAsync, out: *mut c_void) {
    if this.is_null() || out.is_null() {
        return;
    }
    match ComObj::inner(this).kind {
        AsyncKind::Query(d, _) => std::ptr::write_unaligned(out as *mut D3D10_QUERY_DESC, d),
        AsyncKind::Counter(d) => std::ptr::write_unaligned(out as *mut D3D10_COUNTER_DESC, d),
    }
}

fn async_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            async_qi as *const () as usize,
            com_add_ref::<D3d10Async> as *const () as usize,
            com_release::<D3d10Async> as *const () as usize,
            async_get_device as *const () as usize,
            async_get_private_data as *const () as usize,
            async_set_private_data as *const () as usize,
            async_set_private_data_interface as *const () as usize,
            async_begin as *const () as usize,
            async_end as *const () as usize,
            async_get_data as *const () as usize,
            async_get_data_size as *const () as usize,
            async_get_desc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDXGISwapChain for D3D10CreateDeviceAndSwapChain[1] (18 slots)
// ---------------------------------------------------------------------------

struct D3d10SwapChain {
    device: PDevice,
    factory: *mut c_void,
    desc: Mutex<SwapChainDesc>,
    backbuffer: Mutex<PRes>,
    fullscreen: AtomicBool,
    present_count: AtomicU32,
    private: Mutex<PrivateData>,
}
unsafe impl Send for D3d10SwapChain {}
unsafe impl Sync for D3d10SwapChain {}

impl Drop for D3d10SwapChain {
    fn drop(&mut self) {
        let bb = {
            let mut g = self.backbuffer.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, std::ptr::null_mut())
        };
        unsafe {
            if !bb.is_null() {
                ComObj::release(bb);
            }
            if !self.factory.is_null() {
                com_call_release(self.factory);
            }
            if !self.device.is_null() {
                ComObj::release(self.device);
            }
        }
    }
}

type PSwapChain = *mut ComObj<D3d10SwapChain>;

unsafe fn make_backbuffer(device: PDevice, d: &SwapChainDesc) -> PRes {
    let w = d.width.max(1);
    let h = d.height.max(1);
    let fmt = if d.format == 0 { 28 } else { d.format }; // R8G8B8A8_UNORM
    let bpp = dxgi_format_bpp(fmt);
    let row_pitch = (w as usize).saturating_mul(bpp);
    let total = row_pitch.saturating_mul(h as usize).min(64 * 1024 * 1024);
    ComObj::add_ref(device);
    ComObj::new(
        tex2d_vtbl(),
        D3d10Resource {
            device,
            kind: ResourceKind::Tex2D(D3D10_TEXTURE2D_DESC {
                width: w,
                height: h,
                mip_levels: 1,
                array_size: 1,
                format: fmt,
                sample_desc: DXGI_SAMPLE_DESC {
                    count: d.sample_count.max(1),
                    quality: d.sample_quality,
                },
                usage: 0,
                bind_flags: 0x20, // D3D10_BIND_RENDER_TARGET
                cpu_access_flags: 0,
                misc_flags: 0,
            }),
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
            data: Mutex::new(ResourceData {
                bytes: vec![0u8; total],
                row_pitch: row_pitch as u32,
                depth_pitch: total as u32,
                mapped: false,
            }),
        },
    )
}

unsafe extern "win64" fn sc_qi(
    this: PSwapChain,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDXGIObject, IID_IDXGIDeviceSubObject, IID_IDXGISwapChain],
    )
}

unsafe extern "win64" fn sc_set_private_data(
    this: PSwapChain,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn sc_set_private_data_interface(
    this: PSwapChain,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn sc_get_private_data(
    this: PSwapChain,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn sc_get_parent(
    this: PSwapChain,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    let fac = ComObj::inner(this).factory;
    if fac.is_null() {
        return E_NOINTERFACE;
    }
    com_call_qi(fac, riid, ppv)
}

unsafe extern "win64" fn sc_get_device(
    this: PSwapChain,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    dev_qi(ComObj::inner(this).device, riid, ppv)
}

unsafe extern "win64" fn sc_present(this: PSwapChain, _sync_interval: u32, _flags: u32) -> HRESULT {
    if this.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    ComObj::inner(this)
        .present_count
        .fetch_add(1, Ordering::AcqRel);
    S_OK
}

unsafe extern "win64" fn sc_get_buffer(
    this: PSwapChain,
    buffer: u32,
    riid: *const Guid,
    out_surface: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surface);
    if this.is_null() || out_surface.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if buffer != 0 {
        return DXGI_ERROR_INVALID_CALL;
    }
    let bb = {
        let g = ComObj::inner(this)
            .backbuffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *g
    };
    if bb.is_null() {
        return E_FAIL;
    }
    res_qi(bb, riid, out_surface)
}

unsafe extern "win64" fn sc_set_fullscreen_state(
    this: PSwapChain,
    fullscreen: BOOL,
    _target: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    ComObj::inner(this)
        .fullscreen
        .store(fullscreen != 0, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn sc_get_fullscreen_state(
    this: PSwapChain,
    out_fullscreen: *mut BOOL,
    out_target: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_target);
    if this.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if !out_fullscreen.is_null() {
        let fs = ComObj::inner(this).fullscreen.load(Ordering::Acquire);
        std::ptr::write_unaligned(out_fullscreen, if fs { TRUE } else { FALSE });
    }
    S_OK
}

unsafe extern "win64" fn sc_get_desc(this: PSwapChain, out_desc: *mut SwapChainDesc) -> HRESULT {
    if this.is_null() || out_desc.is_null() {
        return E_INVALIDARG;
    }
    let d = *ComObj::inner(this)
        .desc
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out_desc, d);
    S_OK
}

unsafe extern "win64" fn sc_resize_buffers(
    this: PSwapChain,
    buffer_count: u32,
    width: u32,
    height: u32,
    new_format: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let new_desc = {
        let mut d = ComObj::inner(this)
            .desc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if buffer_count != 0 {
            d.buffer_count = buffer_count;
        }
        if width != 0 {
            d.width = width;
        }
        if height != 0 {
            d.height = height;
        }
        if new_format != 0 {
            d.format = new_format;
        }
        d.flags = flags;
        *d
    };
    let new_bb = make_backbuffer(ComObj::inner(this).device, &new_desc);
    let old_bb = {
        let mut g = ComObj::inner(this)
            .backbuffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, new_bb)
    };
    if !old_bb.is_null() {
        ComObj::release(old_bb);
    }
    S_OK
}

unsafe extern "win64" fn sc_resize_target(
    this: PSwapChain,
    new_mode: *const u32,
) -> HRESULT {
    if this.is_null() || new_mode.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let w = std::ptr::read_unaligned(new_mode);
    let h = std::ptr::read_unaligned(new_mode.add(1));
    let mut d = ComObj::inner(this)
        .desc
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if w != 0 {
        d.width = w;
    }
    if h != 0 {
        d.height = h;
    }
    S_OK
}

unsafe extern "win64" fn sc_get_containing_output(
    _this: PSwapChain,
    out_output: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_output);
    if out_output.is_null() {
        return E_INVALIDARG;
    }
    let mut fac: *mut c_void = std::ptr::null_mut();
    let hr = CreateDXGIFactory(&IID_IDXGIFactory, &mut fac);
    if hr != S_OK || fac.is_null() {
        return hr;
    }
    let hr = crate::dxgi::adapter::primary_output(fac as *mut _, out_output);
    com_call_release(fac);
    hr
}

unsafe extern "win64" fn sc_get_frame_statistics(
    this: PSwapChain,
    out_stats: *mut c_void,
) -> HRESULT {
    if this.is_null() || out_stats.is_null() {
        return E_INVALIDARG;
    }
    // DXGI_FRAME_STATISTICS is 32 bytes
    std::ptr::write_bytes(out_stats as *mut u8, 0, 32);
    let n = ComObj::inner(this).present_count.load(Ordering::Acquire);
    std::ptr::write_unaligned(out_stats as *mut u32, n);
    S_OK
}

unsafe extern "win64" fn sc_get_last_present_count(
    this: PSwapChain,
    out_count: *mut u32,
) -> HRESULT {
    if this.is_null() || out_count.is_null() {
        return E_INVALIDARG;
    }
    let n = ComObj::inner(this).present_count.load(Ordering::Acquire);
    std::ptr::write_unaligned(out_count, n);
    S_OK
}

fn swapchain_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc_qi as *const () as usize,
            com_add_ref::<D3d10SwapChain> as *const () as usize,
            com_release::<D3d10SwapChain> as *const () as usize,
            sc_set_private_data as *const () as usize,
            sc_set_private_data_interface as *const () as usize,
            sc_get_private_data as *const () as usize,
            sc_get_parent as *const () as usize,
            sc_get_device as *const () as usize,
            sc_present as *const () as usize,
            sc_get_buffer as *const () as usize,
            sc_set_fullscreen_state as *const () as usize,
            sc_get_fullscreen_state as *const () as usize,
            sc_get_desc as *const () as usize,
            sc_resize_buffers as *const () as usize,
            sc_resize_target as *const () as usize,
            sc_get_containing_output as *const () as usize,
            sc_get_frame_statistics as *const () as usize,
            sc_get_last_present_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ID3D10Device / ID3D10Device1 methods (101 vtable slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn dev_qi(
    this: PDevice,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if ppv.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ID3D10Device || iid == IID_ID3D10Device1 {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDXGIDevice || iid == IID_IDXGIDevice1 || iid == IID_IDXGIObject {
        ComObj::add_ref(this);
        let obj = ComObj::new(dxgi_device_vtbl(), DxgiDeviceTearOff { device: this });
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    if iid == IID_ID3D10Multithread {
        ComObj::add_ref(this);
        let obj = ComObj::new(multithread_vtbl(), MultithreadTearOff { device: this });
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    crate::com::warn_qi_failed_once("ID3D10Device1", &iid);
    E_NOINTERFACE
}

// Slots 3..38: Pipeline setters & draw/copy/clear
unsafe extern "win64" fn dev_vs_set_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    bufs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, bufs, |s| &mut s.vs_cbs);
    }
}

unsafe extern "win64" fn dev_ps_set_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    srvs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, srvs, |s| &mut s.ps_srvs);
    }
}

unsafe extern "win64" fn dev_ps_set_shader(this: PDevice, ps: *mut c_void) {
    if !this.is_null() {
        set_single_slot(&ComObj::inner(this).state, ps, |s| &mut s.ps);
    }
}

unsafe extern "win64" fn dev_ps_set_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    samplers: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, samplers, |s| &mut s.ps_samplers);
    }
}

unsafe extern "win64" fn dev_vs_set_shader(this: PDevice, vs: *mut c_void) {
    if !this.is_null() {
        set_single_slot(&ComObj::inner(this).state, vs, |s| &mut s.vs);
    }
}

unsafe extern "win64" fn dev_draw_indexed(
    this: PDevice,
    _index_count: u32,
    _start_index: u32,
    _base_vertex: i32,
) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draw_calls += 1;
    }
}

unsafe extern "win64" fn dev_draw(this: PDevice, _vertex_count: u32, _start_vertex: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draw_calls += 1;
    }
}

unsafe extern "win64" fn dev_ps_set_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    bufs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, bufs, |s| &mut s.ps_cbs);
    }
}

unsafe extern "win64" fn dev_ia_set_input_layout(this: PDevice, il: *mut c_void) {
    if !this.is_null() {
        set_single_slot(&ComObj::inner(this).state, il, |s| &mut s.ia_il);
    }
}

unsafe extern "win64" fn dev_ia_set_vertex_buffers(
    this: PDevice,
    start: u32,
    num: u32,
    vbs: *const *mut c_void,
    strides: *const u32,
    offsets: *const u32,
) {
    if this.is_null() || num == 0 {
        return;
    }
    let start = start as usize;
    let count = num as usize;
    let mut incoming = Vec::with_capacity(count);
    for i in 0..count {
        let p = if vbs.is_null() {
            std::ptr::null_mut()
        } else {
            std::ptr::read_unaligned(vbs.add(i))
        };
        if !p.is_null() {
            com_call_add_ref(p);
        }
        let st_v = if strides.is_null() { 0 } else { std::ptr::read_unaligned(strides.add(i)) };
        let off_v = if offsets.is_null() { 0 } else { std::ptr::read_unaligned(offsets.add(i)) };
        incoming.push((p, st_v, off_v));
    }
    let mut to_release = Vec::new();
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (i, (p, stride, offset)) in incoming.into_iter().enumerate() {
            let idx = start + i;
            if idx < D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT {
                let old = std::mem::replace(&mut st.ia_vbs[idx], p);
                if !old.is_null() {
                    to_release.push(old);
                }
                st.ia_vb_strides[idx] = stride;
                st.ia_vb_offsets[idx] = offset;
            } else if !p.is_null() {
                to_release.push(p);
            }
        }
    }
    release_ptrs(to_release);
}

unsafe extern "win64" fn dev_ia_set_index_buffer(
    this: PDevice,
    ib: *mut c_void,
    format: u32,
    offset: u32,
) {
    if this.is_null() {
        return;
    }
    if !ib.is_null() {
        com_call_add_ref(ib);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.ia_ib_format = format;
        st.ia_ib_offset = offset;
        std::mem::replace(&mut st.ia_ib, ib)
    };
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe extern "win64" fn dev_draw_indexed_instanced(
    this: PDevice,
    _index_count: u32,
    _inst_count: u32,
    _start_index: u32,
    _base_vertex: i32,
    _start_inst: u32,
) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draw_calls += 1;
    }
}

unsafe extern "win64" fn dev_draw_instanced(
    this: PDevice,
    _vertex_count: u32,
    _inst_count: u32,
    _start_vertex: u32,
    _start_inst: u32,
) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draw_calls += 1;
    }
}

unsafe extern "win64" fn dev_gs_set_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    bufs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, bufs, |s| &mut s.gs_cbs);
    }
}

unsafe extern "win64" fn dev_gs_set_shader(this: PDevice, gs: *mut c_void) {
    if !this.is_null() {
        set_single_slot(&ComObj::inner(this).state, gs, |s| &mut s.gs);
    }
}

unsafe extern "win64" fn dev_ia_set_primitive_topology(this: PDevice, topo: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ia_topology = topo;
    }
}

unsafe extern "win64" fn dev_vs_set_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    srvs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, srvs, |s| &mut s.vs_srvs);
    }
}

unsafe extern "win64" fn dev_vs_set_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    samplers: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, samplers, |s| &mut s.vs_samplers);
    }
}

unsafe extern "win64" fn dev_set_predication(
    this: PDevice,
    pred: *mut c_void,
    pred_val: BOOL,
) {
    if this.is_null() {
        return;
    }
    if !pred.is_null() {
        com_call_add_ref(pred);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.predicate_value = pred_val;
        std::mem::replace(&mut st.predicate, pred)
    };
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe extern "win64" fn dev_gs_set_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    srvs: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, srvs, |s| &mut s.gs_srvs);
    }
}

unsafe extern "win64" fn dev_gs_set_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    samplers: *const *mut c_void,
) {
    if !this.is_null() {
        set_slot_range(&ComObj::inner(this).state, start as usize, num as usize, samplers, |s| &mut s.gs_samplers);
    }
}

unsafe extern "win64" fn dev_om_set_render_targets(
    this: PDevice,
    num_views: u32,
    rtvs: *const *mut c_void,
    dsv: *mut c_void,
) {
    if this.is_null() {
        return;
    }
    let n = (num_views as usize).min(D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT);
    let mut new_rtvs = [std::ptr::null_mut(); D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT];
    if !rtvs.is_null() {
        for (i, slot) in new_rtvs.iter_mut().take(n).enumerate() {
            let p = std::ptr::read_unaligned(rtvs.add(i));
            if !p.is_null() {
                com_call_add_ref(p);
            }
            *slot = p;
        }
    }
    if !dsv.is_null() {
        com_call_add_ref(dsv);
    }
    let mut to_release = Vec::new();
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for i in 0..D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT {
            let old = std::mem::replace(&mut st.om_rtvs[i], new_rtvs[i]);
            if !old.is_null() {
                to_release.push(old);
            }
        }
        let old_dsv = std::mem::replace(&mut st.om_dsv, dsv);
        if !old_dsv.is_null() {
            to_release.push(old_dsv);
        }
    }
    release_ptrs(to_release);
}

unsafe extern "win64" fn dev_om_set_blend_state(
    this: PDevice,
    bs: *mut c_void,
    blend_factor: *const [f32; 4],
    sample_mask: u32,
) {
    if this.is_null() {
        return;
    }
    if !bs.is_null() {
        com_call_add_ref(bs);
    }
    let factor = if blend_factor.is_null() {
        [1.0, 1.0, 1.0, 1.0]
    } else {
        std::ptr::read_unaligned(blend_factor)
    };
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.om_blend_factor = factor;
        st.om_sample_mask = sample_mask;
        std::mem::replace(&mut st.om_blend_state, bs)
    };
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe extern "win64" fn dev_om_set_depth_stencil_state(
    this: PDevice,
    dss: *mut c_void,
    stencil_ref: u32,
) {
    if this.is_null() {
        return;
    }
    if !dss.is_null() {
        com_call_add_ref(dss);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.om_stencil_ref = stencil_ref;
        std::mem::replace(&mut st.om_dss, dss)
    };
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe extern "win64" fn dev_so_set_targets(
    this: PDevice,
    num: u32,
    targets: *const *mut c_void,
    offsets: *const u32,
) {
    if this.is_null() {
        return;
    }
    let n = (num as usize).min(D3D10_SO_BUFFER_SLOT_COUNT);
    let mut new_t = [std::ptr::null_mut(); D3D10_SO_BUFFER_SLOT_COUNT];
    let mut new_o = [0u32; D3D10_SO_BUFFER_SLOT_COUNT];
    for i in 0..n {
        let p = if targets.is_null() {
            std::ptr::null_mut()
        } else {
            std::ptr::read_unaligned(targets.add(i))
        };
        if !p.is_null() {
            com_call_add_ref(p);
        }
        new_t[i] = p;
        new_o[i] = if offsets.is_null() { 0 } else { std::ptr::read_unaligned(offsets.add(i)) };
    }
    let mut to_release = Vec::new();
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for i in 0..D3D10_SO_BUFFER_SLOT_COUNT {
            let old = std::mem::replace(&mut st.so_targets[i], new_t[i]);
            if !old.is_null() {
                to_release.push(old);
            }
            st.so_offsets[i] = new_o[i];
        }
    }
    release_ptrs(to_release);
}

unsafe extern "win64" fn dev_draw_auto(this: PDevice) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .draw_calls += 1;
    }
}

unsafe extern "win64" fn dev_rs_set_state(this: PDevice, rs: *mut c_void) {
    if !this.is_null() {
        set_single_slot(&ComObj::inner(this).state, rs, |s| &mut s.rs_state);
    }
}

unsafe extern "win64" fn dev_rs_set_viewports(
    this: PDevice,
    num: u32,
    vps: *const D3D10_VIEWPORT,
) {
    if this.is_null() {
        return;
    }
    let n = (num as usize).min(D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE);
    let mut list = Vec::with_capacity(n);
    if !vps.is_null() {
        for i in 0..n {
            list.push(std::ptr::read_unaligned(vps.add(i)));
        }
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rs_viewports = list;
}

unsafe extern "win64" fn dev_rs_set_scissor_rects(
    this: PDevice,
    num: u32,
    rects: *const RECT,
) {
    if this.is_null() {
        return;
    }
    let n = (num as usize).min(D3D10_VIEWPORT_AND_SCISSORRECT_OBJECT_COUNT_PER_PIPELINE);
    let mut list = Vec::with_capacity(n);
    if !rects.is_null() {
        for i in 0..n {
            list.push(std::ptr::read_unaligned(rects.add(i)));
        }
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rs_scissors = list;
}

unsafe extern "win64" fn dev_copy_subresource_region(
    _this: PDevice,
    dst: *mut c_void,
    _dst_sub: u32,
    dst_x: u32,
    _dst_y: u32,
    _dst_z: u32,
    src: *mut c_void,
    _src_sub: u32,
    src_box: *const D3D10_BOX,
) {
    if dst.is_null() || src.is_null() || dst == src {
        return;
    }
    let (Some(dst_r), Some(src_r)) = (resource_from_ptr(dst), resource_from_ptr(src)) else {
        return;
    };
    let src_bytes = {
        let g = src_r.inner.data.lock().unwrap_or_else(|e| e.into_inner());
        let (start, end) = if src_box.is_null() {
            (0, g.bytes.len())
        } else {
            let b = std::ptr::read_unaligned(src_box);
            let s = (b.left as usize).min(g.bytes.len());
            let e = (b.right as usize).min(g.bytes.len()).max(s);
            (s, e)
        };
        g.bytes[start..end].to_vec()
    };
    let mut dg = dst_r.inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let off = (dst_x as usize).min(dg.bytes.len());
    let copy_len = src_bytes.len().min(dg.bytes.len() - off);
    dg.bytes[off..off + copy_len].copy_from_slice(&src_bytes[..copy_len]);
}

unsafe extern "win64" fn dev_copy_resource(
    _this: PDevice,
    dst: *mut c_void,
    src: *mut c_void,
) {
    if dst.is_null() || src.is_null() || dst == src {
        return;
    }
    let (Some(dst_r), Some(src_r)) = (resource_from_ptr(dst), resource_from_ptr(src)) else {
        return;
    };
    let src_bytes = src_r
        .inner
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bytes
        .clone();
    let mut dg = dst_r.inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let n = src_bytes.len().min(dg.bytes.len());
    dg.bytes[..n].copy_from_slice(&src_bytes[..n]);
}

unsafe extern "win64" fn dev_update_subresource(
    _this: PDevice,
    dst: *mut c_void,
    _dst_sub: u32,
    dst_box: *const D3D10_BOX,
    src_data: *const c_void,
    src_row_pitch: u32,
    _src_depth_pitch: u32,
) {
    if dst.is_null() || src_data.is_null() {
        return;
    }
    let Some(dst_r) = resource_from_ptr(dst) else {
        return;
    };
    let mut dg = dst_r.inner.data.lock().unwrap_or_else(|e| e.into_inner());
    let (off, max_len) = if dst_box.is_null() {
        (0, dg.bytes.len())
    } else {
        let b = std::ptr::read_unaligned(dst_box);
        let s = (b.left as usize).min(dg.bytes.len());
        let e = (b.right as usize).min(dg.bytes.len()).max(s);
        (s, e - s)
    };
    let copy_len = if src_row_pitch != 0 && matches!(dst_r.inner.kind, ResourceKind::Buffer(_)) {
        (src_row_pitch as usize).min(max_len)
    } else {
        max_len
    };
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(
            src_data as *const u8,
            dg.bytes.as_mut_ptr().add(off),
            copy_len,
        );
    }
}

unsafe extern "win64" fn dev_clear_rtv(
    _this: PDevice,
    rtv: *mut c_void,
    color_rgba: *const [f32; 4],
) {
    if rtv.is_null() || color_rgba.is_null() {
        return;
    }
    let Some(view) = ComObj::<D3d10View>::from_iface(rtv, rtv_vtbl()) else {
        return;
    };
    let Some(res) = resource_from_ptr(view.inner.resource) else {
        return;
    };
    let c = std::ptr::read_unaligned(color_rgba);
    let px = [
        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ];
    let mut dg = res.inner.data.lock().unwrap_or_else(|e| e.into_inner());
    for chunk in dg.bytes.chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

unsafe extern "win64" fn dev_clear_dsv_impl(
    _this: PDevice,
    dsv: *mut c_void,
    _clear_flags: u32,
    depth: f32,
    _stencil: u8,
) {
    if dsv.is_null() {
        return;
    }
    let Some(view) = ComObj::<D3d10View>::from_iface(dsv, dsv_vtbl()) else {
        return;
    };
    let Some(res) = resource_from_ptr(view.inner.resource) else {
        return;
    };
    let dbits = depth.to_le_bytes();
    let mut dg = res.inner.data.lock().unwrap_or_else(|e| e.into_inner());
    for chunk in dg.bytes.chunks_exact_mut(4) {
        chunk.copy_from_slice(&dbits);
    }
}
crate::win64_bridge!(fn dev_clear_dsv_impl(PDevice, *mut c_void, u32, f32, u8) -> ());

unsafe extern "win64" fn dev_generate_mips(_this: PDevice, _srv: *mut c_void) {}

unsafe extern "win64" fn dev_resolve_subresource(
    this: PDevice,
    dst: *mut c_void,
    _dst_sub: u32,
    src: *mut c_void,
    _src_sub: u32,
    _fmt: u32,
) {
    dev_copy_resource(this, dst, src);
}

// Slots 39..62: Pipeline getters
unsafe extern "win64" fn dev_vs_get_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.vs_cbs);
    }
}

unsafe extern "win64" fn dev_ps_get_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.ps_srvs);
    }
}

unsafe extern "win64" fn dev_ps_get_shader(this: PDevice, out: *mut *mut c_void) {
    if !this.is_null() {
        get_single_slot(&ComObj::inner(this).state, out, |s| s.ps);
    }
}

unsafe extern "win64" fn dev_ps_get_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.ps_samplers);
    }
}

unsafe extern "win64" fn dev_vs_get_shader(this: PDevice, out: *mut *mut c_void) {
    if !this.is_null() {
        get_single_slot(&ComObj::inner(this).state, out, |s| s.vs);
    }
}

unsafe extern "win64" fn dev_ps_get_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.ps_cbs);
    }
}

unsafe extern "win64" fn dev_ia_get_input_layout(this: PDevice, out: *mut *mut c_void) {
    if !this.is_null() {
        get_single_slot(&ComObj::inner(this).state, out, |s| s.ia_il);
    }
}

unsafe extern "win64" fn dev_ia_get_vertex_buffers(
    this: PDevice,
    start: u32,
    num: u32,
    out_vbs: *mut *mut c_void,
    out_strides: *mut u32,
    out_offsets: *mut u32,
) {
    if this.is_null() || num == 0 {
        return;
    }
    let start = start as usize;
    let count = num as usize;
    let mut items = Vec::with_capacity(count);
    {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for i in 0..count {
            let idx = start + i;
            if idx < D3D10_IA_VERTEX_INPUT_RESOURCE_SLOT_COUNT {
                items.push((st.ia_vbs[idx], st.ia_vb_strides[idx], st.ia_vb_offsets[idx]));
            } else {
                items.push((std::ptr::null_mut(), 0, 0));
            }
        }
    }
    for (i, (p, stride, offset)) in items.into_iter().enumerate() {
        if !out_vbs.is_null() {
            if !p.is_null() {
                com_call_add_ref(p);
            }
            std::ptr::write_unaligned(out_vbs.add(i), p);
        }
        if !out_strides.is_null() {
            std::ptr::write_unaligned(out_strides.add(i), stride);
        }
        if !out_offsets.is_null() {
            std::ptr::write_unaligned(out_offsets.add(i), offset);
        }
    }
}

unsafe extern "win64" fn dev_ia_get_index_buffer(
    this: PDevice,
    out_ib: *mut *mut c_void,
    out_format: *mut u32,
    out_offset: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let (ib, fmt, off) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.ia_ib, st.ia_ib_format, st.ia_ib_offset)
    };
    if !out_ib.is_null() {
        if !ib.is_null() {
            com_call_add_ref(ib);
        }
        std::ptr::write_unaligned(out_ib, ib);
    }
    if !out_format.is_null() {
        std::ptr::write_unaligned(out_format, fmt);
    }
    if !out_offset.is_null() {
        std::ptr::write_unaligned(out_offset, off);
    }
}

unsafe extern "win64" fn dev_gs_get_cbs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.gs_cbs);
    }
}

unsafe extern "win64" fn dev_gs_get_shader(this: PDevice, out: *mut *mut c_void) {
    if !this.is_null() {
        get_single_slot(&ComObj::inner(this).state, out, |s| s.gs);
    }
}

unsafe extern "win64" fn dev_ia_get_primitive_topology(this: PDevice, out: *mut u32) {
    if this.is_null() || out.is_null() {
        return;
    }
    let t = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ia_topology;
    std::ptr::write_unaligned(out, t);
}

unsafe extern "win64" fn dev_vs_get_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.vs_srvs);
    }
}

unsafe extern "win64" fn dev_vs_get_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.vs_samplers);
    }
}

unsafe extern "win64" fn dev_get_predication(
    this: PDevice,
    out_pred: *mut *mut c_void,
    out_val: *mut BOOL,
) {
    if this.is_null() {
        return;
    }
    let (p, v) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.predicate, st.predicate_value)
    };
    if !out_pred.is_null() {
        if !p.is_null() {
            com_call_add_ref(p);
        }
        std::ptr::write_unaligned(out_pred, p);
    }
    if !out_val.is_null() {
        std::ptr::write_unaligned(out_val, v);
    }
}

unsafe extern "win64" fn dev_gs_get_srvs(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.gs_srvs);
    }
}

unsafe extern "win64" fn dev_gs_get_samplers(
    this: PDevice,
    start: u32,
    num: u32,
    out: *mut *mut c_void,
) {
    if !this.is_null() {
        get_slot_range(&ComObj::inner(this).state, start as usize, num as usize, out, |s| &s.gs_samplers);
    }
}

unsafe extern "win64" fn dev_om_get_render_targets(
    this: PDevice,
    num_views: u32,
    out_rtvs: *mut *mut c_void,
    out_dsv: *mut *mut c_void,
) {
    if this.is_null() {
        return;
    }
    let (rtvs, dsv) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.om_rtvs, st.om_dsv)
    };
    if !out_rtvs.is_null() {
        let n = (num_views as usize).min(D3D10_SIMULTANEOUS_RENDER_TARGET_COUNT);
        for (i, &p) in rtvs.iter().take(n).enumerate() {
            if !p.is_null() {
                com_call_add_ref(p);
            }
            std::ptr::write_unaligned(out_rtvs.add(i), p);
        }
    }
    if !out_dsv.is_null() {
        if !dsv.is_null() {
            com_call_add_ref(dsv);
        }
        std::ptr::write_unaligned(out_dsv, dsv);
    }
}

unsafe extern "win64" fn dev_om_get_blend_state(
    this: PDevice,
    out_bs: *mut *mut c_void,
    out_factor: *mut [f32; 4],
    out_mask: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let (bs, factor, mask) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.om_blend_state, st.om_blend_factor, st.om_sample_mask)
    };
    if !out_bs.is_null() {
        if !bs.is_null() {
            com_call_add_ref(bs);
        }
        std::ptr::write_unaligned(out_bs, bs);
    }
    if !out_factor.is_null() {
        std::ptr::write_unaligned(out_factor, factor);
    }
    if !out_mask.is_null() {
        std::ptr::write_unaligned(out_mask, mask);
    }
}

unsafe extern "win64" fn dev_om_get_depth_stencil_state(
    this: PDevice,
    out_dss: *mut *mut c_void,
    out_ref: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let (dss, sref) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.om_dss, st.om_stencil_ref)
    };
    if !out_dss.is_null() {
        if !dss.is_null() {
            com_call_add_ref(dss);
        }
        std::ptr::write_unaligned(out_dss, dss);
    }
    if !out_ref.is_null() {
        std::ptr::write_unaligned(out_ref, sref);
    }
}

unsafe extern "win64" fn dev_so_get_targets(
    this: PDevice,
    num: u32,
    out_targets: *mut *mut c_void,
    out_offsets: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let (targets, offsets) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.so_targets, st.so_offsets)
    };
    let n = (num as usize).min(D3D10_SO_BUFFER_SLOT_COUNT);
    for i in 0..n {
        if !out_targets.is_null() {
            if !targets[i].is_null() {
                com_call_add_ref(targets[i]);
            }
            std::ptr::write_unaligned(out_targets.add(i), targets[i]);
        }
        if !out_offsets.is_null() {
            std::ptr::write_unaligned(out_offsets.add(i), offsets[i]);
        }
    }
}

unsafe extern "win64" fn dev_rs_get_state(this: PDevice, out: *mut *mut c_void) {
    if !this.is_null() {
        get_single_slot(&ComObj::inner(this).state, out, |s| s.rs_state);
    }
}

unsafe extern "win64" fn dev_rs_get_viewports(
    this: PDevice,
    num_vp: *mut u32,
    out_vps: *mut D3D10_VIEWPORT,
) {
    if this.is_null() || num_vp.is_null() {
        return;
    }
    let vps = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rs_viewports
        .clone();
    if out_vps.is_null() {
        std::ptr::write_unaligned(num_vp, vps.len() as u32);
        return;
    }
    let req = std::ptr::read_unaligned(num_vp) as usize;
    let copy_n = req.min(vps.len());
    for (i, vp) in vps.iter().take(copy_n).enumerate() {
        std::ptr::write_unaligned(out_vps.add(i), *vp);
    }
    for i in copy_n..req {
        std::ptr::write_unaligned(out_vps.add(i), D3D10_VIEWPORT::default());
    }
    std::ptr::write_unaligned(num_vp, copy_n as u32);
}

unsafe extern "win64" fn dev_rs_get_scissor_rects(
    this: PDevice,
    num_rects: *mut u32,
    out_rects: *mut RECT,
) {
    if this.is_null() || num_rects.is_null() {
        return;
    }
    let rects = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rs_scissors
        .clone();
    if out_rects.is_null() {
        std::ptr::write_unaligned(num_rects, rects.len() as u32);
        return;
    }
    let req = std::ptr::read_unaligned(num_rects) as usize;
    let copy_n = req.min(rects.len());
    for (i, r) in rects.iter().take(copy_n).enumerate() {
        std::ptr::write_unaligned(out_rects.add(i), *r);
    }
    for i in copy_n..req {
        std::ptr::write_unaligned(out_rects.add(i), RECT::new(0, 0, 0, 0));
    }
    std::ptr::write_unaligned(num_rects, copy_n as u32);
}

// Slots 63..70: Device control & private data
unsafe extern "win64" fn dev_get_device_removed_reason(this: PDevice) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).removed_reason.load(Ordering::Acquire)
}

unsafe extern "win64" fn dev_set_exception_mode(this: PDevice, flags: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .exception_mode
        .store(flags, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn dev_get_exception_mode(this: PDevice) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).exception_mode.load(Ordering::Acquire)
}

unsafe extern "win64" fn dev_get_private_data(
    this: PDevice,
    g: *const Guid,
    size: *mut u32,
    data: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
}

unsafe extern "win64" fn dev_set_private_data(
    this: PDevice,
    g: *const Guid,
    size: u32,
    data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, size, data)
}

unsafe extern "win64" fn dev_set_private_data_interface(
    this: PDevice,
    g: *const Guid,
    p: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .private
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data_interface(g, p)
}

unsafe extern "win64" fn dev_clear_state(this: PDevice) {
    if this.is_null() {
        return;
    }
    let ptrs = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.take_all_bound_ptrs()
    };
    release_ptrs(ptrs);
}

unsafe extern "win64" fn dev_flush(_this: PDevice) {}

// Slots 71..97: Object creation & capability queries
unsafe extern "win64" fn dev_create_buffer(
    this: PDevice,
    desc: *const D3D10_BUFFER_DESC,
    initial_data: *const D3D10_SUBRESOURCE_DATA,
    out_buf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_buf);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let d = std::ptr::read_unaligned(desc);
    if d.byte_width == 0 {
        return E_INVALIDARG;
    }
    if out_buf.is_null() {
        return S_FALSE;
    }
    let len = (d.byte_width as usize).min(256 * 1024 * 1024);
    let mut bytes = vec![0u8; len];
    if !initial_data.is_null() {
        let init = std::ptr::read_unaligned(initial_data);
        if !init.sys_mem.is_null() {
            std::ptr::copy_nonoverlapping(init.sys_mem as *const u8, bytes.as_mut_ptr(), len);
        }
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        buffer_vtbl(),
        D3d10Resource {
            device: this,
            kind: ResourceKind::Buffer(d),
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
            data: Mutex::new(ResourceData {
                bytes,
                row_pitch: len as u32,
                depth_pitch: len as u32,
                mapped: false,
            }),
        },
    );
    std::ptr::write_unaligned(out_buf, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_tex1d(
    this: PDevice,
    desc: *const D3D10_TEXTURE1D_DESC,
    initial_data: *const D3D10_SUBRESOURCE_DATA,
    out_tex: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let mut d = std::ptr::read_unaligned(desc);
    if d.width == 0 || d.array_size == 0 {
        return E_INVALIDARG;
    }
    if d.mip_levels == 0 {
        d.mip_levels = 32 - d.width.leading_zeros();
    }
    if out_tex.is_null() {
        return S_FALSE;
    }
    let bpp = dxgi_format_bpp(d.format);
    let row_pitch = (d.width as usize).saturating_mul(bpp);
    let total = row_pitch
        .saturating_mul(d.array_size as usize)
        .min(64 * 1024 * 1024);
    let mut bytes = vec![0u8; total];
    if !initial_data.is_null() {
        let init = std::ptr::read_unaligned(initial_data);
        if !init.sys_mem.is_null() {
            let n = row_pitch.min(total);
            std::ptr::copy_nonoverlapping(init.sys_mem as *const u8, bytes.as_mut_ptr(), n);
        }
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        tex1d_vtbl(),
        D3d10Resource {
            device: this,
            kind: ResourceKind::Tex1D(d),
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
            data: Mutex::new(ResourceData {
                bytes,
                row_pitch: row_pitch as u32,
                depth_pitch: total as u32,
                mapped: false,
            }),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_tex2d(
    this: PDevice,
    desc: *const D3D10_TEXTURE2D_DESC,
    initial_data: *const D3D10_SUBRESOURCE_DATA,
    out_tex: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let mut d = std::ptr::read_unaligned(desc);
    if d.width == 0 || d.height == 0 || d.array_size == 0 {
        return E_INVALIDARG;
    }
    if d.mip_levels == 0 {
        d.mip_levels = 32 - d.width.max(d.height).leading_zeros();
    }
    if out_tex.is_null() {
        return S_FALSE;
    }
    let bpp = dxgi_format_bpp(d.format);
    let row_pitch = (d.width as usize).saturating_mul(bpp);
    let slice = row_pitch.saturating_mul(d.height as usize);
    let total = slice.min(64 * 1024 * 1024);
    let mut bytes = vec![0u8; total];
    if !initial_data.is_null() {
        let init = std::ptr::read_unaligned(initial_data);
        if !init.sys_mem.is_null() && row_pitch > 0 {
            let src_pitch = if init.sys_mem_pitch == 0 {
                row_pitch
            } else {
                init.sys_mem_pitch as usize
            };
            let rows = (total / row_pitch).min(d.height as usize);
            for y in 0..rows {
                let copy_w = row_pitch.min(src_pitch);
                std::ptr::copy_nonoverlapping(
                    (init.sys_mem as *const u8).add(y * src_pitch),
                    bytes.as_mut_ptr().add(y * row_pitch),
                    copy_w,
                );
            }
        }
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        tex2d_vtbl(),
        D3d10Resource {
            device: this,
            kind: ResourceKind::Tex2D(d),
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
            data: Mutex::new(ResourceData {
                bytes,
                row_pitch: row_pitch as u32,
                depth_pitch: total as u32,
                mapped: false,
            }),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_tex3d(
    this: PDevice,
    desc: *const D3D10_TEXTURE3D_DESC,
    initial_data: *const D3D10_SUBRESOURCE_DATA,
    out_tex: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let mut d = std::ptr::read_unaligned(desc);
    if d.width == 0 || d.height == 0 || d.depth == 0 {
        return E_INVALIDARG;
    }
    if d.mip_levels == 0 {
        d.mip_levels = 32 - d.width.max(d.height).max(d.depth).leading_zeros();
    }
    if out_tex.is_null() {
        return S_FALSE;
    }
    let bpp = dxgi_format_bpp(d.format);
    let row_pitch = (d.width as usize).saturating_mul(bpp);
    let depth_pitch = row_pitch.saturating_mul(d.height as usize);
    let total = depth_pitch
        .saturating_mul(d.depth as usize)
        .min(64 * 1024 * 1024);
    let mut bytes = vec![0u8; total];
    if !initial_data.is_null() {
        let init = std::ptr::read_unaligned(initial_data);
        if !init.sys_mem.is_null() {
            std::ptr::copy_nonoverlapping(init.sys_mem as *const u8, bytes.as_mut_ptr(), total);
        }
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        tex3d_vtbl(),
        D3d10Resource {
            device: this,
            kind: ResourceKind::Tex3D(d),
            eviction_priority: AtomicU32::new(0x7800_0000),
            private: Mutex::new(PrivateData::default()),
            data: Mutex::new(ResourceData {
                bytes,
                row_pitch: row_pitch as u32,
                depth_pitch: depth_pitch as u32,
                mapped: false,
            }),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_srv(
    this: PDevice,
    resource: *mut c_void,
    desc: *const D3D10_SHADER_RESOURCE_VIEW_DESC,
    out_srv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_srv);
    if this.is_null() || resource.is_null() {
        return E_INVALIDARG;
    }
    if out_srv.is_null() {
        return S_FALSE;
    }
    let d = if desc.is_null() {
        D3D10_SHADER_RESOURCE_VIEW_DESC::default()
    } else {
        std::ptr::read_unaligned(desc)
    };
    com_call_add_ref(resource);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        srv_vtbl(),
        D3d10View {
            device: this,
            resource,
            kind: ViewKind::Srv(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out_srv, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_rtv(
    this: PDevice,
    resource: *mut c_void,
    desc: *const D3D10_RENDER_TARGET_VIEW_DESC,
    out_rtv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_rtv);
    if this.is_null() || resource.is_null() {
        return E_INVALIDARG;
    }
    if out_rtv.is_null() {
        return S_FALSE;
    }
    let d = if desc.is_null() {
        D3D10_RENDER_TARGET_VIEW_DESC::default()
    } else {
        std::ptr::read_unaligned(desc)
    };
    com_call_add_ref(resource);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        rtv_vtbl(),
        D3d10View {
            device: this,
            resource,
            kind: ViewKind::Rtv(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out_rtv, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_dsv(
    this: PDevice,
    resource: *mut c_void,
    desc: *const D3D10_DEPTH_STENCIL_VIEW_DESC,
    out_dsv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_dsv);
    if this.is_null() || resource.is_null() {
        return E_INVALIDARG;
    }
    if out_dsv.is_null() {
        return S_FALSE;
    }
    let d = if desc.is_null() {
        D3D10_DEPTH_STENCIL_VIEW_DESC::default()
    } else {
        std::ptr::read_unaligned(desc)
    };
    com_call_add_ref(resource);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        dsv_vtbl(),
        D3d10View {
            device: this,
            resource,
            kind: ViewKind::Dsv(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out_dsv, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_input_layout(
    this: PDevice,
    input_elements: *const c_void,
    num_elements: u32,
    bytecode: *const c_void,
    bytecode_len: usize,
    out_il: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_il);
    if this.is_null() || (num_elements > 0 && input_elements.is_null()) || bytecode.is_null() || bytecode_len == 0 {
        return E_INVALIDARG;
    }
    if out_il.is_null() {
        return S_FALSE;
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        plain_child_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::InputLayout,
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out_il, obj as *mut c_void);
    S_OK
}

unsafe fn create_shader_obj(
    this: PDevice,
    bytecode: *const c_void,
    bytecode_len: usize,
    out: *mut *mut c_void,
    make: fn(Vec<u8>) -> ChildKind,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || bytecode.is_null() || bytecode_len == 0 {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let bytes = std::slice::from_raw_parts(bytecode as *const u8, bytecode_len).to_vec();
    ComObj::add_ref(this);
    let obj = ComObj::new(
        plain_child_vtbl(),
        D3d10Child {
            device: this,
            kind: make(bytes),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_vs(
    this: PDevice,
    bytecode: *const c_void,
    len: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    create_shader_obj(this, bytecode, len, out, ChildKind::VertexShader)
}

unsafe extern "win64" fn dev_create_gs(
    this: PDevice,
    bytecode: *const c_void,
    len: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    create_shader_obj(this, bytecode, len, out, ChildKind::GeometryShader)
}

unsafe extern "win64" fn dev_create_gs_with_so(
    this: PDevice,
    bytecode: *const c_void,
    len: usize,
    _so_decl: *const c_void,
    _num_entries: u32,
    _output_stride: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    create_shader_obj(this, bytecode, len, out, ChildKind::GeometryShader)
}

unsafe extern "win64" fn dev_create_ps(
    this: PDevice,
    bytecode: *const c_void,
    len: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    create_shader_obj(this, bytecode, len, out, ChildKind::PixelShader)
}

unsafe extern "win64" fn dev_create_blend_state(
    this: PDevice,
    desc: *const D3D10_BLEND_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    let mut d1 = D3D10_BLEND_DESC1 {
        alpha_to_coverage_enable: d.alpha_to_coverage_enable,
        independent_blend_enable: TRUE,
        render_target: [D3D10_RENDER_TARGET_BLEND_DESC1::default(); 8],
    };
    for i in 0..8 {
        d1.render_target[i] = D3D10_RENDER_TARGET_BLEND_DESC1 {
            blend_enable: d.blend_enable[i],
            src_blend: d.src_blend,
            dest_blend: d.dest_blend,
            blend_op: d.blend_op,
            src_blend_alpha: d.src_blend_alpha,
            dest_blend_alpha: d.dest_blend_alpha,
            blend_op_alpha: d.blend_op_alpha,
            render_target_write_mask: d.render_target_write_mask[i],
        };
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        blend_state_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::BlendState(d, d1),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_blend_state1(
    this: PDevice,
    desc: *const D3D10_BLEND_DESC1,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d1 = std::ptr::read_unaligned(desc);
    let mut d = D3D10_BLEND_DESC {
        alpha_to_coverage_enable: d1.alpha_to_coverage_enable,
        blend_enable: [FALSE; 8],
        src_blend: d1.render_target[0].src_blend,
        dest_blend: d1.render_target[0].dest_blend,
        blend_op: d1.render_target[0].blend_op,
        src_blend_alpha: d1.render_target[0].src_blend_alpha,
        dest_blend_alpha: d1.render_target[0].dest_blend_alpha,
        blend_op_alpha: d1.render_target[0].blend_op_alpha,
        render_target_write_mask: [0; 8],
    };
    for i in 0..8 {
        d.blend_enable[i] = d1.render_target[i].blend_enable;
        d.render_target_write_mask[i] = d1.render_target[i].render_target_write_mask;
    }
    ComObj::add_ref(this);
    let obj = ComObj::new(
        blend_state_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::BlendState(d, d1),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_dss(
    this: PDevice,
    desc: *const D3D10_DEPTH_STENCIL_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        state_child_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::DepthStencilState(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_rs(
    this: PDevice,
    desc: *const D3D10_RASTERIZER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        state_child_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::RasterizerState(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_sampler(
    this: PDevice,
    desc: *const D3D10_SAMPLER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        state_child_vtbl(),
        D3d10Child {
            device: this,
            kind: ChildKind::SamplerState(d),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_query(
    this: PDevice,
    desc: *const D3D10_QUERY_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        async_vtbl(),
        D3d10Async {
            device: this,
            kind: AsyncKind::Query(d, false),
            ended: AtomicBool::new(false),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_predicate(
    this: PDevice,
    desc: *const D3D10_QUERY_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        async_vtbl(),
        D3d10Async {
            device: this,
            kind: AsyncKind::Query(d, true),
            ended: AtomicBool::new(false),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_create_counter(
    this: PDevice,
    desc: *const D3D10_COUNTER_DESC,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    let d = std::ptr::read_unaligned(desc);
    ComObj::add_ref(this);
    let obj = ComObj::new(
        async_vtbl(),
        D3d10Async {
            device: this,
            kind: AsyncKind::Counter(d),
            ended: AtomicBool::new(false),
            private: Mutex::new(PrivateData::default()),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dev_check_format_support(
    _this: PDevice,
    format: u32,
    out_support: *mut u32,
) -> HRESULT {
    if out_support.is_null() {
        return E_INVALIDARG;
    }
    if format == 0 {
        std::ptr::write_unaligned(out_support, 0);
        return E_FAIL;
    }
    // Report standard D3D10_FORMAT_SUPPORT_* flags for common color/depth/buffer formats.
    let flags: u32 = match format {
        // Depth-stencil formats (D32_FLOAT, D24_UNORM_S8_UINT, D16_UNORM, D32_FLOAT_S8X24_UINT)
        20 | 40 | 45 | 55 => 0x0000_0001 | 0x0000_0020 | 0x0000_0080 | 0x0001_0000,
        _ => {
            0x0000_0001 // BUFFER
                | 0x0000_0002 // IA_VERTEX_BUFFER
                | 0x0000_0004 // IA_INDEX_BUFFER
                | 0x0000_0010 // TEXTURE1D
                | 0x0000_0020 // TEXTURE2D
                | 0x0000_0040 // TEXTURE3D
                | 0x0000_0080 // TEXTURECUBE
                | 0x0000_0100 // SHADER_LOAD
                | 0x0000_0200 // SHADER_SAMPLE
                | 0x0000_1000 // MIP
                | 0x0000_2000 // MIP_AUTOGEN
                | 0x0000_4000 // RENDER_TARGET
                | 0x0000_8000 // BLENDABLE
                | 0x0008_0000 // DISPLAY
                | 0x0040_0000 // MULTISAMPLE_RENDERTARGET
                | 0x0080_0000 // MULTISAMPLE_LOAD
        }
    };
    std::ptr::write_unaligned(out_support, flags);
    S_OK
}

unsafe extern "win64" fn dev_check_msaa_quality(
    _this: PDevice,
    format: u32,
    sample_count: u32,
    out_levels: *mut u32,
) -> HRESULT {
    if out_levels.is_null() {
        return E_INVALIDARG;
    }
    let levels = if format == 0 {
        0
    } else if matches!(sample_count, 1 | 2 | 4 | 8) {
        1
    } else {
        0
    };
    std::ptr::write_unaligned(out_levels, levels);
    S_OK
}

unsafe extern "win64" fn dev_check_counter_info(_this: PDevice, out: *mut D3D10_COUNTER_INFO) {
    if !out.is_null() {
        std::ptr::write_unaligned(
            out,
            D3D10_COUNTER_INFO {
                last_device_dependent_counter: 0,
                num_simultaneous_counters: 0,
                num_detectable_parallel_units: 1,
            },
        );
    }
}

unsafe extern "win64" fn dev_check_counter(
    _this: PDevice,
    _desc: *const D3D10_COUNTER_DESC,
    _ty: *mut u32,
    _active: *mut u32,
    _name: LPSTR,
    _name_len: *mut u32,
    _units: LPSTR,
    _units_len: *mut u32,
    _description: LPSTR,
    _desc_len: *mut u32,
) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

unsafe extern "win64" fn dev_get_creation_flags(this: PDevice) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).creation_flags
}

unsafe extern "win64" fn dev_open_shared_resource(
    _this: PDevice,
    _handle: HANDLE,
    _riid: *const Guid,
    out_res: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_res);
    E_NOTIMPL
}

unsafe extern "win64" fn dev_set_text_filter_size(this: PDevice, width: u32, height: u32) {
    if !this.is_null() {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.text_filter_w = width;
        st.text_filter_h = height;
    }
}

unsafe extern "win64" fn dev_get_text_filter_size(
    this: PDevice,
    out_w: *mut u32,
    out_h: *mut u32,
) {
    if this.is_null() {
        return;
    }
    let (w, h) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.text_filter_w, st.text_filter_h)
    };
    if !out_w.is_null() {
        std::ptr::write_unaligned(out_w, w);
    }
    if !out_h.is_null() {
        std::ptr::write_unaligned(out_h, h);
    }
}

// ID3D10Device1 extra slot: GetFeatureLevel (slot 100)
unsafe extern "win64" fn dev_get_feature_level(this: PDevice) -> u32 {
    if this.is_null() {
        return D3D_FEATURE_LEVEL_10_0;
    }
    ComObj::inner(this).feature_level
}

fn d3d10_device_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 101]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            // IUnknown (0..3)
            dev_qi as *const () as usize,
            com_add_ref::<D3d10DeviceInner> as *const () as usize,
            com_release::<D3d10DeviceInner> as *const () as usize,
            // ID3D10Device (3..98)
            dev_vs_set_cbs as *const () as usize,                    // 3
            dev_ps_set_srvs as *const () as usize,                   // 4
            dev_ps_set_shader as *const () as usize,                 // 5
            dev_ps_set_samplers as *const () as usize,               // 6
            dev_vs_set_shader as *const () as usize,                 // 7
            dev_draw_indexed as *const () as usize,                  // 8
            dev_draw as *const () as usize,                          // 9
            dev_ps_set_cbs as *const () as usize,                    // 10
            dev_ia_set_input_layout as *const () as usize,           // 11
            dev_ia_set_vertex_buffers as *const () as usize,         // 12
            dev_ia_set_index_buffer as *const () as usize,           // 13
            dev_draw_indexed_instanced as *const () as usize,        // 14
            dev_draw_instanced as *const () as usize,                // 15
            dev_gs_set_cbs as *const () as usize,                    // 16
            dev_gs_set_shader as *const () as usize,                 // 17
            dev_ia_set_primitive_topology as *const () as usize,     // 18
            dev_vs_set_srvs as *const () as usize,                   // 19
            dev_vs_set_samplers as *const () as usize,               // 20
            dev_set_predication as *const () as usize,               // 21
            dev_gs_set_srvs as *const () as usize,                   // 22
            dev_gs_set_samplers as *const () as usize,               // 23
            dev_om_set_render_targets as *const () as usize,         // 24
            dev_om_set_blend_state as *const () as usize,            // 25
            dev_om_set_depth_stencil_state as *const () as usize,    // 26
            dev_so_set_targets as *const () as usize,                // 27
            dev_draw_auto as *const () as usize,                     // 28
            dev_rs_set_state as *const () as usize,                  // 29
            dev_rs_set_viewports as *const () as usize,              // 30
            dev_rs_set_scissor_rects as *const () as usize,          // 31
            dev_copy_subresource_region as *const () as usize,       // 32
            dev_copy_resource as *const () as usize,                 // 33
            dev_update_subresource as *const () as usize,            // 34
            dev_clear_rtv as *const () as usize,                     // 35
            crate::bridge_entry!(dev_clear_dsv_impl) as usize,       // 36 (by-value f32!)
            dev_generate_mips as *const () as usize,                 // 37
            dev_resolve_subresource as *const () as usize,           // 38
            dev_vs_get_cbs as *const () as usize,                    // 39
            dev_ps_get_srvs as *const () as usize,                   // 40
            dev_ps_get_shader as *const () as usize,                 // 41
            dev_ps_get_samplers as *const () as usize,               // 42
            dev_vs_get_shader as *const () as usize,                 // 43
            dev_ps_get_cbs as *const () as usize,                    // 44
            dev_ia_get_input_layout as *const () as usize,           // 45
            dev_ia_get_vertex_buffers as *const () as usize,         // 46
            dev_ia_get_index_buffer as *const () as usize,           // 47
            dev_gs_get_cbs as *const () as usize,                    // 48
            dev_gs_get_shader as *const () as usize,                 // 49
            dev_ia_get_primitive_topology as *const () as usize,     // 50
            dev_vs_get_srvs as *const () as usize,                   // 51
            dev_vs_get_samplers as *const () as usize,               // 52
            dev_get_predication as *const () as usize,               // 53
            dev_gs_get_srvs as *const () as usize,                   // 54
            dev_gs_get_samplers as *const () as usize,               // 55
            dev_om_get_render_targets as *const () as usize,         // 56
            dev_om_get_blend_state as *const () as usize,            // 57
            dev_om_get_depth_stencil_state as *const () as usize,    // 58
            dev_so_get_targets as *const () as usize,                // 59
            dev_rs_get_state as *const () as usize,                  // 60
            dev_rs_get_viewports as *const () as usize,              // 61
            dev_rs_get_scissor_rects as *const () as usize,          // 62
            dev_get_device_removed_reason as *const () as usize,     // 63
            dev_set_exception_mode as *const () as usize,            // 64
            dev_get_exception_mode as *const () as usize,            // 65
            dev_get_private_data as *const () as usize,              // 66
            dev_set_private_data as *const () as usize,              // 67
            dev_set_private_data_interface as *const () as usize,    // 68
            dev_clear_state as *const () as usize,                   // 69
            dev_flush as *const () as usize,                         // 70
            dev_create_buffer as *const () as usize,                 // 71
            dev_create_tex1d as *const () as usize,                  // 72
            dev_create_tex2d as *const () as usize,                  // 73
            dev_create_tex3d as *const () as usize,                  // 74
            dev_create_srv as *const () as usize,                    // 75
            dev_create_rtv as *const () as usize,                    // 76
            dev_create_dsv as *const () as usize,                    // 77
            dev_create_input_layout as *const () as usize,           // 78
            dev_create_vs as *const () as usize,                     // 79
            dev_create_gs as *const () as usize,                     // 80
            dev_create_gs_with_so as *const () as usize,             // 81
            dev_create_ps as *const () as usize,                     // 82
            dev_create_blend_state as *const () as usize,            // 83
            dev_create_dss as *const () as usize,                    // 84
            dev_create_rs as *const () as usize,                     // 85
            dev_create_sampler as *const () as usize,                // 86
            dev_create_query as *const () as usize,                  // 87
            dev_create_predicate as *const () as usize,              // 88
            dev_create_counter as *const () as usize,                // 89
            dev_check_format_support as *const () as usize,          // 90
            dev_check_msaa_quality as *const () as usize,            // 91
            dev_check_counter_info as *const () as usize,            // 92
            dev_check_counter as *const () as usize,                 // 93
            dev_get_creation_flags as *const () as usize,            // 94
            dev_open_shared_resource as *const () as usize,          // 95
            dev_set_text_filter_size as *const () as usize,          // 96
            dev_get_text_filter_size as *const () as usize,          // 97
            // ID3D10Device1 (98..101)
            dev_create_srv as *const () as usize,                    // 98 CreateShaderResourceView1
            dev_create_blend_state1 as *const () as usize,           // 99 CreateBlendState1
            dev_get_feature_level as *const () as usize,             // 100 GetFeatureLevel
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal shared creation helper for d3d10core, d3d10, d3d10_1
// ---------------------------------------------------------------------------

pub(crate) fn is_valid_d3d10_feature_level(fl: u32) -> bool {
    matches!(
        fl,
        D3D_FEATURE_LEVEL_9_1
            | D3D_FEATURE_LEVEL_9_2
            | D3D_FEATURE_LEVEL_9_3
            | D3D_FEATURE_LEVEL_10_0
            | D3D_FEATURE_LEVEL_10_1
    )
}

pub(crate) unsafe fn create_d3d10_device_core(
    factory: *mut c_void,
    adapter: *mut c_void,
    flags: u32,
    feature_level: u32,
    out_device: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_device);
    if out_device.is_null() {
        return E_INVALIDARG;
    }
    let fl = if feature_level == 0 {
        D3D_FEATURE_LEVEL_10_0
    } else if is_valid_d3d10_feature_level(feature_level) {
        feature_level
    } else {
        return E_INVALIDARG;
    };

    let retained_adapter = if !adapter.is_null() {
        com_call_add_ref(adapter);
        adapter
    } else {
        let mut owned_fac = factory;
        let mut release_fac = false;
        if owned_fac.is_null() {
            let mut f: *mut c_void = std::ptr::null_mut();
            if CreateDXGIFactory(&IID_IDXGIFactory, &mut f) == S_OK && !f.is_null() {
                owned_fac = f;
                release_fac = true;
            }
        }
        let mut ad: *mut c_void = std::ptr::null_mut();
        if !owned_fac.is_null() {
            // IDXGIFactory::EnumAdapters is slot 7
            let _ = crate::com::com_call_slot(
                owned_fac,
                7,
                0,
                &mut ad as *mut *mut c_void as u64,
                0,
            );
            if release_fac {
                com_call_release(owned_fac);
            }
        }
        ad
    };

    let dev = ComObj::new(
        d3d10_device_vtbl(),
        D3d10DeviceInner {
            feature_level: fl,
            creation_flags: flags,
            exception_mode: AtomicU32::new(0),
            removed_reason: AtomicI32::new(S_OK),
            max_frame_latency: AtomicU32::new(3),
            gpu_thread_priority: AtomicI32::new(0),
            multithread_protected: AtomicBool::new(false),
            multithread_lock: (Mutex::new(None), Condvar::new()),
            adapter: Mutex::new(retained_adapter),
            private: Mutex::new(PrivateData::default()),
            state: Mutex::new(DevicePipelineState::default()),
        },
    );
    std::ptr::write_unaligned(out_device, dev as *mut c_void);
    S_OK
}

pub(crate) unsafe fn create_d3d10_device_and_swapchain(
    adapter: *mut c_void,
    driver_type: u32,
    swrast: *mut c_void,
    flags: u32,
    feature_level: u32,
    swapchain_desc: *const SwapChainDesc,
    out_swapchain: *mut *mut c_void,
    out_device: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_swapchain);
    write_null_out(out_device);

    if driver_type == D3D10_DRIVER_TYPE_SOFTWARE && adapter.is_null() && swrast.is_null() {
        return E_FAIL;
    }
    if !matches!(
        driver_type,
        D3D10_DRIVER_TYPE_HARDWARE
            | D3D10_DRIVER_TYPE_REFERENCE
            | D3D10_DRIVER_TYPE_NULL
            | D3D10_DRIVER_TYPE_SOFTWARE
            | D3D10_DRIVER_TYPE_WARP
    ) {
        return E_INVALIDARG;
    }
    if !out_swapchain.is_null() && swapchain_desc.is_null() {
        return E_INVALIDARG;
    }
    if out_device.is_null() && out_swapchain.is_null() {
        return E_INVALIDARG;
    }

    let mut fac: *mut c_void = std::ptr::null_mut();
    let _ = CreateDXGIFactory(&IID_IDXGIFactory, &mut fac);

    let mut dev_ptr: *mut c_void = std::ptr::null_mut();
    let hr = create_d3d10_device_core(fac, adapter, flags, feature_level, &mut dev_ptr);
    if hr != S_OK {
        if !fac.is_null() {
            com_call_release(fac);
        }
        return hr;
    }

    if !out_swapchain.is_null() {
        let d = std::ptr::read_unaligned(swapchain_desc);
        let dev = dev_ptr as PDevice;
        let bb = make_backbuffer(dev, &d);
        ComObj::add_ref(dev);
        if !fac.is_null() {
            com_call_add_ref(fac);
        }
        let sc = ComObj::new(
            swapchain_vtbl(),
            D3d10SwapChain {
                device: dev,
                factory: fac,
                desc: Mutex::new(d),
                backbuffer: Mutex::new(bb),
                fullscreen: AtomicBool::new(d.windowed == FALSE),
                present_count: AtomicU32::new(0),
                private: Mutex::new(PrivateData::default()),
            },
        );
        std::ptr::write_unaligned(out_swapchain, sc as *mut c_void);
    }

    if !fac.is_null() {
        com_call_release(fac);
    }

    if !out_device.is_null() {
        std::ptr::write_unaligned(out_device, dev_ptr);
    } else {
        com_call_release(dev_ptr);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d10core.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn D3D10CoreCreateDevice(
    factory: *mut c_void,
    adapter: *mut c_void,
    flags: u32,
    feature_level: u32,
    out_device: *mut *mut c_void,
) -> HRESULT {
    create_d3d10_device_core(factory, adapter, flags, feature_level, out_device)
}

pub unsafe extern "win64" fn D3D10CoreRegisterLayers() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3D10CoreGetSupportedVersions(
    _adapter: *mut c_void,
    num_versions: *mut u32,
    versions: *mut u64,
) -> HRESULT {
    if num_versions.is_null() {
        return E_INVALIDARG;
    }
    let cap = std::ptr::read_unaligned(num_versions);
    if versions.is_null() {
        std::ptr::write_unaligned(num_versions, 1);
        return S_OK;
    }
    if cap == 0 {
        std::ptr::write_unaligned(num_versions, 1);
        return E_INVALIDARG;
    }
    // Report D3D10.1 DDI version / WDDM UMD version.
    std::ptr::write_unaligned(versions, UMD_DRIVER_VERSION);
    std::ptr::write_unaligned(num_versions, 1);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3d10core_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d10core.dll"))
            .expect("d3d10core.dll missing from misc::dlls()");
        for name in [
            "D3D10CoreCreateDevice",
            "D3D10CoreGetSupportedVersions",
            "D3D10CoreRegisterLayers",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d10core.dll missing export {name}"
            );
        }
    }

    #[test]
    fn core_device_resources_state_and_qi() {
        unsafe {
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CoreCreateDevice(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0x20,
                    D3D_FEATURE_LEVEL_10_1,
                    &mut dev,
                ),
                S_OK
            );
            assert!(!dev.is_null());

            let vt = *(dev as *const *const usize);
            // GetFeatureLevel (slot 100) & GetCreationFlags (slot 94)
            let get_fl: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vt.add(100));
            let get_flags: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vt.add(94));
            assert_eq!(get_fl(dev), D3D_FEATURE_LEVEL_10_1);
            assert_eq!(get_flags(dev), 0x20);

            // QI IDXGIDevice1 & ID3D10Multithread
            let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev, &IID_IDXGIDevice1, &mut dxgi_dev), S_OK);
            assert!(!dxgi_dev.is_null());
            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev, &IID_ID3D10Multithread, &mut mt), S_OK);
            assert!(!mt.is_null());
            assert_eq!(com_call_release(mt), 0);
            assert_eq!(com_call_release(dxgi_dev), 0);

            // CreateBuffer (slot 71), Map/Unmap, VSSetConstantBuffers / VSGetConstantBuffers
            let create_buf: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D10_BUFFER_DESC,
                *const D3D10_SUBRESOURCE_DATA,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vt.add(71));
            let init_bytes = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
            let bdesc = D3D10_BUFFER_DESC {
                byte_width: 8,
                usage: 0,
                bind_flags: 4,
                cpu_access_flags: 0x30000,
                misc_flags: 0,
            };
            let sdata = D3D10_SUBRESOURCE_DATA {
                sys_mem: init_bytes.as_ptr() as *const c_void,
                sys_mem_pitch: 8,
                sys_mem_slice_pitch: 0,
            };
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_buf(dev, &bdesc, &sdata, &mut buf), S_OK);
            assert!(!buf.is_null());

            let bvt = *(buf as *const *const usize);
            let bmap: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*bvt.add(10));
            let bunmap: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(*bvt.add(11));
            let mut mapped: *mut c_void = std::ptr::null_mut();
            assert_eq!(bmap(buf, 1, 0, &mut mapped), S_OK);
            assert_eq!(std::slice::from_raw_parts(mapped as *const u8, 8), &init_bytes);
            bunmap(buf);

            let vs_set_cb: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
                std::mem::transmute(*vt.add(3));
            let vs_get_cb: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut c_void) =
                std::mem::transmute(*vt.add(39));
            vs_set_cb(dev, 0, 1, &buf);
            let mut got: *mut c_void = std::ptr::null_mut();
            vs_get_cb(dev, 0, 1, &mut got);
            assert_eq!(got, buf);
            com_call_release(got);
            com_call_release(buf);

            // ClearState (slot 69)
            let clear_state: unsafe extern "win64" fn(*mut c_void) =
                std::mem::transmute(*vt.add(69));
            clear_state(dev);
            vs_get_cb(dev, 0, 1, &mut got);
            assert!(got.is_null());

            assert_eq!(com_call_release(dev), 0);

            // Supported versions & register layers
            let mut n = 0u32;
            assert_eq!(
                D3D10CoreGetSupportedVersions(std::ptr::null_mut(), &mut n, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(n, 1);
            let mut ver = 0u64;
            assert_eq!(
                D3D10CoreGetSupportedVersions(std::ptr::null_mut(), &mut n, &mut ver),
                S_OK
            );
            assert_eq!(ver, UMD_DRIVER_VERSION);
            assert_eq!(D3D10CoreRegisterLayers(), E_NOTIMPL);
        }
    }
}
