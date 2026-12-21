// Ported from Wine 11.23 dlls/d3d9/ (LGPL-2.1-or-later)
//! d3d9.dll: Direct3D 9 / 9Ex / 9On12 COM runtime (`Direct3DCreate9`,
//! `Direct3DCreate9Ex`, `Direct3DCreate9On12`, `Direct3DShaderValidatorCreate9`,
//! `D3DPERF_*`, `DebugSetMute`, `DebugSetLevel`) with full `IDirect3D9[Ex]`
//! adapter/display-mode/`D3DCAPS9` enumeration and `IDirect3DDevice9[Ex]`
//! device/resource/surface/texture/buffer/shader/stateblock/query/swapchain
//! COM objects backed by `dxgi::adapter`, `d3d12::mtl`, and `macos::display`.

mod device;
pub(super) mod sm13;

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, write_null_out,
    ComObj, Guid,
};
use crate::d3d12::mtl;
use crate::dxgi::adapter::{
    adapter_luid, REVISION_APPLE, SUBSYS_APPLE, UMD_DRIVER_VERSION, VENDOR_APPLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (<d3d9.h>, <d3d9types.h>, <d3d9caps.h>)
// ---------------------------------------------------------------------------

pub const IID_IDirect3D9: Guid = guid("81bdcbca-64d4-426d-ae8d-ad0147f4275c");
pub const IID_IDirect3D9Ex: Guid = guid("02177241-69fc-400c-8ff1-93a44df6861d");
pub const IID_IDirect3DDevice9: Guid = guid("d0223b96-bf7a-43fd-92bd-a43b0d82b9eb");
pub const IID_IDirect3DDevice9Ex: Guid = guid("b18b10ce-2649-405a-870f-95f777d4313a");
pub const IID_IDirect3DResource9: Guid = guid("05eec05d-8f7d-4362-b999-d1baf357c704");
pub const IID_IDirect3DVertexBuffer9: Guid = guid("b64bb1b5-fd70-4df6-bf91-19d0a12455e3");
pub const IID_IDirect3DVolume9: Guid = guid("24f416e6-1f67-4aa7-b88e-d33f6f3128a1");
pub const IID_IDirect3DSwapChain9: Guid = guid("794950f2-adfc-458a-905e-10a10b0b503b");
pub const IID_IDirect3DSwapChain9Ex: Guid = guid("91886caf-1c3d-4d2e-a0ab-3e4c7d8d3303");
pub const IID_IDirect3DSurface9: Guid = guid("0cfbaf3a-9ff6-429a-99b3-a2796af8b89b");
pub const IID_IDirect3DIndexBuffer9: Guid = guid("7c9dd65e-d3f7-4529-acee-785830acde35");
pub const IID_IDirect3DBaseTexture9: Guid = guid("580ca87e-1d3c-4d54-991d-b7d3e3c298ce");
pub const IID_IDirect3DTexture9: Guid = guid("85c31227-3de5-4f00-9b3a-f11ac38c18b5");
pub const IID_IDirect3DCubeTexture9: Guid = guid("fff32f81-d953-473a-9223-93d652aba93f");
pub const IID_IDirect3DVolumeTexture9: Guid = guid("2518526c-e789-4111-a7b9-47ef328d13e6");
pub const IID_IDirect3DVertexDeclaration9: Guid = guid("dd13c59c-36fa-4098-a8fb-c7ed39dc8546");
pub const IID_IDirect3DVertexShader9: Guid = guid("efc5557e-6265-4613-8a94-43857889eb36");
pub const IID_IDirect3DPixelShader9: Guid = guid("6d3bdbdc-5b02-4415-b852-ce5e8bccb289");
pub const IID_IDirect3DStateBlock9: Guid = guid("b07c4fe5-310d-4ba8-a23c-4f0f206f218b");
pub const IID_IDirect3DQuery9: Guid = guid("d9771460-a695-4f26-bbd3-27b840b541cc");
pub const IID_IDirect3DShaderValidator9: Guid = guid("e2b99043-90e6-49a5-8e97-c1d183e489d3");

pub const D3D_SDK_VERSION: u32 = 32;
pub const D3D_OK: HRESULT = 0;
pub const D3DERR_NOTFOUND: HRESULT = 0x8876_0866u32 as i32;
pub const D3DERR_MOREDATA: HRESULT = 0x8876_0867u32 as i32;
pub const D3DERR_NOTAVAILABLE: HRESULT = 0x8876_086Au32 as i32;
pub const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as i32;

pub const D3DFMT_A8R8G8B8: u32 = 21;
pub const D3DFMT_X8R8G8B8: u32 = 22;
pub const D3DFMT_R5G6B5: u32 = 23;
pub const D3DFMT_A2R10G10B10: u32 = 35;
pub const D3DFMT_D24S8: u32 = 75;
pub const D3DFMT_D24X8: u32 = 77;
pub const D3DFMT_D16: u32 = 80;
pub const D3DFMT_D32F_LOCKABLE: u32 = 82;
pub const D3DFMT_VERTEXDATA: u32 = 100;

pub const D3DRTYPE_SURFACE: u32 = 1;
pub const D3DRTYPE_VOLUME: u32 = 2;
pub const D3DRTYPE_TEXTURE: u32 = 3;
pub const D3DRTYPE_VOLUMETEXTURE: u32 = 4;
pub const D3DRTYPE_CUBETEXTURE: u32 = 5;
pub const D3DRTYPE_VERTEXBUFFER: u32 = 6;
pub const D3DRTYPE_INDEXBUFFER: u32 = 7;

pub const D3DUSAGE_RENDERTARGET: u32 = 0x0000_0001;
pub const D3DUSAGE_DEPTHSTENCIL: u32 = 0x0000_0002;
pub const D3DPOOL_DEFAULT: u32 = 0;

pub const D3DDEVTYPE_HAL: u32 = 1;
pub const D3DDEVTYPE_REF: u32 = 2;
pub const D3DDEVTYPE_SW: u32 = 3;
pub const D3DDEVTYPE_NULLREF: u32 = 4;

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (IID_IDirect3D9, "IDirect3D9"),
            (IID_IDirect3D9Ex, "IDirect3D9Ex"),
            (IID_IDirect3DDevice9, "IDirect3DDevice9"),
            (IID_IDirect3DDevice9Ex, "IDirect3DDevice9Ex"),
            (IID_IDirect3DResource9, "IDirect3DResource9"),
            (IID_IDirect3DSurface9, "IDirect3DSurface9"),
            (IID_IDirect3DTexture9, "IDirect3DTexture9"),
            (IID_IDirect3DCubeTexture9, "IDirect3DCubeTexture9"),
            (IID_IDirect3DVolumeTexture9, "IDirect3DVolumeTexture9"),
            (IID_IDirect3DVolume9, "IDirect3DVolume9"),
            (IID_IDirect3DVertexBuffer9, "IDirect3DVertexBuffer9"),
            (IID_IDirect3DIndexBuffer9, "IDirect3DIndexBuffer9"),
            (IID_IDirect3DVertexDeclaration9, "IDirect3DVertexDeclaration9"),
            (IID_IDirect3DVertexShader9, "IDirect3DVertexShader9"),
            (IID_IDirect3DPixelShader9, "IDirect3DPixelShader9"),
            (IID_IDirect3DStateBlock9, "IDirect3DStateBlock9"),
            (IID_IDirect3DQuery9, "IDirect3DQuery9"),
            (IID_IDirect3DSwapChain9, "IDirect3DSwapChain9"),
            (IID_IDirect3DSwapChain9Ex, "IDirect3DSwapChain9Ex"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// Exact Win64 ABI Structs (<d3d9types.h>, <d3d9caps.h>)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DADAPTER_IDENTIFIER9 {
    pub driver: [u8; 512],
    pub description: [u8; 512],
    pub device_name: [u8; 32],
    pub driver_version: i64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub sub_sys_id: u32,
    pub revision: u32,
    pub device_identifier: Guid,
    pub whql_level: u32,
}
const _: () = assert!(std::mem::size_of::<D3DADAPTER_IDENTIFIER9>() == 1104);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3DDISPLAYMODE {
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub format: u32,
}
const _: () = assert!(std::mem::size_of::<D3DDISPLAYMODE>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3DDISPLAYMODEEX {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_rate: u32,
    pub format: u32,
    pub scan_line_ordering: u32,
}
const _: () = assert!(std::mem::size_of::<D3DDISPLAYMODEEX>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DDISPLAYMODEFILTER {
    pub size: u32,
    pub format: u32,
    pub scan_line_ordering: u32,
}
const _: () = assert!(std::mem::size_of::<D3DDISPLAYMODEFILTER>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DPRESENT_PARAMETERS {
    pub back_buffer_width: u32,
    pub back_buffer_height: u32,
    pub back_buffer_format: u32,
    pub back_buffer_count: u32,
    pub multi_sample_type: u32,
    pub multi_sample_quality: u32,
    pub swap_effect: u32,
    pub device_window: HWND,
    pub windowed: BOOL,
    pub enable_auto_depth_stencil: BOOL,
    pub auto_depth_stencil_format: u32,
    pub flags: u32,
    pub full_screen_refresh_rate_in_hz: u32,
    pub presentation_interval: u32,
}
const _: () = assert!(std::mem::size_of::<D3DPRESENT_PARAMETERS>() == 64);

impl Default for D3DPRESENT_PARAMETERS {
    fn default() -> Self {
        Self {
            back_buffer_width: 0,
            back_buffer_height: 0,
            back_buffer_format: D3DFMT_X8R8G8B8,
            back_buffer_count: 1,
            multi_sample_type: 0,
            multi_sample_quality: 0,
            swap_effect: 1,
            device_window: std::ptr::null_mut(),
            windowed: TRUE,
            enable_auto_depth_stencil: FALSE,
            auto_depth_stencil_format: 0,
            flags: 0,
            full_screen_refresh_rate_in_hz: 0,
            presentation_interval: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DDEVICE_CREATION_PARAMETERS {
    pub adapter_ordinal: u32,
    pub device_type: u32,
    pub focus_window: HWND,
    pub behavior_flags: u32,
}
const _: () = assert!(std::mem::size_of::<D3DDEVICE_CREATION_PARAMETERS>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DVIEWPORT9 {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub min_z: f32,
    pub max_z: f32,
}
const _: () = assert!(std::mem::size_of::<D3DVIEWPORT9>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct D3DMATRIX {
    pub m: [[f32; 4]; 4],
}
const _: () = assert!(std::mem::size_of::<D3DMATRIX>() == 64);

impl D3DMATRIX {
    pub fn identity() -> Self {
        Self {
            m: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DCOLORVALUE {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DVECTOR {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DMATERIAL9 {
    pub diffuse: D3DCOLORVALUE,
    pub ambient: D3DCOLORVALUE,
    pub specular: D3DCOLORVALUE,
    pub emissive: D3DCOLORVALUE,
    pub power: f32,
}
const _: () = assert!(std::mem::size_of::<D3DMATERIAL9>() == 68);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DLIGHT9 {
    pub light_type: u32,
    pub diffuse: D3DCOLORVALUE,
    pub specular: D3DCOLORVALUE,
    pub ambient: D3DCOLORVALUE,
    pub position: D3DVECTOR,
    pub direction: D3DVECTOR,
    pub range: f32,
    pub falloff: f32,
    pub attenuation0: f32,
    pub attenuation1: f32,
    pub attenuation2: f32,
    pub theta: f32,
    pub phi: f32,
}
const _: () = assert!(std::mem::size_of::<D3DLIGHT9>() == 104);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DSURFACE_DESC {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub multi_sample_type: u32,
    pub multi_sample_quality: u32,
    pub width: u32,
    pub height: u32,
}
const _: () = assert!(std::mem::size_of::<D3DSURFACE_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DVOLUME_DESC {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}
const _: () = assert!(std::mem::size_of::<D3DVOLUME_DESC>() == 28);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DVERTEXBUFFER_DESC {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub size: u32,
    pub fvf: u32,
}
const _: () = assert!(std::mem::size_of::<D3DVERTEXBUFFER_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DINDEXBUFFER_DESC {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub size: u32,
}
const _: () = assert!(std::mem::size_of::<D3DINDEXBUFFER_DESC>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DLOCKED_RECT {
    pub pitch: i32,
    pub bits: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<D3DLOCKED_RECT>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DLOCKED_BOX {
    pub row_pitch: i32,
    pub slice_pitch: i32,
    pub bits: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<D3DLOCKED_BOX>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DRASTER_STATUS {
    pub in_vblank: BOOL,
    pub scan_line: u32,
}
const _: () = assert!(std::mem::size_of::<D3DRASTER_STATUS>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3DVERTEXELEMENT9 {
    pub stream: u16,
    pub offset: u16,
    pub elem_type: u8,
    pub method: u8,
    pub usage: u8,
    pub usage_index: u8,
}
const _: () = assert!(std::mem::size_of::<D3DVERTEXELEMENT9>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DGAMMARAMP {
    pub red: [u16; 256],
    pub green: [u16; 256],
    pub blue: [u16; 256],
}
const _: () = assert!(std::mem::size_of::<D3DGAMMARAMP>() == 1536);

impl Default for D3DGAMMARAMP {
    fn default() -> Self {
        Self {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DVSHADERCAPS2_0 {
    pub caps: u32,
    pub dynamic_flow_control_depth: i32,
    pub num_temps: i32,
    pub static_flow_control_depth: i32,
}
const _: () = assert!(std::mem::size_of::<D3DVSHADERCAPS2_0>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DPSHADERCAPS2_0 {
    pub caps: u32,
    pub dynamic_flow_control_depth: i32,
    pub num_temps: i32,
    pub static_flow_control_depth: i32,
    pub num_instruction_slots: i32,
}
const _: () = assert!(std::mem::size_of::<D3DPSHADERCAPS2_0>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DCAPS9 {
    pub device_type: u32,
    pub adapter_ordinal: u32,
    pub caps: u32,
    pub caps2: u32,
    pub caps3: u32,
    pub presentation_intervals: u32,
    pub cursor_caps: u32,
    pub dev_caps: u32,
    pub primitive_misc_caps: u32,
    pub raster_caps: u32,
    pub zcmp_caps: u32,
    pub src_blend_caps: u32,
    pub dest_blend_caps: u32,
    pub alpha_cmp_caps: u32,
    pub shade_caps: u32,
    pub texture_caps: u32,
    pub texture_filter_caps: u32,
    pub cube_texture_filter_caps: u32,
    pub volume_texture_filter_caps: u32,
    pub texture_address_caps: u32,
    pub volume_texture_address_caps: u32,
    pub line_caps: u32,
    pub max_texture_width: u32,
    pub max_texture_height: u32,
    pub max_volume_extent: u32,
    pub max_texture_repeat: u32,
    pub max_texture_aspect_ratio: u32,
    pub max_anisotropy: u32,
    pub max_vertex_w: f32,
    pub guard_band_left: f32,
    pub guard_band_top: f32,
    pub guard_band_right: f32,
    pub guard_band_bottom: f32,
    pub extents_adjust: f32,
    pub stencil_caps: u32,
    pub fvf_caps: u32,
    pub texture_op_caps: u32,
    pub max_texture_blend_stages: u32,
    pub max_simultaneous_textures: u32,
    pub vertex_processing_caps: u32,
    pub max_active_lights: u32,
    pub max_user_clip_planes: u32,
    pub max_vertex_blend_matrices: u32,
    pub max_vertex_blend_matrix_index: u32,
    pub max_point_size: f32,
    pub max_primitive_count: u32,
    pub max_vertex_index: u32,
    pub max_streams: u32,
    pub max_stream_stride: u32,
    pub vertex_shader_version: u32,
    pub max_vertex_shader_const: u32,
    pub pixel_shader_version: u32,
    pub pixel_shader_1x_max_value: f32,
    pub dev_caps2: u32,
    pub max_npatch_tessellation_level: f32,
    pub reserved5: u32,
    pub master_adapter_ordinal: u32,
    pub adapter_ordinal_in_group: u32,
    pub number_of_adapters_in_group: u32,
    pub decl_types: u32,
    pub num_simultaneous_rts: u32,
    pub stretch_rect_filter_caps: u32,
    pub vs20_caps: D3DVSHADERCAPS2_0,
    pub ps20_caps: D3DPSHADERCAPS2_0,
    pub vertex_texture_filter_caps: u32,
    pub max_vshader_instructions_executed: u32,
    pub max_pshader_instructions_executed: u32,
    pub max_vertex_shader_30_instruction_slots: u32,
    pub max_pixel_shader_30_instruction_slots: u32,
}
const _: () = assert!(std::mem::size_of::<D3DCAPS9>() == 304);

// ---------------------------------------------------------------------------
// Host Adapter, Display Mode & Caps Helpers
// ---------------------------------------------------------------------------

pub(crate) fn adapter_count() -> u32 {
    crate::macos::display::monitors().len().max(1) as u32
}

pub(crate) fn current_display_mode(adapter: u32) -> D3DDISPLAYMODE {
    let ms = crate::macos::display::monitors();
    let m = ms.get(adapter as usize).or_else(|| ms.first());
    match m {
        Some(mon) => D3DDISPLAYMODE {
            width: mon.rect.width().max(640) as u32,
            height: mon.rect.height().max(480) as u32,
            refresh_rate: mon.refresh_hz.max(60),
            format: D3DFMT_X8R8G8B8,
        },
        None => D3DDISPLAYMODE {
            width: 1920,
            height: 1080,
            refresh_rate: 60,
            format: D3DFMT_X8R8G8B8,
        },
    }
}

pub(crate) fn adapter_modes_for_format(adapter: u32, format: u32) -> Vec<D3DDISPLAYMODE> {
    if !matches!(
        format,
        D3DFMT_X8R8G8B8 | D3DFMT_A8R8G8B8 | D3DFMT_R5G6B5 | D3DFMT_A2R10G10B10
    ) {
        return Vec::new();
    }
    let cur = current_display_mode(adapter);
    let hz = cur.refresh_rate;
    let mut modes = vec![D3DDISPLAYMODE {
        width: cur.width,
        height: cur.height,
        refresh_rate: hz,
        format,
    }];
    for (w, h) in [
        (1920, 1080),
        (1600, 900),
        (1280, 720),
        (1024, 768),
        (800, 600),
        (640, 480),
    ] {
        if w <= cur.width && h <= cur.height && (w != cur.width || h != cur.height) {
            modes.push(D3DDISPLAYMODE {
                width: w,
                height: h,
                refresh_rate: hz,
                format,
            });
        }
    }
    modes
}

pub(crate) fn build_d3dcaps9(adapter: u32, dev_type: u32) -> D3DCAPS9 {
    D3DCAPS9 {
        device_type: dev_type,
        adapter_ordinal: adapter,
        caps: 0x0002_0000, // D3DCAPS_READ_SCANLINE
        caps2: 0x2002_0000 | 0x4000_0000 | 0x0008_0000, // FULLSCREENGAMMA | DYNAMICTEXTURES | CANAUTOGENMIPMAP
        caps3: 0x0000_0180 | 0x0000_0020, // ALPHA_FULLSCREEN_FLIP_OR_DISCARD | COPY_TO_VIDMEM | COPY_TO_SYSTEMMEM
        presentation_intervals: 0x8000_000F, // IMMEDIATE | ONE..FOUR
        cursor_caps: 1, // D3DCURSORCAPS_COLOR
        dev_caps: 0x001B_BEF0, // HWTRANSFORMANDLIGHT | PUREDEVICE | DRAWPRIMITIVES2 | DRAWPRIMITIVES2EX | TLVERTEXSYSTEMMEMORY | TEXTUREVIDEOMEMORY
        primitive_misc_caps: 0x003F_CFF2,
        raster_caps: 0x0773_6191,
        zcmp_caps: 0xFF,
        src_blend_caps: 0x3FFF,
        dest_blend_caps: 0x3FFF,
        alpha_cmp_caps: 0xFF,
        shade_caps: 0x0008_4208,
        texture_caps: 0x0001_EC45,
        texture_filter_caps: 0x0303_0700,
        cube_texture_filter_caps: 0x0303_0700,
        volume_texture_filter_caps: 0x0303_0700,
        texture_address_caps: 0x3F,
        volume_texture_address_caps: 0x3F,
        line_caps: 0x1F,
        max_texture_width: 16384,
        max_texture_height: 16384,
        max_volume_extent: 2048,
        max_texture_repeat: 8192,
        max_texture_aspect_ratio: 16384,
        max_anisotropy: 16,
        max_vertex_w: 1.0e10,
        guard_band_left: -8192.0,
        guard_band_top: -8192.0,
        guard_band_right: 8192.0,
        guard_band_bottom: 8192.0,
        extents_adjust: 0.0,
        stencil_caps: 0x1FF,
        fvf_caps: 0x0018_0008,
        texture_op_caps: 0x03FF_FFFF,
        max_texture_blend_stages: 8,
        max_simultaneous_textures: 8,
        vertex_processing_caps: 0x17B,
        max_active_lights: 8,
        max_user_clip_planes: 6,
        max_vertex_blend_matrices: 4,
        max_vertex_blend_matrix_index: 255,
        max_point_size: 256.0,
        max_primitive_count: 0x00FF_FFFF,
        max_vertex_index: 0x00FF_FFFF,
        max_streams: 16,
        max_stream_stride: 255,
        vertex_shader_version: 0xFFFE_0300, // vs_3_0
        max_vertex_shader_const: 256,
        pixel_shader_version: 0xFFFF_0300, // ps_3_0
        pixel_shader_1x_max_value: 65504.0,
        dev_caps2: 0x0000_0051, // STREAMOFFSET | CAN_STRETCHRECT_FROM_TEXTURES | VERTEXELEMENTSCANSHARESTREAMOFFSET
        max_npatch_tessellation_level: 0.0,
        reserved5: 0,
        master_adapter_ordinal: adapter,
        adapter_ordinal_in_group: 0,
        number_of_adapters_in_group: 1,
        decl_types: 0x3FF,
        num_simultaneous_rts: 4,
        stretch_rect_filter_caps: 0x0300_0300,
        vs20_caps: D3DVSHADERCAPS2_0 {
            caps: 1, // PREDICATION
            dynamic_flow_control_depth: 24,
            num_temps: 32,
            static_flow_control_depth: 4,
        },
        ps20_caps: D3DPSHADERCAPS2_0 {
            caps: 0x1F,
            dynamic_flow_control_depth: 24,
            num_temps: 32,
            static_flow_control_depth: 4,
            num_instruction_slots: 512,
        },
        vertex_texture_filter_caps: 0x0303_0700,
        max_vshader_instructions_executed: 65535,
        max_pshader_instructions_executed: 65535,
        max_vertex_shader_30_instruction_slots: 4096,
        max_pixel_shader_30_instruction_slots: 4096,
    }
}

fn copy_cstr_buf(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let n = s.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

// ---------------------------------------------------------------------------
// IDirect3D9 / IDirect3D9Ex (22 vtable slots)
// ---------------------------------------------------------------------------

struct D3d9Obj {
    is_ex: bool,
}

type PD3d9 = *mut ComObj<D3d9Obj>;

unsafe extern "win64" fn d3d9_qi(
    this: PD3d9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    if ComObj::inner(this).is_ex {
        qi_helper(this, riid, ppv, &[IID_IDirect3D9, IID_IDirect3D9Ex])
    } else {
        qi_helper(this, riid, ppv, &[IID_IDirect3D9])
    }
}

unsafe extern "win64" fn d3d9_register_sw_device(_this: PD3d9, _init_fn: *mut c_void) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_adapter_count(_this: PD3d9) -> u32 {
    adapter_count()
}

unsafe extern "win64" fn d3d9_get_adapter_identifier(
    _this: PD3d9,
    adapter: u32,
    _flags: u32,
    out: *mut D3DADAPTER_IDENTIFIER9,
) -> HRESULT {
    if out.is_null() || adapter >= adapter_count() {
        return D3DERR_INVALIDCALL;
    }
    let mtl_dev = mtl::device();
    let desc_str = mtl_dev.map(|d| d.name.as_str()).unwrap_or("Apple Silicon GPU");
    let dev_id = mtl_dev.map(|d| d.pci_device_id()).unwrap_or(0x0001);
    let mut id = D3DADAPTER_IDENTIFIER9 {
        driver: [0; 512],
        description: [0; 512],
        device_name: [0; 32],
        driver_version: UMD_DRIVER_VERSION as i64,
        vendor_id: VENDOR_APPLE,
        device_id: dev_id,
        sub_sys_id: SUBSYS_APPLE,
        revision: REVISION_APPLE,
        device_identifier: guid("d7b7106b-0001-11cf-b063-0020afc2cd35"),
        whql_level: 1,
    };
    copy_cstr_buf(&mut id.driver, "d3d9_metal.dll");
    copy_cstr_buf(&mut id.description, desc_str);
    copy_cstr_buf(&mut id.device_name, &format!("\\\\.\\DISPLAY{}", adapter + 1));
    std::ptr::write_unaligned(out, id);
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_adapter_mode_count(
    _this: PD3d9,
    adapter: u32,
    format: u32,
) -> u32 {
    if adapter >= adapter_count() {
        return 0;
    }
    adapter_modes_for_format(adapter, format).len() as u32
}

unsafe extern "win64" fn d3d9_enum_adapter_modes(
    _this: PD3d9,
    adapter: u32,
    format: u32,
    mode: u32,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if out.is_null() || adapter >= adapter_count() {
        return D3DERR_INVALIDCALL;
    }
    let modes = adapter_modes_for_format(adapter, format);
    let Some(&m) = modes.get(mode as usize) else {
        return D3DERR_INVALIDCALL;
    };
    std::ptr::write_unaligned(out, m);
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_adapter_display_mode(
    _this: PD3d9,
    adapter: u32,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if out.is_null() || adapter >= adapter_count() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, current_display_mode(adapter));
    D3D_OK
}

unsafe extern "win64" fn d3d9_check_device_type(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    adapter_fmt: u32,
    backbuffer_fmt: u32,
    _windowed: BOOL,
) -> HRESULT {
    if adapter >= adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if adapter_fmt == 0 || backbuffer_fmt == 0 {
        return D3DERR_NOTAVAILABLE;
    }
    D3D_OK
}

unsafe extern "win64" fn d3d9_check_device_format(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    adapter_fmt: u32,
    _usage: u32,
    _rtype: u32,
    check_fmt: u32,
) -> HRESULT {
    if adapter >= adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if adapter_fmt == 0 || check_fmt == 0 {
        return D3DERR_NOTAVAILABLE;
    }
    D3D_OK
}

unsafe extern "win64" fn d3d9_check_msaa(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    surface_fmt: u32,
    _windowed: BOOL,
    ms_type: u32,
    out_quality: *mut u32,
) -> HRESULT {
    if adapter >= adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if surface_fmt == 0 || ms_type > 8 {
        return D3DERR_NOTAVAILABLE;
    }
    if !out_quality.is_null() {
        std::ptr::write_unaligned(out_quality, 1);
    }
    D3D_OK
}

unsafe extern "win64" fn d3d9_check_depth_stencil_match(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    _adapter_fmt: u32,
    _rt_fmt: u32,
    ds_fmt: u32,
) -> HRESULT {
    if adapter >= adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if matches!(
        ds_fmt,
        D3DFMT_D24S8 | D3DFMT_D24X8 | D3DFMT_D16 | D3DFMT_D32F_LOCKABLE | 70 | 71 | 73 | 79
    ) {
        D3D_OK
    } else {
        D3DERR_NOTAVAILABLE
    }
}

unsafe extern "win64" fn d3d9_check_format_conversion(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    src_fmt: u32,
    dst_fmt: u32,
) -> HRESULT {
    if adapter >= adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if src_fmt == 0 || dst_fmt == 0 {
        return D3DERR_NOTAVAILABLE;
    }
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_device_caps(
    _this: PD3d9,
    adapter: u32,
    dev_type: u32,
    out: *mut D3DCAPS9,
) -> HRESULT {
    if out.is_null() || adapter >= adapter_count() {
        return D3DERR_INVALIDCALL;
    }
    if !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, build_d3dcaps9(adapter, dev_type));
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_adapter_monitor(_this: PD3d9, adapter: u32) -> HANDLE {
    let ms = crate::macos::display::monitors();
    let Some(mon) = ms.get(adapter as usize) else {
        return std::ptr::null_mut();
    };
    crate::user32::monitor::hmonitor_for_id(mon.id) as HANDLE
}

unsafe extern "win64" fn d3d9_create_device(
    this: PD3d9,
    adapter: u32,
    dev_type: u32,
    focus_window: HWND,
    behavior_flags: u32,
    pp: *mut D3DPRESENT_PARAMETERS,
    out_dev: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || adapter >= adapter_count() {
        write_null_out(out_dev);
        return D3DERR_INVALIDCALL;
    }
    device::create_device9_obj(
        this as *mut c_void,
        ComObj::inner(this).is_ex,
        adapter,
        dev_type,
        focus_window,
        behavior_flags,
        pp,
        out_dev,
    )
}

// IDirect3D9Ex slots 17..21
unsafe extern "win64" fn d3d9_get_adapter_mode_count_ex(
    _this: PD3d9,
    adapter: u32,
    filter: *const D3DDISPLAYMODEFILTER,
) -> u32 {
    if adapter >= adapter_count() || filter.is_null() {
        return 0;
    }
    let f = std::ptr::read_unaligned(filter);
    adapter_modes_for_format(adapter, f.format).len() as u32
}

unsafe extern "win64" fn d3d9_enum_adapter_modes_ex(
    _this: PD3d9,
    adapter: u32,
    filter: *const D3DDISPLAYMODEFILTER,
    mode: u32,
    out: *mut D3DDISPLAYMODEEX,
) -> HRESULT {
    if adapter >= adapter_count() || filter.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f = std::ptr::read_unaligned(filter);
    let modes = adapter_modes_for_format(adapter, f.format);
    let Some(&m) = modes.get(mode as usize) else {
        return D3DERR_INVALIDCALL;
    };
    std::ptr::write_unaligned(
        out,
        D3DDISPLAYMODEEX {
            size: std::mem::size_of::<D3DDISPLAYMODEEX>() as u32,
            width: m.width,
            height: m.height,
            refresh_rate: m.refresh_rate,
            format: m.format,
            scan_line_ordering: 1,
        },
    );
    D3D_OK
}

unsafe extern "win64" fn d3d9_get_adapter_display_mode_ex(
    _this: PD3d9,
    adapter: u32,
    out_mode: *mut D3DDISPLAYMODEEX,
    out_rot: *mut u32,
) -> HRESULT {
    if adapter >= adapter_count() || out_mode.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = current_display_mode(adapter);
    std::ptr::write_unaligned(
        out_mode,
        D3DDISPLAYMODEEX {
            size: std::mem::size_of::<D3DDISPLAYMODEEX>() as u32,
            width: m.width,
            height: m.height,
            refresh_rate: m.refresh_rate,
            format: m.format,
            scan_line_ordering: 1,
        },
    );
    if !out_rot.is_null() {
        std::ptr::write_unaligned(out_rot, 1);
    }
    D3D_OK
}

unsafe extern "win64" fn d3d9_create_device_ex(
    this: PD3d9,
    adapter: u32,
    dev_type: u32,
    focus_window: HWND,
    behavior_flags: u32,
    pp: *mut D3DPRESENT_PARAMETERS,
    _fs_mode: *mut D3DDISPLAYMODEEX,
    out_dev: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || adapter >= adapter_count() {
        write_null_out(out_dev);
        return D3DERR_INVALIDCALL;
    }
    device::create_device9_obj(
        this as *mut c_void,
        true,
        adapter,
        dev_type,
        focus_window,
        behavior_flags,
        pp,
        out_dev,
    )
}

unsafe extern "win64" fn d3d9_get_adapter_luid(
    _this: PD3d9,
    adapter: u32,
    out_luid: *mut u64,
) -> HRESULT {
    if adapter >= adapter_count() || out_luid.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out_luid, adapter_luid());
    D3D_OK
}

fn d3d9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            d3d9_qi as *const () as usize,
            com_add_ref::<D3d9Obj> as *const () as usize,
            com_release::<D3d9Obj> as *const () as usize,
            d3d9_register_sw_device as *const () as usize,
            d3d9_get_adapter_count as *const () as usize,
            d3d9_get_adapter_identifier as *const () as usize,
            d3d9_get_adapter_mode_count as *const () as usize,
            d3d9_enum_adapter_modes as *const () as usize,
            d3d9_get_adapter_display_mode as *const () as usize,
            d3d9_check_device_type as *const () as usize,
            d3d9_check_device_format as *const () as usize,
            d3d9_check_msaa as *const () as usize,
            d3d9_check_depth_stencil_match as *const () as usize,
            d3d9_check_format_conversion as *const () as usize,
            d3d9_get_device_caps as *const () as usize,
            d3d9_get_adapter_monitor as *const () as usize,
            d3d9_create_device as *const () as usize,
            d3d9_get_adapter_mode_count_ex as *const () as usize,
            d3d9_enum_adapter_modes_ex as *const () as usize,
            d3d9_get_adapter_display_mode_ex as *const () as usize,
            d3d9_create_device_ex as *const () as usize,
            d3d9_get_adapter_luid as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DShaderValidator9 (6 slots)
// ---------------------------------------------------------------------------

struct ShaderValidator9;
type PValidator9 = *mut ComObj<ShaderValidator9>;

unsafe extern "win64" fn sv9_qi(
    this: PValidator9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DShaderValidator9])
}
unsafe extern "win64" fn sv9_begin(
    _this: PValidator9,
    _cb: *mut c_void,
    _ctx: *mut c_void,
    _arg3: usize,
) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn sv9_instruction(
    _this: PValidator9,
    _file: LPCSTR,
    _line: i32,
    _inst: *const u32,
    _inst_len: u32,
) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn sv9_end(_this: PValidator9) -> HRESULT {
    S_OK
}
fn shader_validator9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sv9_qi as *const () as usize,
            com_add_ref::<ShaderValidator9> as *const () as usize,
            com_release::<ShaderValidator9> as *const () as usize,
            sv9_begin as *const () as usize,
            sv9_instruction as *const () as usize,
            sv9_end as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// D3DPERF & Debug State
// ---------------------------------------------------------------------------

static D3DPERF_EVENT_LEVEL: AtomicI32 = AtomicI32::new(0);
static D3DPERF_OPTIONS: AtomicU32 = AtomicU32::new(0);
static D3D9_DEBUG_LEVEL: AtomicI32 = AtomicI32::new(0);

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d9.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Direct3DCreate9(_sdk_version: u32) -> *mut c_void {
    register_names();
    ComObj::new(d3d9_vtbl(), D3d9Obj { is_ex: false }) as *mut c_void
}

pub unsafe extern "win64" fn Direct3DCreate9Ex(
    _sdk_version: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out);
    if out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let obj = ComObj::new(d3d9_vtbl(), D3d9Obj { is_ex: true });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}

pub unsafe extern "win64" fn Direct3DCreate9On12(
    _sdk_version: u32,
    _args: *const c_void,
    _args_count: u32,
) -> *mut c_void {
    register_names();
    ComObj::new(d3d9_vtbl(), D3d9Obj { is_ex: true }) as *mut c_void
}

pub unsafe extern "win64" fn Direct3DShaderValidatorCreate9() -> *mut c_void {
    ComObj::new(shader_validator9_vtbl(), ShaderValidator9) as *mut c_void
}

pub unsafe extern "win64" fn D3DPERF_BeginEvent(_col: u32, _name: LPCWSTR) -> i32 {
    D3DPERF_EVENT_LEVEL.fetch_add(1, Ordering::AcqRel)
}

pub unsafe extern "win64" fn D3DPERF_EndEvent() -> i32 {
    let prev = D3DPERF_EVENT_LEVEL.fetch_sub(1, Ordering::AcqRel);
    if prev <= 0 {
        D3DPERF_EVENT_LEVEL.store(0, Ordering::Release);
        0
    } else {
        prev - 1
    }
}

pub unsafe extern "win64" fn D3DPERF_GetStatus() -> u32 {
    0
}

pub unsafe extern "win64" fn D3DPERF_QueryRepeatFrame() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn D3DPERF_SetMarker(_col: u32, _name: LPCWSTR) {}

pub unsafe extern "win64" fn D3DPERF_SetOptions(options: u32) {
    D3DPERF_OPTIONS.store(options, Ordering::Release);
}

pub unsafe extern "win64" fn D3DPERF_SetRegion(_col: u32, _name: LPCWSTR) {}

pub unsafe extern "win64" fn DebugSetMute() {}

pub unsafe extern "win64" fn DebugSetLevel(level: i32) -> i32 {
    D3D9_DEBUG_LEVEL.swap(level, Ordering::AcqRel)
}

pub unsafe extern "win64" fn PSGPError(
    _ctx: *mut c_void,
    _err_id: u32,
    _arg: u32,
) -> u32 {
    0
}

pub unsafe extern "win64" fn PSGPSampleTexture(
    _ctx: *mut c_void,
    _stage: u32,
    _coords: *mut c_void,
    _out: *mut c_void,
) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn d3d9_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d9.dll"))
            .expect("d3d9.dll missing");
        for name in [
            "Direct3DCreate9",
            "Direct3DCreate9Ex",
            "Direct3DCreate9On12",
            "Direct3DShaderValidatorCreate9",
            "D3DPERF_BeginEvent",
            "D3DPERF_EndEvent",
            "D3DPERF_GetStatus",
            "D3DPERF_QueryRepeatFrame",
            "D3DPERF_SetMarker",
            "D3DPERF_SetOptions",
            "D3DPERF_SetRegion",
            "DebugSetMute",
            "DebugSetLevel",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d9.dll missing export {name}"
            );
        }
    }

    #[test]
    fn d3d9_adapter_caps_modes_and_perf_markers() {
        unsafe {
            assert_eq!(D3DPERF_GetStatus(), 0);
            assert_eq!(D3DPERF_QueryRepeatFrame(), FALSE);
            assert_eq!(D3DPERF_BeginEvent(0xFFFF_FFFF, std::ptr::null()), 0);
            assert_eq!(D3DPERF_BeginEvent(0xFFFF_FFFF, std::ptr::null()), 1);
            assert_eq!(D3DPERF_EndEvent(), 1);
            assert_eq!(D3DPERF_EndEvent(), 0);
            D3DPERF_SetOptions(1);
            DebugSetMute();
            let _ = DebugSetLevel(2);

            let d3d = Direct3DCreate9(D3D_SDK_VERSION);
            assert!(!d3d.is_null());
            let vt = *(d3d as *const *const usize);

            // GetAdapterCount (slot 4)
            let get_count: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vt.add(4));
            assert!(get_count(d3d) >= 1);

            // GetAdapterIdentifier (slot 5)
            let get_id: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                *mut D3DADAPTER_IDENTIFIER9,
            ) -> HRESULT = std::mem::transmute(*vt.add(5));
            let mut ident: D3DADAPTER_IDENTIFIER9 = std::mem::zeroed();
            assert_eq!(get_id(d3d, 0, 0, &mut ident), D3D_OK);
            assert_eq!(ident.vendor_id, VENDOR_APPLE);

            // GetAdapterModeCount (slot 6) & EnumAdapterModes (slot 7)
            let get_mc: unsafe extern "win64" fn(*mut c_void, u32, u32) -> u32 =
                std::mem::transmute(*vt.add(6));
            let enum_m: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                *mut D3DDISPLAYMODE,
            ) -> HRESULT = std::mem::transmute(*vt.add(7));
            let mc = get_mc(d3d, 0, D3DFMT_X8R8G8B8);
            assert!(mc >= 1);
            let mut mode = D3DDISPLAYMODE::default();
            assert_eq!(enum_m(d3d, 0, D3DFMT_X8R8G8B8, 0, &mut mode), D3D_OK);
            assert!(mode.width >= 640 && mode.height >= 480);

            // GetDeviceCaps (slot 14)
            let get_caps: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                *mut D3DCAPS9,
            ) -> HRESULT = std::mem::transmute(*vt.add(14));
            let mut caps = D3DCAPS9::default();
            assert_eq!(get_caps(d3d, 0, D3DDEVTYPE_HAL, &mut caps), D3D_OK);
            assert_eq!(caps.vertex_shader_version, 0xFFFE_0300);
            assert_eq!(caps.pixel_shader_version, 0xFFFF_0300);
            assert_eq!(caps.max_texture_width, 16384);

            assert_eq!(com_call_release(d3d), 0);
        }
    }

    #[test]
    fn d3d9ex_device_resources_state_shaders_and_queries() {
        unsafe {
            let mut d3dex: *mut c_void = std::ptr::null_mut();
            assert_eq!(Direct3DCreate9Ex(D3D_SDK_VERSION, &mut d3dex), D3D_OK);
            assert!(!d3dex.is_null());

            let vt = *(d3dex as *const *const usize);
            let create_dev_ex: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                HWND,
                u32,
                *mut D3DPRESENT_PARAMETERS,
                *mut D3DDISPLAYMODEEX,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vt.add(20));

            let mut pp = D3DPRESENT_PARAMETERS {
                back_buffer_width: 640,
                back_buffer_height: 480,
                back_buffer_format: D3DFMT_A8R8G8B8,
                back_buffer_count: 1,
                windowed: TRUE,
                enable_auto_depth_stencil: TRUE,
                auto_depth_stencil_format: D3DFMT_D24S8,
                ..Default::default()
            };
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_dev_ex(
                    d3dex,
                    0,
                    D3DDEVTYPE_HAL,
                    std::ptr::null_mut(),
                    0x40,
                    &mut pp,
                    std::ptr::null_mut(),
                    &mut dev,
                ),
                D3D_OK
            );
            assert!(!dev.is_null());

            // QI IDirect3DDevice9Ex
            let mut q: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev, &IID_IDirect3DDevice9Ex, &mut q), S_OK);
            assert_eq!(com_call_release(q), 1);

            let dvt = *(dev as *const *const usize);
            // SetViewport / GetViewport (slots 47, 48)
            let set_vp: unsafe extern "win64" fn(*mut c_void, *const D3DVIEWPORT9) -> HRESULT =
                std::mem::transmute(*dvt.add(47));
            let get_vp: unsafe extern "win64" fn(*mut c_void, *mut D3DVIEWPORT9) -> HRESULT =
                std::mem::transmute(*dvt.add(48));
            let vp_in = D3DVIEWPORT9 { x: 10, y: 20, width: 320, height: 240, min_z: 0.0, max_z: 1.0 };
            assert_eq!(set_vp(dev, &vp_in), D3D_OK);
            let mut vp_out = D3DVIEWPORT9::default();
            assert_eq!(get_vp(dev, &mut vp_out), D3D_OK);
            assert_eq!(vp_out, vp_in);

            // SetRenderState / GetRenderState (slots 57, 58)
            assert_eq!(com_call_slot(dev, 57, 7, 1, 0), D3D_OK);
            let mut rs_val = 0u32;
            assert_eq!(com_call_slot(dev, 58, 7, &mut rs_val as *mut u32 as u64, 0), D3D_OK);
            assert_eq!(rs_val, 1);

            // CreateTexture (slot 23), LockRect, UnlockRect
            let create_tex: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                u32,
                u32,
                u32,
                *mut *mut c_void,
                *mut HANDLE,
            ) -> HRESULT = std::mem::transmute(*dvt.add(23));
            let mut tex: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_tex(dev, 16, 16, 0, 0, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &mut tex, std::ptr::null_mut()),
                D3D_OK
            );
            let tvt = *(tex as *const *const usize);
            let get_levels: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*tvt.add(13));
            assert_eq!(get_levels(tex), 5); // 16 -> 8 -> 4 -> 2 -> 1
            let mut lr = D3DLOCKED_RECT { pitch: 0, bits: std::ptr::null_mut() };
            let lock_tex: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                *mut D3DLOCKED_RECT,
                *const crate::user32::RECT,
                u32,
            ) -> HRESULT = std::mem::transmute(*tvt.add(19));
            assert_eq!(lock_tex(tex, 0, &mut lr, std::ptr::null(), 0), D3D_OK);
            assert_eq!(lr.pitch, 64);
            assert!(!lr.bits.is_null());
            assert_eq!(com_call_slot(tex, 20, 0, 0, 0), D3D_OK);

            // CreateVertexBuffer (slot 26), Lock/Unlock
            let create_vb: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                u32,
                *mut *mut c_void,
                *mut HANDLE,
            ) -> HRESULT = std::mem::transmute(*dvt.add(26));
            let mut vb: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_vb(dev, 128, 0, 0x02, D3DPOOL_DEFAULT, &mut vb, std::ptr::null_mut()), D3D_OK);
            let mut vb_ptr: *mut c_void = std::ptr::null_mut();
            let vbt = *(vb as *const *const usize);
            let vb_lock: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
                u32,
            ) -> HRESULT = std::mem::transmute(*vbt.add(11));
            assert_eq!(vb_lock(vb, 0, 128, &mut vb_ptr, 0), D3D_OK);
            assert!(!vb_ptr.is_null());
            assert_eq!(com_call_slot(vb, 12, 0, 0, 0), D3D_OK);

            // CreateVertexShader (slot 91) & GetFunction
            let vs_tokens = [
                0xfffe0300u32,
                0x0200001f, 0x80000000, 0x900f0000, // dcl_position v0
                0x0200001f, 0x80000000, 0xe00f0000, // dcl_position o0
                0x02000001, 0xe00f0000, 0x90e40000, // mov o0, v0
                0xffff,
            ];
            let mut vs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dev,
                    91,
                    vs_tokens.as_ptr() as u64,
                    &mut vs as *mut *mut c_void as u64,
                    0,
                ),
                D3D_OK
            );
            let mut sz = 0u32;
            assert_eq!(com_call_slot(vs, 4, 0, &mut sz as *mut u32 as u64, 0), D3D_OK);
            assert_eq!(sz as usize, std::mem::size_of_val(&vs_tokens));

            // CreateQuery (slot 118) -> EVENT query
            let mut qry: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(dev, 118, 8, &mut qry as *mut *mut c_void as u64, 0), D3D_OK);
            assert_eq!(com_call_slot(qry, 6, 1, 0, 0), D3D_OK);
            let mut done: BOOL = FALSE;
            assert_eq!(com_call_slot(qry, 7, &mut done as *mut BOOL as u64, 4, 0), S_OK);
            assert_eq!(done, TRUE);

            // BeginScene / EndScene / Present
            assert_eq!(com_call_slot(dev, 41, 0, 0, 0), D3D_OK);
            assert_eq!(com_call_slot(dev, 42, 0, 0, 0), D3D_OK);
            assert_eq!(com_call_slot(dev, 17, 0, 0, 0), D3D_OK);

            // Release in reverse order (also test binding tex and releasing dev cleanly)
            assert_eq!(com_call_slot(dev, 65, 0, tex as u64, 0), D3D_OK);
            assert_eq!(com_call_release(qry), 0);
            assert_eq!(com_call_release(vs), 0);
            assert_eq!(com_call_release(vb), 0);
            assert_eq!(com_call_release(tex), 1); // still bound to device stage 0
            assert_eq!(com_call_release(dev), 0); // drops tex cleanly!
            assert_eq!(com_call_release(d3dex), 0);

            // Shader validator
            let sv = Direct3DShaderValidatorCreate9();
            assert!(!sv.is_null());
            assert_eq!(com_call_slot(sv, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(sv, 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_release(sv), 0);
        }
    }
}
