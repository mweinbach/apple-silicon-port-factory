// Ported from Wine 11.23 dlls/d3d8/ (LGPL-2.1-or-later)
//! d3d8.dll: Direct3D 8 COM runtime (`Direct3DCreate8`, `ValidateVertexShader`,
//! `ValidatePixelShader`, `DebugSetMute`, `D3D8GetSWInfo`) with `IDirect3D8`,
//! `IDirect3DDevice8`, `IDirect3DSurface8`, `IDirect3DVolume8`,
//! `IDirect3DTexture8`, `IDirect3DCubeTexture8`, `IDirect3DVolumeTexture8`,
//! `IDirect3DVertexBuffer8`, `IDirect3DIndexBuffer8`, and `IDirect3DSwapChain8`.

mod native;

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, name_iid, qi_helper,
    register_vtable_once, write_null_out, ComObj, Guid, PrivateData,
};
use crate::d3d12::mtl;
use crate::dxgi::adapter::{REVISION_APPLE, SUBSYS_APPLE, UMD_DRIVER_VERSION, VENDOR_APPLE};
use crate::misc::d3d9::{
    self, sm13, D3DCAPS9, D3DDEVICE_CREATION_PARAMETERS, D3DDISPLAYMODE, D3DGAMMARAMP,
    D3DINDEXBUFFER_DESC, D3DLIGHT9, D3DLOCKED_BOX, D3DLOCKED_RECT, D3DMATERIAL9, D3DMATRIX,
    D3DRASTER_STATUS, D3DVERTEXBUFFER_DESC, D3DVIEWPORT9, D3DDEVTYPE_HAL, D3DDEVTYPE_NULLREF,
    D3DERR_INVALIDCALL, D3DERR_MOREDATA, D3DERR_NOTAVAILABLE, D3DERR_NOTFOUND,
    D3DFMT_D16, D3DFMT_D24S8, D3DFMT_D24X8, D3DFMT_VERTEXDATA, D3DFMT_X8R8G8B8, D3DPOOL_DEFAULT,
    D3DRTYPE_CUBETEXTURE, D3DRTYPE_INDEXBUFFER, D3DRTYPE_SURFACE, D3DRTYPE_TEXTURE,
    D3DRTYPE_VERTEXBUFFER, D3DRTYPE_VOLUME, D3DRTYPE_VOLUMETEXTURE, D3DUSAGE_DEPTHSTENCIL,
    D3DUSAGE_RENDERTARGET, D3D_OK,
};
use crate::types::*;
use crate::user32::RECT;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (<d3d8.h>, <d3d8types.h>, <d3d8caps.h>)
// ---------------------------------------------------------------------------

pub const IID_IDirect3D8: Guid = guid("1dd9e8da-1c77-4d40-b0cf-98fefdff9512");
pub const IID_IDirect3DDevice8: Guid = guid("7385e5df-8fe8-41d5-86b6-d7b48547b6cf");
pub const IID_IDirect3DResource8: Guid = guid("1b36bb7b-09b7-410a-b445-7d1430d7b33f");
pub const IID_IDirect3DVertexBuffer8: Guid = guid("8aeeeac7-05f9-44d4-b591-000b0df1cb95");
pub const IID_IDirect3DVolume8: Guid = guid("bd7349f5-14f1-42e4-9c79-972380db40c0");
pub const IID_IDirect3DSwapChain8: Guid = guid("928c088b-76b9-4c6b-a536-a590853876cd");
pub const IID_IDirect3DSurface8: Guid = guid("b96eebca-b326-4ea5-882f-2ff5bae021dd");
pub const IID_IDirect3DIndexBuffer8: Guid = guid("0e689c9a-053d-44a0-9d92-db0e3d750f86");
pub const IID_IDirect3DBaseTexture8: Guid = guid("b4211cfa-51b9-4a9f-ab78-db99b2bb678e");
pub const IID_IDirect3DTexture8: Guid = guid("e4cdd575-2866-4f01-b12e-7eece1ec9358");
pub const IID_IDirect3DCubeTexture8: Guid = guid("3ee5b968-2aca-4c34-8bb5-7e0c3d19b750");
pub const IID_IDirect3DVolumeTexture8: Guid = guid("4b8aaafa-140f-42ba-9131-597eafaa2ead");

pub const D3D8_SDK_VERSION: u32 = 220;

const D3DVS_VERSION_1_0: u32 = 0xFFFE_0100;
const D3DVS_VERSION_1_1: u32 = 0xFFFE_0101;
const D3DPS_VERSION_1_0: u32 = 0xFFFF_0100;
const D3DPS_VERSION_1_1: u32 = 0xFFFF_0101;
const D3DPS_VERSION_1_2: u32 = 0xFFFF_0102;
const D3DPS_VERSION_1_3: u32 = 0xFFFF_0103;
const D3DPS_VERSION_1_4: u32 = 0xFFFF_0104;

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (IID_IDirect3D8, "IDirect3D8"),
            (IID_IDirect3DDevice8, "IDirect3DDevice8"),
            (IID_IDirect3DResource8, "IDirect3DResource8"),
            (IID_IDirect3DSurface8, "IDirect3DSurface8"),
            (IID_IDirect3DVolume8, "IDirect3DVolume8"),
            (IID_IDirect3DSwapChain8, "IDirect3DSwapChain8"),
            (IID_IDirect3DVertexBuffer8, "IDirect3DVertexBuffer8"),
            (IID_IDirect3DIndexBuffer8, "IDirect3DIndexBuffer8"),
            (IID_IDirect3DBaseTexture8, "IDirect3DBaseTexture8"),
            (IID_IDirect3DTexture8, "IDirect3DTexture8"),
            (IID_IDirect3DCubeTexture8, "IDirect3DCubeTexture8"),
            (IID_IDirect3DVolumeTexture8, "IDirect3DVolumeTexture8"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// Exact Win64 ABI Structs (<d3d8types.h>, <d3d8caps.h>)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DADAPTER_IDENTIFIER8 {
    pub driver: [u8; 512],
    pub description: [u8; 512],
    pub driver_version: i64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub sub_sys_id: u32,
    pub revision: u32,
    pub device_identifier: Guid,
    pub whql_level: u32,
}
const _: () = assert!(std::mem::size_of::<D3DADAPTER_IDENTIFIER8>() == 1072);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3DPRESENT_PARAMETERS8 {
    pub back_buffer_width: u32,
    pub back_buffer_height: u32,
    pub back_buffer_format: u32,
    pub back_buffer_count: u32,
    pub multi_sample_type: u32,
    pub swap_effect: u32,
    pub device_window: HWND,
    pub windowed: BOOL,
    pub enable_auto_depth_stencil: BOOL,
    pub auto_depth_stencil_format: u32,
    pub flags: u32,
    pub full_screen_refresh_rate_in_hz: u32,
    pub full_screen_presentation_interval: u32,
}
const _: () = assert!(std::mem::size_of::<D3DPRESENT_PARAMETERS8>() == 56);

impl Default for D3DPRESENT_PARAMETERS8 {
    fn default() -> Self {
        Self {
            back_buffer_width: 0,
            back_buffer_height: 0,
            back_buffer_format: D3DFMT_X8R8G8B8,
            back_buffer_count: 1,
            multi_sample_type: 0,
            swap_effect: 1,
            device_window: std::ptr::null_mut(),
            windowed: TRUE,
            enable_auto_depth_stencil: FALSE,
            auto_depth_stencil_format: 0,
            flags: 0,
            full_screen_refresh_rate_in_hz: 0,
            full_screen_presentation_interval: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DSURFACE_DESC8 {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub size: u32,
    pub multi_sample_type: u32,
    pub width: u32,
    pub height: u32,
}
const _: () = assert!(std::mem::size_of::<D3DSURFACE_DESC8>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DVOLUME_DESC8 {
    pub format: u32,
    pub res_type: u32,
    pub usage: u32,
    pub pool: u32,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}
const _: () = assert!(std::mem::size_of::<D3DVOLUME_DESC8>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DCAPS8 {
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
    pub max_pixel_shader_value: f32,
}
const _: () = assert!(std::mem::size_of::<D3DCAPS8>() == 212);

fn build_d3dcaps8(adapter: u32, dev_type: u32) -> D3DCAPS8 {
    let c9: D3DCAPS9 = d3d9::build_d3dcaps9(adapter, dev_type);
    D3DCAPS8 {
        device_type: c9.device_type,
        adapter_ordinal: c9.adapter_ordinal,
        caps: c9.caps,
        caps2: c9.caps2,
        caps3: c9.caps3,
        presentation_intervals: c9.presentation_intervals,
        cursor_caps: c9.cursor_caps,
        dev_caps: c9.dev_caps,
        primitive_misc_caps: c9.primitive_misc_caps,
        raster_caps: c9.raster_caps,
        zcmp_caps: c9.zcmp_caps,
        src_blend_caps: c9.src_blend_caps,
        dest_blend_caps: c9.dest_blend_caps,
        alpha_cmp_caps: c9.alpha_cmp_caps,
        shade_caps: c9.shade_caps,
        texture_caps: c9.texture_caps,
        texture_filter_caps: c9.texture_filter_caps,
        cube_texture_filter_caps: c9.cube_texture_filter_caps,
        volume_texture_filter_caps: c9.volume_texture_filter_caps,
        texture_address_caps: c9.texture_address_caps,
        volume_texture_address_caps: c9.volume_texture_address_caps,
        line_caps: c9.line_caps,
        max_texture_width: c9.max_texture_width.min(4096),
        max_texture_height: c9.max_texture_height.min(4096),
        max_volume_extent: c9.max_volume_extent.min(512),
        max_texture_repeat: c9.max_texture_repeat,
        max_texture_aspect_ratio: c9.max_texture_aspect_ratio.min(4096),
        max_anisotropy: c9.max_anisotropy,
        max_vertex_w: c9.max_vertex_w,
        guard_band_left: c9.guard_band_left,
        guard_band_top: c9.guard_band_top,
        guard_band_right: c9.guard_band_right,
        guard_band_bottom: c9.guard_band_bottom,
        extents_adjust: c9.extents_adjust,
        stencil_caps: c9.stencil_caps,
        fvf_caps: c9.fvf_caps,
        texture_op_caps: c9.texture_op_caps,
        max_texture_blend_stages: 8,
        max_simultaneous_textures: 8,
        vertex_processing_caps: c9.vertex_processing_caps,
        max_active_lights: 8,
        max_user_clip_planes: 6,
        max_vertex_blend_matrices: 4,
        max_vertex_blend_matrix_index: 255,
        max_point_size: c9.max_point_size,
        max_primitive_count: c9.max_primitive_count,
        max_vertex_index: c9.max_vertex_index,
        max_streams: 16,
        max_stream_stride: 255,
        vertex_shader_version: D3DVS_VERSION_1_1,
        max_vertex_shader_const: 96,
        pixel_shader_version: D3DPS_VERSION_1_4,
        max_pixel_shader_value: 8.0,
    }
}

fn d3d8_format_bpp(fmt: u32) -> usize {
    match fmt {
        20 => 3,
        21 | 22 | 31 | 32 | 33 | 34 | 35 | 71 | 75 | 77 => 4,
        23 | 24 | 25 | 26 | 51 | 80 => 2,
        27 | 28 | 41 | 50 => 1,
        _ => 4,
    }
}

unsafe fn set_pd(
    pd: &Mutex<PrivateData>,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if (flags & 1) != 0 {
        pd.lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_private_data_interface(g, data as *mut c_void)
    } else {
        pd.lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_private_data(g, size, data)
    }
}

unsafe fn get_pd(
    pd: &Mutex<PrivateData>,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    match pd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data)
    {
        crate::com::DXGI_ERROR_NOT_FOUND => D3DERR_NOTFOUND,
        crate::com::DXGI_ERROR_MORE_DATA => D3DERR_MOREDATA,
        other => other,
    }
}

unsafe fn free_pd(pd: &Mutex<PrivateData>, g: *const Guid) -> HRESULT {
    let hr = pd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, 0, std::ptr::null());
    if hr == S_OK { D3D_OK } else { D3DERR_NOTFOUND }
}

fn copy_cstr_buf(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let n = s.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

// ---------------------------------------------------------------------------
// IDirect3DSurface8 (11 slots) & IDirect3DVolume8 (11 slots)
// ---------------------------------------------------------------------------

struct D3d8Surface {
    device: PDevice8,
    desc: D3DSURFACE_DESC8,
    private: Mutex<PrivateData>,
    pitch: i32,
    pixels: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d8Surface {}
unsafe impl Sync for D3d8Surface {}
type PSurface8 = *mut ComObj<D3d8Surface>;

unsafe fn new_surface8(
    device: PDevice8,
    width: u32,
    height: u32,
    format: u32,
    usage: u32,
    pool: u32,
    ms_type: u32,
) -> PSurface8 {
    let w = width.max(1);
    let h = height.max(1);
    let pitch = (w as usize).saturating_mul(d3d8_format_bpp(format));
    let total = pitch.saturating_mul(h as usize).min(64 * 1024 * 1024);
    ComObj::new(
        surface8_vtbl(),
        D3d8Surface {
            device,
            desc: D3DSURFACE_DESC8 {
                format,
                res_type: D3DRTYPE_SURFACE,
                usage,
                pool,
                size: total as u32,
                multi_sample_type: ms_type,
                width: w,
                height: h,
            },
            private: Mutex::new(PrivateData::default()),
            pitch: pitch as i32,
            pixels: Mutex::new(vec![0u8; total]),
        },
    )
}

unsafe extern "win64" fn s8_qi(this: PSurface8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DSurface8])
}
unsafe extern "win64" fn s8_get_device(this: PSurface8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn s8_set_pd(
    this: PSurface8,
    g: *const Guid,
    data: *const c_void,
    sz: u32,
    fl: u32,
) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { set_pd(&ComObj::inner(this).private, g, data, sz, fl) }
}
unsafe extern "win64" fn s8_get_pd(
    this: PSurface8,
    g: *const Guid,
    data: *mut c_void,
    sz: *mut u32,
) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { get_pd(&ComObj::inner(this).private, g, data, sz) }
}
unsafe extern "win64" fn s8_free_pd(this: PSurface8, g: *const Guid) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { free_pd(&ComObj::inner(this).private, g) }
}
unsafe extern "win64" fn s8_get_container(
    this: PSurface8,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    dev8_qi(ComObj::inner(this).device, riid, out)
}
unsafe extern "win64" fn s8_get_desc(this: PSurface8, out: *mut D3DSURFACE_DESC8) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).desc);
    D3D_OK
}
unsafe extern "win64" fn s8_lock_rect(
    this: PSurface8,
    out: *mut D3DLOCKED_RECT,
    _rect: *const RECT,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let mut px = inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        out,
        D3DLOCKED_RECT {
            pitch: inner.pitch,
            bits: px.as_mut_ptr() as *mut c_void,
        },
    );
    D3D_OK
}
unsafe extern "win64" fn s8_unlock_rect(_this: PSurface8) -> HRESULT {
    D3D_OK
}
fn surface8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            s8_qi as *const () as usize,
            com_add_ref::<D3d8Surface> as *const () as usize,
            com_release::<D3d8Surface> as *const () as usize,
            s8_get_device as *const () as usize,
            s8_set_pd as *const () as usize,
            s8_get_pd as *const () as usize,
            s8_free_pd as *const () as usize,
            s8_get_container as *const () as usize,
            s8_get_desc as *const () as usize,
            s8_lock_rect as *const () as usize,
            s8_unlock_rect as *const () as usize,
        ]
    })
}

struct D3d8Volume {
    device: PDevice8,
    desc: D3DVOLUME_DESC8,
    private: Mutex<PrivateData>,
    row_pitch: i32,
    slice_pitch: i32,
    bytes: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d8Volume {}
unsafe impl Sync for D3d8Volume {}
type PVolume8 = *mut ComObj<D3d8Volume>;

unsafe fn new_volume8(
    device: PDevice8,
    w: u32,
    h: u32,
    d: u32,
    fmt: u32,
    usage: u32,
    pool: u32,
) -> PVolume8 {
    let w = w.max(1);
    let h = h.max(1);
    let d = d.max(1);
    let row = (w as usize).saturating_mul(d3d8_format_bpp(fmt));
    let slice = row.saturating_mul(h as usize);
    let total = slice.saturating_mul(d as usize).min(64 * 1024 * 1024);
    ComObj::new(
        volume8_vtbl(),
        D3d8Volume {
            device,
            desc: D3DVOLUME_DESC8 {
                format: fmt,
                res_type: D3DRTYPE_VOLUME,
                usage,
                pool,
                size: total as u32,
                width: w,
                height: h,
                depth: d,
            },
            private: Mutex::new(PrivateData::default()),
            row_pitch: row as i32,
            slice_pitch: slice as i32,
            bytes: Mutex::new(vec![0u8; total]),
        },
    )
}

unsafe extern "win64" fn v8_qi(this: PVolume8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DVolume8])
}
unsafe extern "win64" fn v8_get_device(this: PVolume8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn v8_set_pd(this: PVolume8, g: *const Guid, data: *const c_void, sz: u32, fl: u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { set_pd(&ComObj::inner(this).private, g, data, sz, fl) }
}
unsafe extern "win64" fn v8_get_pd(this: PVolume8, g: *const Guid, data: *mut c_void, sz: *mut u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { get_pd(&ComObj::inner(this).private, g, data, sz) }
}
unsafe extern "win64" fn v8_free_pd(this: PVolume8, g: *const Guid) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { free_pd(&ComObj::inner(this).private, g) }
}
unsafe extern "win64" fn v8_get_container(this: PVolume8, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { D3DERR_INVALIDCALL } else { dev8_qi(ComObj::inner(this).device, riid, out) }
}
unsafe extern "win64" fn v8_get_desc(this: PVolume8, out: *mut D3DVOLUME_DESC8) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).desc);
    D3D_OK
}
unsafe extern "win64" fn v8_lock_box(this: PVolume8, out: *mut D3DLOCKED_BOX, _b: *const c_void, _fl: u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let mut bytes = inner.bytes.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        out,
        D3DLOCKED_BOX {
            row_pitch: inner.row_pitch,
            slice_pitch: inner.slice_pitch,
            bits: bytes.as_mut_ptr() as *mut c_void,
        },
    );
    D3D_OK
}
unsafe extern "win64" fn v8_unlock_box(_this: PVolume8) -> HRESULT {
    D3D_OK
}
fn volume8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            v8_qi as *const () as usize,
            com_add_ref::<D3d8Volume> as *const () as usize,
            com_release::<D3d8Volume> as *const () as usize,
            v8_get_device as *const () as usize,
            v8_set_pd as *const () as usize,
            v8_get_pd as *const () as usize,
            v8_free_pd as *const () as usize,
            v8_get_container as *const () as usize,
            v8_get_desc as *const () as usize,
            v8_lock_box as *const () as usize,
            v8_unlock_box as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Textures (19 slots each) & Buffers (14 slots each) & SwapChain (5 slots)
// ---------------------------------------------------------------------------

enum Tex8Levels {
    Tex2D(Vec<PSurface8>),
    Cube(Vec<[PSurface8; 6]>),
    Volume(Vec<PVolume8>),
}

struct D3d8Texture {
    device: PDevice8,
    res_type: u32,
    priority: AtomicU32,
    lod: AtomicU32,
    private: Mutex<PrivateData>,
    levels: Tex8Levels,
}
unsafe impl Send for D3d8Texture {}
unsafe impl Sync for D3d8Texture {}

impl Drop for D3d8Texture {
    fn drop(&mut self) {
        unsafe {
            match &self.levels {
                Tex8Levels::Tex2D(v) => {
                    for &s in v {
                        ComObj::release(s);
                    }
                }
                Tex8Levels::Cube(v) => {
                    for f in v {
                        for &s in f {
                            ComObj::release(s);
                        }
                    }
                }
                Tex8Levels::Volume(v) => {
                    for &vol in v {
                        ComObj::release(vol);
                    }
                }
            }
        }
    }
}
type PTex8 = *mut ComObj<D3d8Texture>;

unsafe extern "win64" fn t8_qi(this: PTex8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    let spec = match ComObj::inner(this).res_type {
        D3DRTYPE_CUBETEXTURE => IID_IDirect3DCubeTexture8,
        D3DRTYPE_VOLUMETEXTURE => IID_IDirect3DVolumeTexture8,
        _ => IID_IDirect3DTexture8,
    };
    qi_helper(this, riid, ppv, &[IID_IDirect3DResource8, IID_IDirect3DBaseTexture8, spec])
}
unsafe extern "win64" fn t8_get_device(this: PTex8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn t8_set_pd(this: PTex8, g: *const Guid, data: *const c_void, sz: u32, fl: u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { set_pd(&ComObj::inner(this).private, g, data, sz, fl) }
}
unsafe extern "win64" fn t8_get_pd(this: PTex8, g: *const Guid, data: *mut c_void, sz: *mut u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { get_pd(&ComObj::inner(this).private, g, data, sz) }
}
unsafe extern "win64" fn t8_free_pd(this: PTex8, g: *const Guid) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { free_pd(&ComObj::inner(this).private, g) }
}
unsafe extern "win64" fn t8_set_prio(this: PTex8, p: u32) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).priority.swap(p, Ordering::AcqRel) }
}
unsafe extern "win64" fn t8_get_prio(this: PTex8) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).priority.load(Ordering::Acquire) }
}
unsafe extern "win64" fn t8_preload(_this: PTex8) {}
unsafe extern "win64" fn t8_get_type(this: PTex8) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).res_type }
}
unsafe extern "win64" fn t8_set_lod(this: PTex8, l: u32) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).lod.swap(l, Ordering::AcqRel) }
}
unsafe extern "win64" fn t8_get_lod(this: PTex8) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).lod.load(Ordering::Acquire) }
}
unsafe extern "win64" fn t8_get_level_count(this: PTex8) -> u32 {
    if this.is_null() { return 0; }
    match &ComObj::inner(this).levels {
        Tex8Levels::Tex2D(v) => v.len() as u32,
        Tex8Levels::Cube(v) => v.len() as u32,
        Tex8Levels::Volume(v) => v.len() as u32,
    }
}
unsafe extern "win64" fn t8_2d_level_desc(this: PTex8, lvl: u32, out: *mut D3DSURFACE_DESC8) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(lvl as usize) { return s8_get_desc(s, out); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_2d_surface(this: PTex8, lvl: u32, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(lvl as usize) {
            ComObj::add_ref(s);
            std::ptr::write_unaligned(out, s as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_2d_lock(this: PTex8, lvl: u32, out: *mut D3DLOCKED_RECT, r: *const RECT, fl: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(lvl as usize) { return s8_lock_rect(s, out, r, fl); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_2d_unlock(this: PTex8, lvl: u32) -> HRESULT {
    if let Tex8Levels::Tex2D(v) = &ComObj::inner(this).levels {
        if (lvl as usize) < v.len() { return D3D_OK; }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_dirty(_this: PTex8, _r: *const c_void) -> HRESULT { D3D_OK }

fn tex2d8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        t8_qi as *const () as usize, com_add_ref::<D3d8Texture> as *const () as usize, com_release::<D3d8Texture> as *const () as usize,
        t8_get_device as *const () as usize, t8_set_pd as *const () as usize, t8_get_pd as *const () as usize, t8_free_pd as *const () as usize,
        t8_set_prio as *const () as usize, t8_get_prio as *const () as usize, t8_preload as *const () as usize, t8_get_type as *const () as usize,
        t8_set_lod as *const () as usize, t8_get_lod as *const () as usize, t8_get_level_count as *const () as usize,
        t8_2d_level_desc as *const () as usize, t8_2d_surface as *const () as usize, t8_2d_lock as *const () as usize, t8_2d_unlock as *const () as usize, t8_dirty as *const () as usize,
    ])
}

unsafe extern "win64" fn t8_cube_level_desc(this: PTex8, lvl: u32, out: *mut D3DSURFACE_DESC8) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(f) = v.get(lvl as usize) { return s8_get_desc(f[0], out); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_cube_surface(this: PTex8, face: u32, lvl: u32, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() || face >= 6 { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(f) = v.get(lvl as usize) {
            let s = f[face as usize];
            ComObj::add_ref(s);
            std::ptr::write_unaligned(out, s as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_cube_lock(this: PTex8, face: u32, lvl: u32, out: *mut D3DLOCKED_RECT, r: *const RECT, fl: u32) -> HRESULT {
    if this.is_null() || face >= 6 { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(f) = v.get(lvl as usize) { return s8_lock_rect(f[face as usize], out, r, fl); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_cube_unlock(this: PTex8, face: u32, lvl: u32) -> HRESULT {
    if face >= 6 { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Cube(v) = &ComObj::inner(this).levels {
        if (lvl as usize) < v.len() { return D3D_OK; }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_cube_dirty(_this: PTex8, _face: u32, _r: *const RECT) -> HRESULT { D3D_OK }

fn cube8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        t8_qi as *const () as usize, com_add_ref::<D3d8Texture> as *const () as usize, com_release::<D3d8Texture> as *const () as usize,
        t8_get_device as *const () as usize, t8_set_pd as *const () as usize, t8_get_pd as *const () as usize, t8_free_pd as *const () as usize,
        t8_set_prio as *const () as usize, t8_get_prio as *const () as usize, t8_preload as *const () as usize, t8_get_type as *const () as usize,
        t8_set_lod as *const () as usize, t8_get_lod as *const () as usize, t8_get_level_count as *const () as usize,
        t8_cube_level_desc as *const () as usize, t8_cube_surface as *const () as usize, t8_cube_lock as *const () as usize, t8_cube_unlock as *const () as usize, t8_cube_dirty as *const () as usize,
    ])
}

unsafe extern "win64" fn t8_vol_level_desc(this: PTex8, lvl: u32, out: *mut D3DVOLUME_DESC8) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(lvl as usize) { return v8_get_desc(vol, out); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_vol_level(this: PTex8, lvl: u32, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(lvl as usize) {
            ComObj::add_ref(vol);
            std::ptr::write_unaligned(out, vol as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_vol_lock(this: PTex8, lvl: u32, out: *mut D3DLOCKED_BOX, b: *const c_void, fl: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if let Tex8Levels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(lvl as usize) { return v8_lock_box(vol, out, b, fl); }
    }
    D3DERR_INVALIDCALL
}
unsafe extern "win64" fn t8_vol_unlock(this: PTex8, lvl: u32) -> HRESULT {
    if let Tex8Levels::Volume(v) = &ComObj::inner(this).levels {
        if (lvl as usize) < v.len() { return D3D_OK; }
    }
    D3DERR_INVALIDCALL
}

fn voltex8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        t8_qi as *const () as usize, com_add_ref::<D3d8Texture> as *const () as usize, com_release::<D3d8Texture> as *const () as usize,
        t8_get_device as *const () as usize, t8_set_pd as *const () as usize, t8_get_pd as *const () as usize, t8_free_pd as *const () as usize,
        t8_set_prio as *const () as usize, t8_get_prio as *const () as usize, t8_preload as *const () as usize, t8_get_type as *const () as usize,
        t8_set_lod as *const () as usize, t8_get_lod as *const () as usize, t8_get_level_count as *const () as usize,
        t8_vol_level_desc as *const () as usize, t8_vol_level as *const () as usize, t8_vol_lock as *const () as usize, t8_vol_unlock as *const () as usize, t8_dirty as *const () as usize,
    ])
}

enum Buf8Desc {
    Vertex(D3DVERTEXBUFFER_DESC),
    Index(D3DINDEXBUFFER_DESC),
}
struct D3d8Buffer {
    device: PDevice8,
    desc: Buf8Desc,
    priority: AtomicU32,
    private: Mutex<PrivateData>,
    bytes: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d8Buffer {}
unsafe impl Sync for D3d8Buffer {}
type PBuf8 = *mut ComObj<D3d8Buffer>;

unsafe extern "win64" fn b8_qi(this: PBuf8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    let spec = match ComObj::inner(this).desc {
        Buf8Desc::Vertex(_) => IID_IDirect3DVertexBuffer8,
        Buf8Desc::Index(_) => IID_IDirect3DIndexBuffer8,
    };
    qi_helper(this, riid, ppv, &[IID_IDirect3DResource8, spec])
}
unsafe extern "win64" fn b8_get_device(this: PBuf8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn b8_set_pd(this: PBuf8, g: *const Guid, data: *const c_void, sz: u32, fl: u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { set_pd(&ComObj::inner(this).private, g, data, sz, fl) }
}
unsafe extern "win64" fn b8_get_pd(this: PBuf8, g: *const Guid, data: *mut c_void, sz: *mut u32) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { get_pd(&ComObj::inner(this).private, g, data, sz) }
}
unsafe extern "win64" fn b8_free_pd(this: PBuf8, g: *const Guid) -> HRESULT {
    if this.is_null() { D3DERR_INVALIDCALL } else { free_pd(&ComObj::inner(this).private, g) }
}
unsafe extern "win64" fn b8_set_prio(this: PBuf8, p: u32) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).priority.swap(p, Ordering::AcqRel) }
}
unsafe extern "win64" fn b8_get_prio(this: PBuf8) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).priority.load(Ordering::Acquire) }
}
unsafe extern "win64" fn b8_preload(_this: PBuf8) {}
unsafe extern "win64" fn b8_get_type(this: PBuf8) -> u32 {
    if this.is_null() { return 0; }
    match ComObj::inner(this).desc {
        Buf8Desc::Vertex(_) => D3DRTYPE_VERTEXBUFFER,
        Buf8Desc::Index(_) => D3DRTYPE_INDEXBUFFER,
    }
}
unsafe extern "win64" fn b8_lock(this: PBuf8, off: u32, sz: u32, out: *mut *mut c_void, _fl: u32) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let mut b = ComObj::inner(this).bytes.lock().unwrap_or_else(|e| e.into_inner());
    let off = off as usize;
    let sz = sz as usize;
    if off > b.len() || (sz != 0 && off.saturating_add(sz) > b.len()) {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, b.as_mut_ptr().add(off) as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn b8_unlock(_this: PBuf8) -> HRESULT { D3D_OK }
unsafe extern "win64" fn b8_get_desc(this: PBuf8, out: *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    match ComObj::inner(this).desc {
        Buf8Desc::Vertex(d) => std::ptr::write_unaligned(out as *mut D3DVERTEXBUFFER_DESC, d),
        Buf8Desc::Index(d) => std::ptr::write_unaligned(out as *mut D3DINDEXBUFFER_DESC, d),
    }
    D3D_OK
}
fn buffer8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        b8_qi as *const () as usize, com_add_ref::<D3d8Buffer> as *const () as usize, com_release::<D3d8Buffer> as *const () as usize,
        b8_get_device as *const () as usize, b8_set_pd as *const () as usize, b8_get_pd as *const () as usize, b8_free_pd as *const () as usize,
        b8_set_prio as *const () as usize, b8_get_prio as *const () as usize, b8_preload as *const () as usize, b8_get_type as *const () as usize,
        b8_lock as *const () as usize, b8_unlock as *const () as usize, b8_get_desc as *const () as usize,
    ])
}

struct D3d8SwapChain {
    backbuffers: Mutex<Vec<PSurface8>>,
    present_count: AtomicU32,
}
unsafe impl Send for D3d8SwapChain {}
unsafe impl Sync for D3d8SwapChain {}
impl Drop for D3d8SwapChain {
    fn drop(&mut self) {
        let bbs = {
            let mut g = self.backbuffers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        unsafe {
            for bb in bbs {
                ComObj::release(bb);
            }
        }
    }
}
type PSwapChain8 = *mut ComObj<D3d8SwapChain>;

unsafe extern "win64" fn sc8_qi(this: PSwapChain8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DSwapChain8])
}
unsafe extern "win64" fn sc8_present(
    this: PSwapChain8,
    _src: *const RECT,
    _dst: *const RECT,
    _wnd: HWND,
    _dirty: *const c_void,
) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).present_count.fetch_add(1, Ordering::AcqRel);
    D3D_OK
}
unsafe extern "win64" fn sc8_get_back_buffer(
    this: PSwapChain8,
    idx: u32,
    _ty: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let bb = ComObj::inner(this)
        .backbuffers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(idx as usize)
        .copied();
    let Some(s) = bb else { return D3DERR_INVALIDCALL; };
    ComObj::add_ref(s);
    std::ptr::write_unaligned(out, s as *mut c_void);
    D3D_OK
}
fn swapchain8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        sc8_qi as *const () as usize,
        com_add_ref::<D3d8SwapChain> as *const () as usize,
        com_release::<D3d8SwapChain> as *const () as usize,
        sc8_present as *const () as usize,
        sc8_get_back_buffer as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IDirect3DDevice8 (97 vtable slots)
// ---------------------------------------------------------------------------

struct Vs8Record {
    decl: Vec<u32>,
    func: Option<sm13::Function>,
    layout: Option<native::Layout>,
}

struct Device8State {
    rt: *mut c_void,
    ds: *mut c_void,
    textures: HashMap<u32, *mut c_void>,
    streams: [(*mut c_void, u32); 16],
    indices: *mut c_void,
    base_vertex_idx: u32,
    viewport: D3DVIEWPORT9,
    transforms: HashMap<u32, D3DMATRIX>,
    material: D3DMATERIAL9,
    lights: HashMap<u32, (D3DLIGHT9, bool)>,
    clip_planes: [[f32; 4]; 6],
    clip_status: [u32; 2],
    render_states: HashMap<u32, u32>,
    tss: HashMap<(u32, u32), u32>,
    gamma_ramp: D3DGAMMARAMP,
    palettes: HashMap<u32, Vec<u32>>,
    current_palette: u32,
    vs_shaders: HashMap<u32, Vs8Record>,
    ps_shaders: HashMap<u32, sm13::Function>,
    stateblocks: HashMap<u32, HashMap<u32, u32>>,
    next_handle: u32,
    current_vs: u32,
    current_ps: u32,
    vs_const: [[f32; 4]; 96],
    ps_const: [[f32; 4]; 8],
    in_scene: bool,
    recording_sb: bool,
    cursor_visible: bool,
    draw_calls: u64,
}
unsafe impl Send for Device8State {}
unsafe impl Sync for Device8State {}

impl Device8State {
    fn new(w: u32, h: u32) -> Self {
        Self {
            rt: std::ptr::null_mut(),
            ds: std::ptr::null_mut(),
            textures: HashMap::new(),
            streams: [(std::ptr::null_mut(), 0); 16],
            indices: std::ptr::null_mut(),
            base_vertex_idx: 0,
            viewport: D3DVIEWPORT9 {
                x: 0,
                y: 0,
                width: w.max(1),
                height: h.max(1),
                min_z: 0.0,
                max_z: 1.0,
            },
            transforms: HashMap::new(),
            material: D3DMATERIAL9::default(),
            lights: HashMap::new(),
            clip_planes: [[0.0; 4]; 6],
            clip_status: [0, 0xFFFF_FFFF],
            render_states: HashMap::new(),
            tss: HashMap::new(),
            gamma_ramp: D3DGAMMARAMP::default(),
            palettes: HashMap::new(),
            current_palette: 0,
            vs_shaders: HashMap::new(),
            ps_shaders: HashMap::new(),
            stateblocks: HashMap::new(),
            next_handle: 1,
            current_vs: 0,
            current_ps: 0,
            vs_const: [[0.0; 4]; 96],
            ps_const: [[0.0; 4]; 8],
            in_scene: false,
            recording_sb: false,
            cursor_visible: false,
            draw_calls: 0,
        }
    }

    fn take_all_ptrs(&mut self) -> Vec<*mut c_void> {
        let mut v = Vec::new();
        for p in [&mut self.rt, &mut self.ds, &mut self.indices] {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                v.push(old);
            }
        }
        for (p, _) in &mut self.streams {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                v.push(old);
            }
        }
        for (_, p) in self.textures.drain() {
            if !p.is_null() {
                v.push(p);
            }
        }
        v
    }
}

struct D3d8Device {
    native: bool,
    d3d8: *mut c_void,
    creation: D3DDEVICE_CREATION_PARAMETERS,
    swapchain0: Mutex<PSwapChain8>,
    state: Mutex<Device8State>,
}
unsafe impl Send for D3d8Device {}
unsafe impl Sync for D3d8Device {}

impl Drop for D3d8Device {
    fn drop(&mut self) {
        let ptrs = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.take_all_ptrs()
        };
        let sc0 = {
            let mut g = self.swapchain0.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, std::ptr::null_mut())
        };
        unsafe {
            for p in ptrs {
                com_call_release(p);
            }
            if !sc0.is_null() {
                ComObj::release(sc0);
            }
            if !self.d3d8.is_null() {
                com_call_release(self.d3d8);
            }
        }
    }
}
type PDevice8 = *mut ComObj<D3d8Device>;

unsafe extern "win64" fn dev8_qi(this: PDevice8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DDevice8])
}
unsafe extern "win64" fn dev8_test_coop(_this: PDevice8) -> HRESULT { D3D_OK }
unsafe extern "win64" fn dev8_avail_mem(_this: PDevice8) -> u32 {
    mtl::device().map(|d| d.reported_vram()).unwrap_or(512 << 20).min(0xFFF0_0000) as u32
}
unsafe extern "win64" fn dev8_discard_bytes(_this: PDevice8, _bytes: u32) -> HRESULT { D3D_OK }
unsafe extern "win64" fn dev8_get_d3d(this: PDevice8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let d3d = ComObj::inner(this).d3d8;
    com_call_add_ref(d3d);
    std::ptr::write_unaligned(out, d3d);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_caps(this: PDevice8, out: *mut D3DCAPS8) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let c = ComObj::inner(this).creation;
    std::ptr::write_unaligned(out, build_d3dcaps8(c.adapter_ordinal, c.device_type));
    D3D_OK
}
unsafe extern "win64" fn dev8_get_display_mode(this: PDevice8, out: *mut D3DDISPLAYMODE) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, d3d9::current_display_mode(ComObj::inner(this).creation.adapter_ordinal));
    D3D_OK
}
unsafe extern "win64" fn dev8_get_creation(this: PDevice8, out: *mut D3DDEVICE_CREATION_PARAMETERS) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, ComObj::inner(this).creation);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_cursor_props(_this: PDevice8, _x: u32, _y: u32, _s: *mut c_void) -> HRESULT { D3D_OK }
unsafe extern "win64" fn dev8_set_cursor_pos(_this: PDevice8, _x: u32, _y: u32, _f: u32) {}
unsafe extern "win64" fn dev8_show_cursor(this: PDevice8, show: BOOL) -> BOOL {
    if this.is_null() { return FALSE; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let prev = st.cursor_visible;
    st.cursor_visible = show != 0;
    if prev { TRUE } else { FALSE }
}
unsafe extern "win64" fn dev8_create_swapchain(
    this: PDevice8,
    pp_ptr: *mut D3DPRESENT_PARAMETERS8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || pp_ptr.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let pp = std::ptr::read_unaligned(pp_ptr);
    let mode = d3d9::current_display_mode(ComObj::inner(this).creation.adapter_ordinal);
    let w = if pp.back_buffer_width == 0 { mode.width } else { pp.back_buffer_width };
    let h = if pp.back_buffer_height == 0 { mode.height } else { pp.back_buffer_height };
    let fmt = if pp.back_buffer_format == 0 { D3DFMT_X8R8G8B8 } else { pp.back_buffer_format };
    let n = pp.back_buffer_count.clamp(1, 4);
    let mut bbs = Vec::with_capacity(n as usize);
    for _ in 0..n {
        bbs.push(new_surface8(this, w, h, fmt, D3DUSAGE_RENDERTARGET, D3DPOOL_DEFAULT, pp.multi_sample_type));
    }
    let sc = ComObj::new(swapchain8_vtbl(), D3d8SwapChain { backbuffers: Mutex::new(bbs), present_count: AtomicU32::new(0) });
    std::ptr::write_unaligned(out, sc as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_reset(this: PDevice8, pp_ptr: *mut D3DPRESENT_PARAMETERS8) -> HRESULT {
    if this.is_null() || pp_ptr.is_null() { return D3DERR_INVALIDCALL; }
    let pp = std::ptr::read_unaligned(pp_ptr);
    let mode = d3d9::current_display_mode(ComObj::inner(this).creation.adapter_ordinal);
    let w = if pp.back_buffer_width == 0 { mode.width } else { pp.back_buffer_width };
    let h = if pp.back_buffer_height == 0 { mode.height } else { pp.back_buffer_height };
    let fmt = if pp.back_buffer_format == 0 { D3DFMT_X8R8G8B8 } else { pp.back_buffer_format };
    let new_bb = new_surface8(this, w, h, fmt, D3DUSAGE_RENDERTARGET, D3DPOOL_DEFAULT, pp.multi_sample_type);
    let sc0 = *ComObj::inner(this).swapchain0.lock().unwrap_or_else(|e| e.into_inner());
    let old_bbs = if !sc0.is_null() {
        let mut g = ComObj::inner(sc0).backbuffers.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, vec![new_bb])
    } else {
        Vec::new()
    };
    ComObj::add_ref(new_bb);
    let old_rt = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.viewport = D3DVIEWPORT9 { x: 0, y: 0, width: w, height: h, min_z: 0.0, max_z: 1.0 };
        std::mem::replace(&mut st.rt, new_bb as *mut c_void)
    };
    if !old_rt.is_null() { com_call_release(old_rt); }
    for b in old_bbs { ComObj::release(b); }
    D3D_OK
}
unsafe extern "win64" fn dev8_present(
    this: PDevice8,
    src: *const RECT,
    dst: *const RECT,
    wnd: HWND,
    dirty: *const c_void,
) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let sc0 = *ComObj::inner(this).swapchain0.lock().unwrap_or_else(|e| e.into_inner());
    if !sc0.is_null() { sc8_present(sc0, src, dst, wnd, dirty) } else { D3D_OK }
}
unsafe extern "win64" fn dev8_get_back_buffer(
    this: PDevice8,
    idx: u32,
    ty: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let sc0 = *ComObj::inner(this).swapchain0.lock().unwrap_or_else(|e| e.into_inner());
    if sc0.is_null() { return D3DERR_INVALIDCALL; }
    sc8_get_back_buffer(sc0, idx, ty, out)
}
unsafe extern "win64" fn dev8_get_raster_status(_this: PDevice8, out: *mut D3DRASTER_STATUS) -> HRESULT {
    if out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, D3DRASTER_STATUS { in_vblank: FALSE, scan_line: 0 });
    D3D_OK
}
unsafe extern "win64" fn dev8_set_gamma(this: PDevice8, _fl: u32, r: *const D3DGAMMARAMP) {
    if !this.is_null() && !r.is_null() {
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).gamma_ramp = std::ptr::read_unaligned(r);
    }
}
unsafe extern "win64" fn dev8_get_gamma(this: PDevice8, out: *mut D3DGAMMARAMP) {
    if !this.is_null() && !out.is_null() {
        let r = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).gamma_ramp;
        std::ptr::write_unaligned(out, r);
    }
}
unsafe extern "win64" fn dev8_create_texture(
    this: PDevice8,
    w: u32,
    h: u32,
    levels: u32,
    usage: u32,
    fmt: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || w == 0 || h == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    let mips = if levels != 0 { levels.min(16) } else { (32 - w.max(h).leading_zeros()).max(1) };
    let mut surfs = Vec::with_capacity(mips as usize);
    let (mut cw, mut ch) = (w, h);
    for _ in 0..mips {
        surfs.push(new_surface8(this, cw, ch, fmt, usage, pool, 0));
        cw = (cw / 2).max(1);
        ch = (ch / 2).max(1);
    }
    let obj = ComObj::new(tex2d8_vtbl(), D3d8Texture {
        device: this, res_type: D3DRTYPE_TEXTURE, priority: AtomicU32::new(0), lod: AtomicU32::new(0),
        private: Mutex::new(PrivateData::default()), levels: Tex8Levels::Tex2D(surfs),
    });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_vol_texture(
    this: PDevice8,
    w: u32,
    h: u32,
    d: u32,
    levels: u32,
    usage: u32,
    fmt: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || w == 0 || h == 0 || d == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    let mips = if levels != 0 { levels.min(16) } else { (32 - w.max(h).max(d).leading_zeros()).max(1) };
    let mut vols = Vec::with_capacity(mips as usize);
    let (mut cw, mut ch, mut cd) = (w, h, d);
    for _ in 0..mips {
        vols.push(new_volume8(this, cw, ch, cd, fmt, usage, pool));
        cw = (cw / 2).max(1);
        ch = (ch / 2).max(1);
        cd = (cd / 2).max(1);
    }
    let obj = ComObj::new(voltex8_vtbl(), D3d8Texture {
        device: this, res_type: D3DRTYPE_VOLUMETEXTURE, priority: AtomicU32::new(0), lod: AtomicU32::new(0),
        private: Mutex::new(PrivateData::default()), levels: Tex8Levels::Volume(vols),
    });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_cube_texture(
    this: PDevice8,
    edge: u32,
    levels: u32,
    usage: u32,
    fmt: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || edge == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    let mips = if levels != 0 { levels.min(16) } else { (32 - edge.leading_zeros()).max(1) };
    let mut cubes = Vec::with_capacity(mips as usize);
    let mut e = edge;
    for _ in 0..mips {
        cubes.push(std::array::from_fn(|_| new_surface8(this, e, e, fmt, usage, pool, 0)));
        e = (e / 2).max(1);
    }
    let obj = ComObj::new(cube8_vtbl(), D3d8Texture {
        device: this, res_type: D3DRTYPE_CUBETEXTURE, priority: AtomicU32::new(0), lod: AtomicU32::new(0),
        private: Mutex::new(PrivateData::default()), levels: Tex8Levels::Cube(cubes),
    });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_vb(
    this: PDevice8,
    len: u32,
    usage: u32,
    fvf: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || len == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    let obj = ComObj::new(buffer8_vtbl(), D3d8Buffer {
        device: this,
        desc: Buf8Desc::Vertex(D3DVERTEXBUFFER_DESC { format: D3DFMT_VERTEXDATA, res_type: D3DRTYPE_VERTEXBUFFER, usage, pool, size: len, fvf }),
        priority: AtomicU32::new(0),
        private: Mutex::new(PrivateData::default()),
        bytes: Mutex::new(vec![0u8; (len as usize).min(256 * 1024 * 1024)]),
    });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_ib(
    this: PDevice8,
    len: u32,
    usage: u32,
    fmt: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || len == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    let obj = ComObj::new(buffer8_vtbl(), D3d8Buffer {
        device: this,
        desc: Buf8Desc::Index(D3DINDEXBUFFER_DESC { format: fmt, res_type: D3DRTYPE_INDEXBUFFER, usage, pool, size: len }),
        priority: AtomicU32::new(0),
        private: Mutex::new(PrivateData::default()),
        bytes: Mutex::new(vec![0u8; (len as usize).min(256 * 1024 * 1024)]),
    });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_rt(
    this: PDevice8,
    w: u32,
    h: u32,
    fmt: u32,
    ms: u32,
    _lockable: BOOL,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || w == 0 || h == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, new_surface8(this, w, h, fmt, D3DUSAGE_RENDERTARGET, D3DPOOL_DEFAULT, ms) as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_ds(
    this: PDevice8,
    w: u32,
    h: u32,
    fmt: u32,
    ms: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || w == 0 || h == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, new_surface8(this, w, h, fmt, D3DUSAGE_DEPTHSTENCIL, D3DPOOL_DEFAULT, ms) as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_create_image_surface(
    this: PDevice8,
    w: u32,
    h: u32,
    fmt: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || w == 0 || h == 0 || out.is_null() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, new_surface8(this, w, h, fmt, 0, 2, 0) as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn dev8_copy_rects(
    _this: PDevice8,
    src: *mut c_void,
    _src_rects: *const RECT,
    _num_rects: u32,
    dst: *mut c_void,
    _dst_pts: *const c_void,
) -> HRESULT {
    let (Some(s), Some(d)) = (
        ComObj::<D3d8Surface>::from_iface(src, surface8_vtbl()),
        ComObj::<D3d8Surface>::from_iface(dst, surface8_vtbl()),
    ) else { return D3DERR_INVALIDCALL; };
    if src != dst {
        let data = s.inner.pixels.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut dst_px = d.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
        let n = data.len().min(dst_px.len());
        dst_px[..n].copy_from_slice(&data[..n]);
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_update_texture(_this: PDevice8, src: *mut c_void, dst: *mut c_void) -> HRESULT {
    if src.is_null() || dst.is_null() { D3DERR_INVALIDCALL } else { D3D_OK }
}
unsafe extern "win64" fn dev8_get_front_buffer(_this: PDevice8, dst: *mut c_void) -> HRESULT {
    if dst.is_null() { D3DERR_INVALIDCALL } else { D3D_OK }
}
unsafe extern "win64" fn dev8_set_rt(this: PDevice8, rt: *mut c_void, ds: *mut c_void) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if !rt.is_null() { com_call_add_ref(rt); }
    if !ds.is_null() { com_call_add_ref(ds); }
    let (old_rt, old_ds) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if ComObj::inner(this).native && !rt.is_null() {
            if let Some(obj) = ComObj::<D3d8Surface>::from_iface(rt, surface8_vtbl()) {
                let d = obj.inner.desc;
                st.viewport = sm13::full_viewport(d.width, d.height);
            }
        }
        let ort = if !rt.is_null() { std::mem::replace(&mut st.rt, rt) } else { std::ptr::null_mut() };
        let ods = std::mem::replace(&mut st.ds, ds);
        (ort, ods)
    };
    if !old_rt.is_null() { com_call_release(old_rt); }
    if !old_ds.is_null() { com_call_release(old_ds); }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_rt(this: PDevice8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let p = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).rt;
    if p.is_null() { return D3DERR_NOTFOUND; }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_ds(this: PDevice8, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let p = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).ds;
    if p.is_null() { return D3DERR_NOTFOUND; }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    D3D_OK
}
unsafe extern "win64" fn dev8_begin_scene(this: PDevice8) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.in_scene { return D3DERR_INVALIDCALL; }
    st.in_scene = true;
    D3D_OK
}
unsafe extern "win64" fn dev8_end_scene(this: PDevice8) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.in_scene { return D3DERR_INVALIDCALL; }
    st.in_scene = false;
    D3D_OK
}
unsafe extern "win64" fn dev8_clear_impl(
    this: PDevice8,
    count: u32,
    rects: *const c_void,
    flags: u32,
    color: u32,
    _z: f32,
    _stencil: u32,
) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if ComObj::inner(this).native {
        return native::clear(this, count, rects, flags, color)
            .map_or_else(|e| sm13::fail("D3D8 Clear", e), |_| D3D_OK);
    }
    if (flags & 1) != 0 {
        let rt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).rt;
        if let Some(s) = ComObj::<D3d8Surface>::from_iface(rt, surface8_vtbl()) {
            let c = color.to_le_bytes();
            let mut px = s.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
            for chunk in px.chunks_exact_mut(4) {
                chunk.copy_from_slice(&c);
            }
        }
    }
    D3D_OK
}
crate::win64_bridge!(fn dev8_clear_impl(PDevice8, u32, *const c_void, u32, u32, f32, u32) -> HRESULT);

unsafe extern "win64" fn dev8_set_transform(this: PDevice8, st_ty: u32, mat: *const D3DMATRIX) -> HRESULT {
    if this.is_null() || mat.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).transforms.insert(st_ty, std::ptr::read_unaligned(mat));
    D3D_OK
}
unsafe extern "win64" fn dev8_get_transform(this: PDevice8, st_ty: u32, out: *mut D3DMATRIX) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let m = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).transforms.get(&st_ty).copied().unwrap_or_else(D3DMATRIX::identity);
    std::ptr::write_unaligned(out, m);
    D3D_OK
}
unsafe extern "win64" fn dev8_mul_transform(this: PDevice8, st_ty: u32, mat: *const D3DMATRIX) -> HRESULT {
    if this.is_null() || mat.is_null() { return D3DERR_INVALIDCALL; }
    let rhs = std::ptr::read_unaligned(mat);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let lhs = st.transforms.get(&st_ty).copied().unwrap_or_else(D3DMATRIX::identity);
    let mut res = D3DMATRIX { m: [[0.0; 4]; 4] };
    for r in 0..4 {
        for c in 0..4 {
            for k in 0..4 { res.m[r][c] += lhs.m[r][k] * rhs.m[k][c]; }
        }
    }
    st.transforms.insert(st_ty, res);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_vp(this: PDevice8, vp: *const D3DVIEWPORT9) -> HRESULT {
    if this.is_null() || vp.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).viewport = std::ptr::read_unaligned(vp);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_vp(this: PDevice8, out: *mut D3DVIEWPORT9) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let vp = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).viewport;
    std::ptr::write_unaligned(out, vp);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_mat(this: PDevice8, m: *const D3DMATERIAL9) -> HRESULT {
    if this.is_null() || m.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).material = std::ptr::read_unaligned(m);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_mat(this: PDevice8, out: *mut D3DMATERIAL9) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let m = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).material;
    std::ptr::write_unaligned(out, m);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_light(this: PDevice8, idx: u32, l: *const D3DLIGHT9) -> HRESULT {
    if this.is_null() || l.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let en = st.lights.get(&idx).map(|x| x.1).unwrap_or(false);
    st.lights.insert(idx, (std::ptr::read_unaligned(l), en));
    D3D_OK
}
unsafe extern "win64" fn dev8_get_light(this: PDevice8, idx: u32, out: *mut D3DLIGHT9) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let Some((l, _)) = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).lights.get(&idx).copied() else {
        return D3DERR_INVALIDCALL;
    };
    std::ptr::write_unaligned(out, l);
    D3D_OK
}
unsafe extern "win64" fn dev8_light_enable(this: PDevice8, idx: u32, en: BOOL) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.lights.entry(idx).or_insert((D3DLIGHT9::default(), false)).1 = en != 0;
    D3D_OK
}
unsafe extern "win64" fn dev8_get_light_enable(this: PDevice8, idx: u32, out: *mut BOOL) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let en = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).lights.get(&idx).map(|x| x.1).unwrap_or(false);
    std::ptr::write_unaligned(out, if en { TRUE } else { FALSE });
    D3D_OK
}
unsafe extern "win64" fn dev8_set_clip_plane(this: PDevice8, idx: u32, p: *const [f32; 4]) -> HRESULT {
    if this.is_null() || idx >= 6 || p.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clip_planes[idx as usize] = std::ptr::read_unaligned(p);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_clip_plane(this: PDevice8, idx: u32, out: *mut [f32; 4]) -> HRESULT {
    if this.is_null() || idx >= 6 || out.is_null() { return D3DERR_INVALIDCALL; }
    let p = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clip_planes[idx as usize];
    std::ptr::write_unaligned(out, p);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_rs(this: PDevice8, s: u32, v: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).render_states.insert(s, v);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_rs(this: PDevice8, s: u32, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).render_states.get(&s).copied().unwrap_or(0);
    std::ptr::write_unaligned(out, v);
    D3D_OK
}
unsafe extern "win64" fn dev8_begin_sb(this: PDevice8) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.recording_sb { return D3DERR_INVALIDCALL; }
    st.recording_sb = true;
    D3D_OK
}
unsafe extern "win64" fn dev8_end_sb(this: PDevice8, out_token: *mut u32) -> HRESULT {
    if this.is_null() || out_token.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.recording_sb { return D3DERR_INVALIDCALL; }
    st.recording_sb = false;
    let tok = st.next_handle;
    st.next_handle = st.next_handle.wrapping_add(1).max(1);
    let snap = st.render_states.clone();
    st.stateblocks.insert(tok, snap);
    std::ptr::write_unaligned(out_token, tok);
    D3D_OK
}
unsafe extern "win64" fn dev8_apply_sb(this: PDevice8, tok: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = st.stateblocks.get(&tok).cloned() else { return D3DERR_INVALIDCALL; };
    for (k, v) in snap { st.render_states.insert(k, v); }
    D3D_OK
}
unsafe extern "win64" fn dev8_capture_sb(this: PDevice8, tok: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.stateblocks.contains_key(&tok) { return D3DERR_INVALIDCALL; }
    let snap = st.render_states.clone();
    st.stateblocks.insert(tok, snap);
    D3D_OK
}
unsafe extern "win64" fn dev8_delete_sb(this: PDevice8, tok: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stateblocks.remove(&tok).is_some() {
        D3D_OK
    } else {
        D3DERR_INVALIDCALL
    }
}
unsafe extern "win64" fn dev8_create_sb(this: PDevice8, _ty: u32, out_token: *mut u32) -> HRESULT {
    if this.is_null() || out_token.is_null() { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let tok = st.next_handle;
    st.next_handle = st.next_handle.wrapping_add(1).max(1);
    let snap = st.render_states.clone();
    st.stateblocks.insert(tok, snap);
    std::ptr::write_unaligned(out_token, tok);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_clip_status(this: PDevice8, cs: *const [u32; 2]) -> HRESULT {
    if this.is_null() || cs.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clip_status = std::ptr::read_unaligned(cs);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_clip_status(this: PDevice8, out: *mut [u32; 2]) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let cs = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).clip_status;
    std::ptr::write_unaligned(out, cs);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_tex(this: PDevice8, stage: u32, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let p = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).textures.get(&stage).copied().unwrap_or(std::ptr::null_mut());
    if !p.is_null() { com_call_add_ref(p); }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_tex(this: PDevice8, stage: u32, tex: *mut c_void) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if !tex.is_null() { com_call_add_ref(tex); }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if tex.is_null() { st.textures.remove(&stage).unwrap_or(std::ptr::null_mut()) }
        else { st.textures.insert(stage, tex).unwrap_or(std::ptr::null_mut()) }
    };
    if !old.is_null() { com_call_release(old); }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_tss(this: PDevice8, stage: u32, ty: u32, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).tss.get(&(stage, ty)).copied().unwrap_or(0);
    std::ptr::write_unaligned(out, v);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_tss(this: PDevice8, stage: u32, ty: u32, v: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).tss.insert((stage, ty), v);
    D3D_OK
}
unsafe extern "win64" fn dev8_validate(_this: PDevice8, out: *mut u32) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, 1); }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_info(_this: PDevice8, _id: u32, _out: *mut c_void, _sz: u32) -> HRESULT {
    S_FALSE
}
unsafe extern "win64" fn dev8_set_pal(this: PDevice8, num: u32, entries: *const u32) -> HRESULT {
    if this.is_null() || entries.is_null() { return D3DERR_INVALIDCALL; }
    let mut v = Vec::with_capacity(256);
    for i in 0..256 { v.push(std::ptr::read_unaligned(entries.add(i))); }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).palettes.insert(num, v);
    D3D_OK
}
unsafe extern "win64" fn dev8_get_pal(this: PDevice8, num: u32, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let pal = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).palettes.get(&num).cloned();
    for i in 0..256 {
        std::ptr::write_unaligned(out.add(i), pal.as_ref().and_then(|v| v.get(i)).copied().unwrap_or(0));
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_set_cur_pal(this: PDevice8, num: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_palette = num;
    D3D_OK
}
unsafe extern "win64" fn dev8_get_cur_pal(this: PDevice8, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_palette;
    std::ptr::write_unaligned(out, n);
    D3D_OK
}
unsafe extern "win64" fn dev8_draw_prim(
    this: PDevice8,
    primitive: u32,
    start: u32,
    count: u32,
) -> HRESULT {
    native::submit(this, sm13::Draw { primitive, count, source: sm13::Source::Bound { start } })
}

unsafe extern "win64" fn dev8_draw_idx_prim(
    this: PDevice8,
    primitive: u32,
    min: u32,
    num: u32,
    start: u32,
    count: u32,
) -> HRESULT {
    let source = sm13::Source::Indexed { base: 0, min, num, start };
    native::submit(this, sm13::Draw { primitive, count, source })
}

unsafe extern "win64" fn dev8_draw_prim_up(
    this: PDevice8,
    primitive: u32,
    count: u32,
    data: *const c_void,
    stride: u32,
) -> HRESULT {
    if data.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let source = sm13::Source::Up { data, stride };
    native::submit(this, sm13::Draw { primitive, count, source })
}

unsafe extern "win64" fn dev8_draw_idx_prim_up(
    this: PDevice8,
    primitive: u32,
    min: u32,
    num: u32,
    count: u32,
    indices: *const c_void,
    format: u32,
    data: *const c_void,
    stride: u32,
) -> HRESULT {
    if indices.is_null() || data.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let source = sm13::Source::IndexedUp { min, num, indices, format, data, stride };
    native::submit(this, sm13::Draw { primitive, count, source })
}

unsafe extern "win64" fn dev8_process_vertices(this: PDevice8, _ss: u32, _di: u32, _c: u32, vb: *mut c_void, _fl: u32) -> HRESULT {
    if native::active(this) {
        return sm13::fail("D3D8 ProcessVertices", "programmable vertex processing into a buffer is unsupported");
    }
    if vb.is_null() { D3DERR_INVALIDCALL } else { D3D_OK }
}

unsafe extern "win64" fn dev8_create_vs(
    this: PDevice8,
    decl: *const u32,
    func: *const u32,
    out_handle: *mut u32,
    _usage: u32,
) -> HRESULT {
    if this.is_null() || decl.is_null() || out_handle.is_null() { return D3DERR_INVALIDCALL; }
    let native = ComObj::inner(this).native;
    let decl = match native::declaration(decl) {
        Ok(d) => d,
        Err(e) => return sm13::fail("D3D8 CreateVertexShader declaration", e),
    };
    let func = if func.is_null() {
        None
    } else {
        match sm13::Function::read(func, dxil_metal::ShaderStage::Vertex, native, true) {
            Ok(f) => Some(f),
            Err(e) => return sm13::fail("D3D8 CreateVertexShader", e),
        }
    };
    let layout = if native && func.is_some() {
        match native::Layout::parse(&decl) {
            Ok(l) => Some(l),
            Err(e) => return sm13::fail("D3D8 CreateVertexShader declaration", e),
        }
    } else {
        None
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let handle = (st.next_handle << 1) | 1; // D3D8 vertex shader handles have bit 0 set (distinguishing from FVF)
    st.next_handle = st.next_handle.wrapping_add(1).max(1);
    st.vs_shaders.insert(handle, Vs8Record { decl, func, layout });
    std::ptr::write_unaligned(out_handle, handle);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_vs(this: PDevice8, handle: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_vs = handle;
    D3D_OK
}
unsafe extern "win64" fn dev8_get_vs(this: PDevice8, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let h = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_vs;
    std::ptr::write_unaligned(out, h);
    D3D_OK
}
unsafe extern "win64" fn dev8_delete_vs(this: PDevice8, handle: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).vs_shaders.remove(&handle).is_some() {
        D3D_OK
    } else {
        D3DERR_INVALIDCALL
    }
}
unsafe extern "win64" fn dev8_set_vs_const(this: PDevice8, reg: u32, data: *const [f32; 4], count: u32) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(s) = st.vs_const.get_mut(reg as usize + i) {
            *s = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_vs_const(this: PDevice8, reg: u32, out: *mut [f32; 4], count: u32) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) { return D3DERR_INVALIDCALL; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.vs_const.get(reg as usize + i).copied().unwrap_or([0.0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_vs_decl(this: PDevice8, handle: u32, out: *mut c_void, size: *mut u32) -> HRESULT {
    if this.is_null() || size.is_null() { return D3DERR_INVALIDCALL; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = st.vs_shaders.get(&handle) else { return D3DERR_INVALIDCALL; };
    let need = (rec.decl.len() * 4) as u32;
    if out.is_null() {
        std::ptr::write_unaligned(size, need);
        return D3D_OK;
    }
    let cap = std::ptr::read_unaligned(size);
    std::ptr::write_unaligned(size, need);
    if cap < need { return D3DERR_MOREDATA; }
    for (i, &w) in rec.decl.iter().enumerate() {
        std::ptr::write_unaligned((out as *mut u32).add(i), w);
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_vs_func(this: PDevice8, handle: u32, out: *mut c_void, size: *mut u32) -> HRESULT {
    if this.is_null() || size.is_null() { return D3DERR_INVALIDCALL; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = st.vs_shaders.get(&handle) else { return D3DERR_INVALIDCALL; };
    let bytes = rec.func.as_ref().map_or(&[][..], |f| f.bytes.as_slice());
    sm13::get_function(bytes, out, size)
}
unsafe extern "win64" fn dev8_set_stream_source(this: PDevice8, stream: u32, vb: *mut c_void, stride: u32) -> HRESULT {
    if this.is_null() || stream >= 16 { return D3DERR_INVALIDCALL; }
    if !vb.is_null() { com_call_add_ref(vb); }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams[stream as usize].1 = stride;
        std::mem::replace(&mut st.streams[stream as usize].0, vb)
    };
    if !old.is_null() { com_call_release(old); }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_stream_source(this: PDevice8, stream: u32, out_vb: *mut *mut c_void, out_stride: *mut u32) -> HRESULT {
    write_null_out(out_vb);
    if this.is_null() || stream >= 16 { return D3DERR_INVALIDCALL; }
    let (vb, stride) = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).streams[stream as usize];
    if !out_vb.is_null() {
        if !vb.is_null() { com_call_add_ref(vb); }
        std::ptr::write_unaligned(out_vb, vb);
    }
    if !out_stride.is_null() { std::ptr::write_unaligned(out_stride, stride); }
    D3D_OK
}
unsafe extern "win64" fn dev8_set_indices(this: PDevice8, ib: *mut c_void, base_vtx: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if !ib.is_null() { com_call_add_ref(ib); }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.base_vertex_idx = base_vtx;
        std::mem::replace(&mut st.indices, ib)
    };
    if !old.is_null() { com_call_release(old); }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_indices(this: PDevice8, out_ib: *mut *mut c_void, out_base: *mut u32) -> HRESULT {
    write_null_out(out_ib);
    if this.is_null() { return D3DERR_INVALIDCALL; }
    let (ib, base) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.indices, st.base_vertex_idx)
    };
    if !out_ib.is_null() {
        if !ib.is_null() { com_call_add_ref(ib); }
        std::ptr::write_unaligned(out_ib, ib);
    }
    if !out_base.is_null() { std::ptr::write_unaligned(out_base, base); }
    D3D_OK
}
unsafe extern "win64" fn dev8_create_ps(this: PDevice8, func: *const u32, out_handle: *mut u32) -> HRESULT {
    if this.is_null() || func.is_null() || out_handle.is_null() { return D3DERR_INVALIDCALL; }
    let toks = match sm13::Function::read(
        func, dxil_metal::ShaderStage::Fragment, ComObj::inner(this).native, true,
    ) {
        Ok(f) => f,
        Err(e) => return sm13::fail("D3D8 CreatePixelShader", e),
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let h = st.next_handle;
    st.next_handle = st.next_handle.wrapping_add(1).max(1);
    st.ps_shaders.insert(h, toks);
    std::ptr::write_unaligned(out_handle, h);
    D3D_OK
}
unsafe extern "win64" fn dev8_set_ps(this: PDevice8, handle: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_ps = handle;
    D3D_OK
}
unsafe extern "win64" fn dev8_get_ps(this: PDevice8, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return D3DERR_INVALIDCALL; }
    let h = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).current_ps;
    std::ptr::write_unaligned(out, h);
    D3D_OK
}
unsafe extern "win64" fn dev8_delete_ps(this: PDevice8, handle: u32) -> HRESULT {
    if this.is_null() { return D3DERR_INVALIDCALL; }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).ps_shaders.remove(&handle).is_some() {
        D3D_OK
    } else {
        D3DERR_INVALIDCALL
    }
}
unsafe extern "win64" fn dev8_set_ps_const(this: PDevice8, reg: u32, data: *const [f32; 4], count: u32) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) { return D3DERR_INVALIDCALL; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(s) = st.ps_const.get_mut(reg as usize + i) {
            *s = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_ps_const(this: PDevice8, reg: u32, out: *mut [f32; 4], count: u32) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) { return D3DERR_INVALIDCALL; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.ps_const.get(reg as usize + i).copied().unwrap_or([0.0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_get_ps_func(this: PDevice8, handle: u32, out: *mut c_void, size: *mut u32) -> HRESULT {
    if this.is_null() || size.is_null() { return D3DERR_INVALIDCALL; }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(toks) = st.ps_shaders.get(&handle) else { return D3DERR_INVALIDCALL; };
    sm13::get_function(&toks.bytes, out, size)
}
unsafe extern "win64" fn dev8_draw_patch(this: PDevice8, _h: u32, _s: *const f32, _i: *const c_void) -> HRESULT {
    if native::active(this) {
        return sm13::fail("D3D8 DrawPatch", "programmable patch tessellation is unsupported");
    }
    D3D_OK
}
unsafe extern "win64" fn dev8_delete_patch(_this: PDevice8, _h: u32) -> HRESULT { D3D_OK }

fn device8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 97]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        dev8_qi as *const () as usize,                      // 0
        com_add_ref::<D3d8Device> as *const () as usize,    // 1
        com_release::<D3d8Device> as *const () as usize,    // 2
        dev8_test_coop as *const () as usize,               // 3
        dev8_avail_mem as *const () as usize,               // 4
        dev8_discard_bytes as *const () as usize,           // 5
        dev8_get_d3d as *const () as usize,                 // 6
        dev8_get_caps as *const () as usize,                // 7
        dev8_get_display_mode as *const () as usize,        // 8
        dev8_get_creation as *const () as usize,            // 9
        dev8_set_cursor_props as *const () as usize,        // 10
        dev8_set_cursor_pos as *const () as usize,          // 11
        dev8_show_cursor as *const () as usize,             // 12
        dev8_create_swapchain as *const () as usize,        // 13
        dev8_reset as *const () as usize,                   // 14
        dev8_present as *const () as usize,                 // 15
        dev8_get_back_buffer as *const () as usize,         // 16
        dev8_get_raster_status as *const () as usize,       // 17
        dev8_set_gamma as *const () as usize,               // 18
        dev8_get_gamma as *const () as usize,               // 19
        dev8_create_texture as *const () as usize,          // 20
        dev8_create_vol_texture as *const () as usize,      // 21
        dev8_create_cube_texture as *const () as usize,     // 22
        dev8_create_vb as *const () as usize,               // 23
        dev8_create_ib as *const () as usize,               // 24
        dev8_create_rt as *const () as usize,               // 25
        dev8_create_ds as *const () as usize,               // 26
        dev8_create_image_surface as *const () as usize,    // 27
        dev8_copy_rects as *const () as usize,              // 28
        dev8_update_texture as *const () as usize,          // 29
        dev8_get_front_buffer as *const () as usize,        // 30
        dev8_set_rt as *const () as usize,                  // 31
        dev8_get_rt as *const () as usize,                  // 32
        dev8_get_ds as *const () as usize,                  // 33
        dev8_begin_scene as *const () as usize,             // 34
        dev8_end_scene as *const () as usize,               // 35
        crate::bridge_entry!(dev8_clear_impl) as usize,     // 36 (f32 z)
        dev8_set_transform as *const () as usize,           // 37
        dev8_get_transform as *const () as usize,           // 38
        dev8_mul_transform as *const () as usize,           // 39
        dev8_set_vp as *const () as usize,                  // 40
        dev8_get_vp as *const () as usize,                  // 41
        dev8_set_mat as *const () as usize,                 // 42
        dev8_get_mat as *const () as usize,                 // 43
        dev8_set_light as *const () as usize,               // 44
        dev8_get_light as *const () as usize,               // 45
        dev8_light_enable as *const () as usize,            // 46
        dev8_get_light_enable as *const () as usize,        // 47
        dev8_set_clip_plane as *const () as usize,          // 48
        dev8_get_clip_plane as *const () as usize,          // 49
        dev8_set_rs as *const () as usize,                  // 50
        dev8_get_rs as *const () as usize,                  // 51
        dev8_begin_sb as *const () as usize,                // 52
        dev8_end_sb as *const () as usize,                  // 53
        dev8_apply_sb as *const () as usize,                // 54
        dev8_capture_sb as *const () as usize,              // 55
        dev8_delete_sb as *const () as usize,               // 56
        dev8_create_sb as *const () as usize,               // 57
        dev8_set_clip_status as *const () as usize,         // 58
        dev8_get_clip_status as *const () as usize,         // 59
        dev8_get_tex as *const () as usize,                 // 60
        dev8_set_tex as *const () as usize,                 // 61
        dev8_get_tss as *const () as usize,                 // 62
        dev8_set_tss as *const () as usize,                 // 63
        dev8_validate as *const () as usize,                // 64
        dev8_get_info as *const () as usize,                // 65
        dev8_set_pal as *const () as usize,                 // 66
        dev8_get_pal as *const () as usize,                 // 67
        dev8_set_cur_pal as *const () as usize,             // 68
        dev8_get_cur_pal as *const () as usize,             // 69
        dev8_draw_prim as *const () as usize,               // 70
        dev8_draw_idx_prim as *const () as usize,           // 71
        dev8_draw_prim_up as *const () as usize,            // 72
        dev8_draw_idx_prim_up as *const () as usize,        // 73
        dev8_process_vertices as *const () as usize,        // 74
        dev8_create_vs as *const () as usize,               // 75
        dev8_set_vs as *const () as usize,                  // 76
        dev8_get_vs as *const () as usize,                  // 77
        dev8_delete_vs as *const () as usize,               // 78
        dev8_set_vs_const as *const () as usize,            // 79
        dev8_get_vs_const as *const () as usize,            // 80
        dev8_get_vs_decl as *const () as usize,             // 81
        dev8_get_vs_func as *const () as usize,             // 82
        dev8_set_stream_source as *const () as usize,       // 83
        dev8_get_stream_source as *const () as usize,       // 84
        dev8_set_indices as *const () as usize,             // 85
        dev8_get_indices as *const () as usize,             // 86
        dev8_create_ps as *const () as usize,               // 87
        dev8_set_ps as *const () as usize,                  // 88
        dev8_get_ps as *const () as usize,                  // 89
        dev8_delete_ps as *const () as usize,               // 90
        dev8_set_ps_const as *const () as usize,            // 91
        dev8_get_ps_const as *const () as usize,            // 92
        dev8_get_ps_func as *const () as usize,             // 93
        dev8_draw_patch as *const () as usize,              // 94
        dev8_draw_patch as *const () as usize,              // 95
        dev8_delete_patch as *const () as usize,            // 96
    ])
}

// ---------------------------------------------------------------------------
// IDirect3D8 (16 vtable slots)
// ---------------------------------------------------------------------------

struct D3d8Obj;
type PD3d8 = *mut ComObj<D3d8Obj>;

unsafe extern "win64" fn d3d8_qi(this: PD3d8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3D8])
}
unsafe extern "win64" fn d3d8_reg_sw(_this: PD3d8, _fn: *mut c_void) -> HRESULT { D3D_OK }
unsafe extern "win64" fn d3d8_adapter_count(_this: PD3d8) -> u32 { d3d9::adapter_count() }
unsafe extern "win64" fn d3d8_adapter_id(
    _this: PD3d8,
    adapter: u32,
    _flags: u32,
    out: *mut D3DADAPTER_IDENTIFIER8,
) -> HRESULT {
    if out.is_null() || adapter >= d3d9::adapter_count() {
        return D3DERR_INVALIDCALL;
    }
    let mtl_dev = mtl::device();
    let desc_str = mtl_dev.map(|d| d.name.as_str()).unwrap_or("Apple Silicon GPU");
    let dev_id = mtl_dev.map(|d| d.pci_device_id()).unwrap_or(0x0001);
    let mut id = D3DADAPTER_IDENTIFIER8 {
        driver: [0; 512],
        description: [0; 512],
        driver_version: UMD_DRIVER_VERSION as i64,
        vendor_id: VENDOR_APPLE,
        device_id: dev_id,
        sub_sys_id: SUBSYS_APPLE,
        revision: REVISION_APPLE,
        device_identifier: guid("d7b7106b-0008-11cf-b063-0020afc2cd35"),
        whql_level: 1,
    };
    copy_cstr_buf(&mut id.driver, "d3d8_metal.dll");
    copy_cstr_buf(&mut id.description, desc_str);
    std::ptr::write_unaligned(out, id);
    D3D_OK
}
unsafe extern "win64" fn d3d8_mode_count(_this: PD3d8, adapter: u32) -> u32 {
    if adapter >= d3d9::adapter_count() { return 0; }
    d3d9::adapter_modes_for_format(adapter, D3DFMT_X8R8G8B8).len() as u32
}
unsafe extern "win64" fn d3d8_enum_modes(
    _this: PD3d8,
    adapter: u32,
    mode: u32,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if out.is_null() || adapter >= d3d9::adapter_count() { return D3DERR_INVALIDCALL; }
    let modes = d3d9::adapter_modes_for_format(adapter, D3DFMT_X8R8G8B8);
    let Some(&m) = modes.get(mode as usize) else { return D3DERR_INVALIDCALL; };
    std::ptr::write_unaligned(out, m);
    D3D_OK
}
unsafe extern "win64" fn d3d8_display_mode(
    _this: PD3d8,
    adapter: u32,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if out.is_null() || adapter >= d3d9::adapter_count() { return D3DERR_INVALIDCALL; }
    std::ptr::write_unaligned(out, d3d9::current_display_mode(adapter));
    D3D_OK
}
unsafe extern "win64" fn d3d8_check_dev_type(
    _this: PD3d8,
    adapter: u32,
    dev_type: u32,
    disp_fmt: u32,
    bb_fmt: u32,
    _windowed: BOOL,
) -> HRESULT {
    if adapter >= d3d9::adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if disp_fmt == 0 || bb_fmt == 0 { return D3DERR_NOTAVAILABLE; }
    D3D_OK
}
unsafe extern "win64" fn d3d8_check_dev_fmt(
    _this: PD3d8,
    adapter: u32,
    dev_type: u32,
    ad_fmt: u32,
    _usage: u32,
    _rtype: u32,
    chk_fmt: u32,
) -> HRESULT {
    if adapter >= d3d9::adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if ad_fmt == 0 || chk_fmt == 0 { return D3DERR_NOTAVAILABLE; }
    D3D_OK
}
unsafe extern "win64" fn d3d8_check_msaa(
    _this: PD3d8,
    adapter: u32,
    dev_type: u32,
    surf_fmt: u32,
    _windowed: BOOL,
    ms_type: u32,
) -> HRESULT {
    if adapter >= d3d9::adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if surf_fmt == 0 || ms_type > 8 { return D3DERR_NOTAVAILABLE; }
    D3D_OK
}
unsafe extern "win64" fn d3d8_check_ds_match(
    _this: PD3d8,
    adapter: u32,
    dev_type: u32,
    _ad_fmt: u32,
    _rt_fmt: u32,
    ds_fmt: u32,
) -> HRESULT {
    if adapter >= d3d9::adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    if matches!(ds_fmt, D3DFMT_D24S8 | D3DFMT_D24X8 | D3DFMT_D16 | 70 | 71 | 73 | 79) {
        D3D_OK
    } else {
        D3DERR_NOTAVAILABLE
    }
}
unsafe extern "win64" fn d3d8_get_caps(
    _this: PD3d8,
    adapter: u32,
    dev_type: u32,
    out: *mut D3DCAPS8,
) -> HRESULT {
    if out.is_null() || adapter >= d3d9::adapter_count() || !matches!(dev_type, D3DDEVTYPE_HAL..=D3DDEVTYPE_NULLREF) {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, build_d3dcaps8(adapter, dev_type));
    D3D_OK
}
unsafe extern "win64" fn d3d8_get_monitor(_this: PD3d8, adapter: u32) -> HANDLE {
    let ms = crate::macos::display::monitors();
    let Some(mon) = ms.get(adapter as usize) else { return std::ptr::null_mut(); };
    crate::user32::monitor::hmonitor_for_id(mon.id) as HANDLE
}
unsafe extern "win64" fn d3d8_create_device(
    this: PD3d8,
    adapter: u32,
    dev_type: u32,
    focus_window: HWND,
    behavior_flags: u32,
    pp_ptr: *mut D3DPRESENT_PARAMETERS8,
    out_dev: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_dev);
    if this.is_null() || adapter >= d3d9::adapter_count() || pp_ptr.is_null() || out_dev.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut pp = std::ptr::read_unaligned(pp_ptr);
    let mode = d3d9::current_display_mode(adapter);
    if pp.back_buffer_width == 0 { pp.back_buffer_width = mode.width; }
    if pp.back_buffer_height == 0 { pp.back_buffer_height = mode.height; }
    if pp.back_buffer_format == 0 { pp.back_buffer_format = D3DFMT_X8R8G8B8; }
    if pp.back_buffer_count == 0 { pp.back_buffer_count = 1; }
    std::ptr::write_unaligned(pp_ptr, pp);

    ComObj::add_ref(this);
    let dev = ComObj::new(
        device8_vtbl(),
        D3d8Device {
            native: sm13::enable_device(),
            d3d8: this as *mut c_void,
            creation: D3DDEVICE_CREATION_PARAMETERS {
                adapter_ordinal: adapter,
                device_type: dev_type,
                focus_window,
                behavior_flags,
            },
            swapchain0: Mutex::new(std::ptr::null_mut()),
            state: Mutex::new(Device8State::new(pp.back_buffer_width, pp.back_buffer_height)),
        },
    );
    let bb0 = new_surface8(
        dev,
        pp.back_buffer_width,
        pp.back_buffer_height,
        pp.back_buffer_format,
        D3DUSAGE_RENDERTARGET,
        D3DPOOL_DEFAULT,
        pp.multi_sample_type,
    );
    ComObj::add_ref(bb0);
    let sc0 = ComObj::new(
        swapchain8_vtbl(),
        D3d8SwapChain {
            backbuffers: Mutex::new(vec![bb0]),
            present_count: AtomicU32::new(0),
        },
    );
    *ComObj::inner(dev).swapchain0.lock().unwrap_or_else(|e| e.into_inner()) = sc0;

    let ds = if pp.enable_auto_depth_stencil != FALSE {
        let fmt = if pp.auto_depth_stencil_format == 0 { D3DFMT_D24S8 } else { pp.auto_depth_stencil_format };
        new_surface8(
            dev,
            pp.back_buffer_width,
            pp.back_buffer_height,
            fmt,
            D3DUSAGE_DEPTHSTENCIL,
            D3DPOOL_DEFAULT,
            pp.multi_sample_type,
        ) as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    {
        let mut st = ComObj::inner(dev).state.lock().unwrap_or_else(|e| e.into_inner());
        st.rt = bb0 as *mut c_void;
        st.ds = ds;
    }

    std::ptr::write_unaligned(out_dev, dev as *mut c_void);
    D3D_OK
}

fn d3d8_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        d3d8_qi as *const () as usize,
        com_add_ref::<D3d8Obj> as *const () as usize,
        com_release::<D3d8Obj> as *const () as usize,
        d3d8_reg_sw as *const () as usize,
        d3d8_adapter_count as *const () as usize,
        d3d8_adapter_id as *const () as usize,
        d3d8_mode_count as *const () as usize,
        d3d8_enum_modes as *const () as usize,
        d3d8_display_mode as *const () as usize,
        d3d8_check_dev_type as *const () as usize,
        d3d8_check_dev_fmt as *const () as usize,
        d3d8_check_msaa as *const () as usize,
        d3d8_check_ds_match as *const () as usize,
        d3d8_get_caps as *const () as usize,
        d3d8_get_monitor as *const () as usize,
        d3d8_create_device as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d8.dll`)
// ---------------------------------------------------------------------------

unsafe fn write_validator_error(return_error: BOOL, errors: *mut LPSTR, message: &str) {
    if errors.is_null() {
        return;
    }
    let msg = if return_error != FALSE { message } else { "" };
    let len = msg.len() + 1;
    let heap = crate::kernel32::memory::GetProcessHeap();
    let p = crate::kernel32::memory::HeapAlloc(heap, 0, len) as LPSTR;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(msg.as_ptr(), p, msg.len());
        std::ptr::write_unaligned(p.add(msg.len()), 0);
    }
    std::ptr::write_unaligned(errors, p);
}

pub unsafe extern "win64" fn Direct3DCreate8(_sdk_version: u32) -> *mut c_void {
    register_names();
    ComObj::new(d3d8_vtbl(), D3d8Obj) as *mut c_void
}

pub unsafe extern "win64" fn ValidateVertexShader(
    vs_code: *const u32,
    _declaration: *const u32,
    caps: *const D3DCAPS8,
    return_error: BOOL,
    errors: *mut LPSTR,
) -> HRESULT {
    let mut hr = E_FAIL;
    let msg;
    if vs_code.is_null() {
        msg = "Invalid code pointer.\n";
    } else {
        let ver = std::ptr::read_unaligned(vs_code);
        if ver != D3DVS_VERSION_1_0 && ver != D3DVS_VERSION_1_1 {
            msg = "Unsupported shader version.\n";
        } else if !caps.is_null() && ver > std::ptr::read_unaligned(caps).vertex_shader_version {
            msg = "Shader version not supported by caps.\n";
        } else {
            msg = "";
            hr = S_OK;
        }
    }
    write_validator_error(return_error, errors, msg);
    hr
}

pub unsafe extern "win64" fn ValidatePixelShader(
    ps_code: *const u32,
    caps: *const D3DCAPS8,
    return_error: BOOL,
    errors: *mut LPSTR,
) -> HRESULT {
    if ps_code.is_null() {
        return E_FAIL;
    }
    let mut hr = E_FAIL;
    let msg;
    let ver = std::ptr::read_unaligned(ps_code);
    if !matches!(
        ver,
        D3DPS_VERSION_1_0 | D3DPS_VERSION_1_1 | D3DPS_VERSION_1_2 | D3DPS_VERSION_1_3 | D3DPS_VERSION_1_4
    ) {
        msg = "Unsupported shader version.\n";
    } else if !caps.is_null() && ver > std::ptr::read_unaligned(caps).pixel_shader_version {
        msg = "Shader version not supported by caps.\n";
    } else {
        msg = "";
        hr = S_OK;
    }
    write_validator_error(return_error, errors, msg);
    hr
}

pub unsafe extern "win64" fn DebugSetMute() {}

pub unsafe extern "win64" fn D3D8GetSWInfo() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::d3d9::D3DFMT_A8R8G8B8;

    #[test]
    fn d3d8_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d8.dll"))
            .expect("d3d8.dll missing");
        for name in [
            "Direct3DCreate8",
            "ValidatePixelShader",
            "ValidateVertexShader",
            "DebugSetMute",
            "D3D8GetSWInfo",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d8.dll missing export {name}"
            );
        }
    }

    #[test]
    fn d3d8_device_shaders_and_validators() {
        unsafe {
            let d3d = Direct3DCreate8(D3D8_SDK_VERSION);
            assert!(!d3d.is_null());
            let vt = *(d3d as *const *const usize);

            // GetDeviceCaps (slot 13)
            let get_caps: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut D3DCAPS8) -> HRESULT =
                std::mem::transmute(*vt.add(13));
            let mut caps = D3DCAPS8::default();
            assert_eq!(get_caps(d3d, 0, D3DDEVTYPE_HAL, &mut caps), D3D_OK);
            assert_eq!(caps.vertex_shader_version, D3DVS_VERSION_1_1);
            assert_eq!(caps.pixel_shader_version, D3DPS_VERSION_1_4);

            // ValidateVertexShader & ValidatePixelShader
            // vs_1_1 mov oPos, v0
            let good_vs = [D3DVS_VERSION_1_1, 1, 0xc00f0000, 0x90e40000, 0xffff];
            let bad_vs = [0xFFFE_0300u32, 0x0000_FFFF];
            let good_ps = [D3DPS_VERSION_1_4, 0x0000_FFFF];
            assert_eq!(
                ValidateVertexShader(good_vs.as_ptr(), std::ptr::null(), &caps, FALSE, std::ptr::null_mut()),
                S_OK
            );
            let mut err_str: LPSTR = std::ptr::null_mut();
            assert_eq!(
                ValidateVertexShader(bad_vs.as_ptr(), std::ptr::null(), &caps, TRUE, &mut err_str),
                E_FAIL
            );
            assert!(!err_str.is_null());
            assert!(crate::strings::from_ansi(err_str).contains("Unsupported"));
            crate::kernel32::memory::HeapFree(crate::kernel32::memory::GetProcessHeap(), 0, err_str as *mut c_void);

            assert_eq!(
                ValidatePixelShader(good_ps.as_ptr(), &caps, FALSE, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(
                ValidatePixelShader(std::ptr::null(), &caps, FALSE, std::ptr::null_mut()),
                E_FAIL
            );

            // CreateDevice (slot 15)
            let create_dev: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                u32,
                HWND,
                u32,
                *mut D3DPRESENT_PARAMETERS8,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vt.add(15));
            let mut pp = D3DPRESENT_PARAMETERS8 {
                back_buffer_width: 640,
                back_buffer_height: 480,
                back_buffer_format: D3DFMT_A8R8G8B8,
                windowed: TRUE,
                ..Default::default()
            };
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_dev(d3d, 0, D3DDEVTYPE_HAL, std::ptr::null_mut(), 0x40, &mut pp, &mut dev),
                D3D_OK
            );
            assert!(!dev.is_null());

            // CreateVertexShader (slot 75), Set/Get/Delete
            let decl = [0x20000000u32, 0x40030000, 0xffffffff]; // stream 0, float4 v0, end
            let mut h_vs = 0u32;
            assert_eq!(
                com_call_slot(
                    dev,
                    75,
                    decl.as_ptr() as u64,
                    good_vs.as_ptr() as u64,
                    &mut h_vs as *mut u32 as u64,
                ),
                D3D_OK
            );
            assert_ne!(h_vs, 0);
            assert_eq!(com_call_slot(dev, 76, h_vs as u64, 0, 0), D3D_OK);
            let mut got_vs = 0u32;
            assert_eq!(com_call_slot(dev, 77, &mut got_vs as *mut u32 as u64, 0, 0), D3D_OK);
            assert_eq!(got_vs, h_vs);
            assert_eq!(com_call_slot(dev, 78, h_vs as u64, 0, 0), D3D_OK);

            // BeginScene / EndScene / Present
            assert_eq!(com_call_slot(dev, 34, 0, 0, 0), D3D_OK);
            assert_eq!(com_call_slot(dev, 35, 0, 0, 0), D3D_OK);
            assert_eq!(com_call_slot(dev, 15, 0, 0, 0), D3D_OK);

            assert_eq!(com_call_release(dev), 0);
            assert_eq!(com_call_release(d3d), 0);
        }
    }
}
