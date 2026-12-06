// Ported from Wine 11.23 dlls/d3d9/ (LGPL-2.1-or-later)
//! Direct3D 9 / 9Ex COM device, swapchain, surface, texture, volume, buffer,
//! shader, vertex declaration, stateblock, and query implementations.

mod native;

use super::*;
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, qi_helper,
    register_vtable_once, write_null_out, ComObj, Guid, PrivateData,
};
use crate::d3d12::mtl;
use crate::types::*;
use crate::user32::RECT;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Helpers: D3DFORMAT bytes-per-pixel & private-data adapter
// ---------------------------------------------------------------------------

pub(super) fn d3d9_format_bpp(fmt: u32) -> usize {
    match fmt {
        // R8G8B8
        20 => 3,
        // A8R8G8B8, X8R8G8B8, A2B10G10R10, A8B8G8R8, X8B8G8R8, G16R16, A2R10G10B10, D32, D24S8, D24X8, R32F
        21 | 22 | 31 | 32 | 33 | 34 | 35 | 71 | 75 | 77 | 114 => 4,
        // R5G6B5, X1R5G5B5, A1R5G5B5, A4R4G4B4, A8L8, D16, R16F
        23 | 24 | 25 | 26 | 51 | 80 | 111 => 2,
        // A8, P8, L8, R3G3B2
        27 | 28 | 41 | 50 => 1,
        // A16B16G16R16, A16B16G16R16F, G32R32F
        36 | 113 | 115 => 8,
        // A32B32G32R32F
        116 => 16,
        // DXT1..5 / FourCC default
        _ => 4,
    }
}

unsafe fn d3d9_set_private_data(
    pd: &Mutex<PrivateData>,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    // D3DSPD_IUNKNOWN = 0x1
    if (flags & 1) != 0 {
        if size != std::mem::size_of::<*mut c_void>() as u32 {
            return D3DERR_INVALIDCALL;
        }
        pd.lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_private_data_interface(g, data as *mut c_void)
    } else {
        pd.lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_private_data(g, size, data)
    }
}

unsafe fn d3d9_get_private_data(
    pd: &Mutex<PrivateData>,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    let hr = pd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_private_data(g, size, data);
    match hr {
        crate::com::DXGI_ERROR_NOT_FOUND => D3DERR_NOTFOUND,
        crate::com::DXGI_ERROR_MORE_DATA => D3DERR_MOREDATA,
        other => other,
    }
}

unsafe fn d3d9_free_private_data(pd: &Mutex<PrivateData>, g: *const Guid) -> HRESULT {
    let hr = pd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_private_data(g, 0, std::ptr::null());
    if hr == S_OK { D3D_OK } else { D3DERR_NOTFOUND }
}

// ---------------------------------------------------------------------------
// IDirect3DSurface9 (17 slots)
// ---------------------------------------------------------------------------

pub(super) struct D3d9Surface {
    device: PDevice9,
    container: *mut c_void,
    desc: D3DSURFACE_DESC,
    priority: AtomicU32,
    private: Mutex<PrivateData>,
    pitch: i32,
    pixels: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d9Surface {}
unsafe impl Sync for D3d9Surface {}

pub(super) type PSurface9 = *mut ComObj<D3d9Surface>;

unsafe extern "win64" fn surf_qi(
    this: PSurface9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DResource9, IID_IDirect3DSurface9])
}

unsafe extern "win64" fn surf_get_device(this: PSurface9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn surf_set_private_data(
    this: PSurface9,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_set_private_data(&ComObj::inner(this).private, g, data, size, flags)
}

unsafe extern "win64" fn surf_get_private_data(
    this: PSurface9,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_get_private_data(&ComObj::inner(this).private, g, data, size)
}

unsafe extern "win64" fn surf_free_private_data(this: PSurface9, g: *const Guid) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_free_private_data(&ComObj::inner(this).private, g)
}

unsafe extern "win64" fn surf_set_priority(this: PSurface9, prio: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.swap(prio, Ordering::AcqRel)
}

unsafe extern "win64" fn surf_get_priority(this: PSurface9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.load(Ordering::Acquire)
}

unsafe extern "win64" fn surf_preload(_this: PSurface9) {}

unsafe extern "win64" fn surf_get_type(_this: PSurface9) -> u32 {
    D3DRTYPE_SURFACE
}

unsafe extern "win64" fn surf_get_container(
    this: PSurface9,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let c = ComObj::inner(this).container;
    if c.is_null() {
        return dev_qi(ComObj::inner(this).device, riid, out);
    }
    crate::com::com_call_qi(c, riid, out)
}

unsafe extern "win64" fn surf_get_desc(this: PSurface9, out: *mut D3DSURFACE_DESC) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).desc);
    D3D_OK
}

unsafe extern "win64" fn surf_lock_rect(
    this: PSurface9,
    out_locked: *mut D3DLOCKED_RECT,
    rect: *const RECT,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || out_locked.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let mut px = inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
    let bpp = d3d9_format_bpp(inner.desc.format);
    let offset = if rect.is_null() {
        0usize
    } else {
        let r = std::ptr::read_unaligned(rect);
        let y = r.top.max(0) as usize;
        let x = r.left.max(0) as usize;
        y.saturating_mul(inner.pitch as usize)
            .saturating_add(x.saturating_mul(bpp))
            .min(px.len())
    };
    let bits = if px.is_empty() {
        std::ptr::null_mut()
    } else {
        px.as_mut_ptr().add(offset) as *mut c_void
    };
    std::ptr::write_unaligned(
        out_locked,
        D3DLOCKED_RECT {
            pitch: inner.pitch,
            bits,
        },
    );
    D3D_OK
}

unsafe extern "win64" fn surf_unlock_rect(_this: PSurface9) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn surf_get_dc(_this: PSurface9, out_hdc: *mut HANDLE) -> HRESULT {
    if out_hdc.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out_hdc, std::ptr::null_mut());
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn surf_release_dc(_this: PSurface9, _hdc: HANDLE) -> HRESULT {
    D3D_OK
}

fn surface9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            surf_qi as *const () as usize,
            com_add_ref::<D3d9Surface> as *const () as usize,
            com_release::<D3d9Surface> as *const () as usize,
            surf_get_device as *const () as usize,
            surf_set_private_data as *const () as usize,
            surf_get_private_data as *const () as usize,
            surf_free_private_data as *const () as usize,
            surf_set_priority as *const () as usize,
            surf_get_priority as *const () as usize,
            surf_preload as *const () as usize,
            surf_get_type as *const () as usize,
            surf_get_container as *const () as usize,
            surf_get_desc as *const () as usize,
            surf_lock_rect as *const () as usize,
            surf_unlock_rect as *const () as usize,
            surf_get_dc as *const () as usize,
            surf_release_dc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DVolume9 (11 slots)
// ---------------------------------------------------------------------------

struct D3d9Volume {
    device: PDevice9,
    desc: D3DVOLUME_DESC,
    private: Mutex<PrivateData>,
    row_pitch: i32,
    slice_pitch: i32,
    bytes: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d9Volume {}
unsafe impl Sync for D3d9Volume {}

type PVolume9 = *mut ComObj<D3d9Volume>;

unsafe extern "win64" fn vol_qi(
    this: PVolume9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DVolume9])
}

unsafe extern "win64" fn vol_get_device(this: PVolume9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn vol_set_pd(
    this: PVolume9,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_set_private_data(&ComObj::inner(this).private, g, data, size, flags)
}

unsafe extern "win64" fn vol_get_pd(
    this: PVolume9,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_get_private_data(&ComObj::inner(this).private, g, data, size)
}

unsafe extern "win64" fn vol_free_pd(this: PVolume9, g: *const Guid) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_free_private_data(&ComObj::inner(this).private, g)
}

unsafe extern "win64" fn vol_get_container(
    this: PVolume9,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    dev_qi(ComObj::inner(this).device, riid, out)
}

unsafe extern "win64" fn vol_get_desc(this: PVolume9, out: *mut D3DVOLUME_DESC) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).desc);
    D3D_OK
}

unsafe extern "win64" fn vol_lock_box(
    this: PVolume9,
    out_box: *mut D3DLOCKED_BOX,
    _box: *const c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || out_box.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let mut b = inner.bytes.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        out_box,
        D3DLOCKED_BOX {
            row_pitch: inner.row_pitch,
            slice_pitch: inner.slice_pitch,
            bits: b.as_mut_ptr() as *mut c_void,
        },
    );
    D3D_OK
}

unsafe extern "win64" fn vol_unlock_box(_this: PVolume9) -> HRESULT {
    D3D_OK
}

fn volume9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            vol_qi as *const () as usize,
            com_add_ref::<D3d9Volume> as *const () as usize,
            com_release::<D3d9Volume> as *const () as usize,
            vol_get_device as *const () as usize,
            vol_set_pd as *const () as usize,
            vol_get_pd as *const () as usize,
            vol_free_pd as *const () as usize,
            vol_get_container as *const () as usize,
            vol_get_desc as *const () as usize,
            vol_lock_box as *const () as usize,
            vol_unlock_box as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Textures: IDirect3DTexture9, IDirect3DCubeTexture9, IDirect3DVolumeTexture9 (22 slots)
// ---------------------------------------------------------------------------

enum TexLevels {
    Tex2D(Vec<PSurface9>),
    Cube(Vec<[PSurface9; 6]>),
    Volume(Vec<PVolume9>),
}

struct D3d9Texture {
    device: PDevice9,
    res_type: u32,
    priority: AtomicU32,
    lod: AtomicU32,
    autogen_filter: AtomicU32,
    private: Mutex<PrivateData>,
    levels: TexLevels,
}
unsafe impl Send for D3d9Texture {}
unsafe impl Sync for D3d9Texture {}

impl Drop for D3d9Texture {
    fn drop(&mut self) {
        unsafe {
            match &self.levels {
                TexLevels::Tex2D(v) => {
                    for &s in v {
                        if !s.is_null() {
                            ComObj::release(s);
                        }
                    }
                }
                TexLevels::Cube(v) => {
                    for faces in v {
                        for &s in faces {
                            if !s.is_null() {
                                ComObj::release(s);
                            }
                        }
                    }
                }
                TexLevels::Volume(v) => {
                    for &vol in v {
                        if !vol.is_null() {
                            ComObj::release(vol);
                        }
                    }
                }
            }
        }
    }
}

type PTexture9 = *mut ComObj<D3d9Texture>;

unsafe extern "win64" fn tex_qi(
    this: PTexture9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    let specific = match ComObj::inner(this).res_type {
        D3DRTYPE_CUBETEXTURE => IID_IDirect3DCubeTexture9,
        D3DRTYPE_VOLUMETEXTURE => IID_IDirect3DVolumeTexture9,
        _ => IID_IDirect3DTexture9,
    };
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDirect3DResource9, IID_IDirect3DBaseTexture9, specific],
    )
}

unsafe extern "win64" fn tex_get_device(this: PTexture9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn tex_set_pd(
    this: PTexture9,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_set_private_data(&ComObj::inner(this).private, g, data, size, flags)
}

unsafe extern "win64" fn tex_get_pd(
    this: PTexture9,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_get_private_data(&ComObj::inner(this).private, g, data, size)
}

unsafe extern "win64" fn tex_free_pd(this: PTexture9, g: *const Guid) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_free_private_data(&ComObj::inner(this).private, g)
}

unsafe extern "win64" fn tex_set_priority(this: PTexture9, prio: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.swap(prio, Ordering::AcqRel)
}

unsafe extern "win64" fn tex_get_priority(this: PTexture9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.load(Ordering::Acquire)
}

unsafe extern "win64" fn tex_preload(_this: PTexture9) {}

unsafe extern "win64" fn tex_get_type(this: PTexture9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).res_type
}

unsafe extern "win64" fn tex_set_lod(this: PTexture9, lod: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).lod.swap(lod, Ordering::AcqRel)
}

unsafe extern "win64" fn tex_get_lod(this: PTexture9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).lod.load(Ordering::Acquire)
}

unsafe extern "win64" fn tex_get_level_count(this: PTexture9) -> u32 {
    if this.is_null() {
        return 0;
    }
    match &ComObj::inner(this).levels {
        TexLevels::Tex2D(v) => v.len() as u32,
        TexLevels::Cube(v) => v.len() as u32,
        TexLevels::Volume(v) => v.len() as u32,
    }
}

unsafe extern "win64" fn tex_set_autogen_filter(this: PTexture9, f: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this).autogen_filter.store(f, Ordering::Release);
    D3D_OK
}

unsafe extern "win64" fn tex_get_autogen_filter(this: PTexture9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).autogen_filter.load(Ordering::Acquire)
}

unsafe extern "win64" fn tex_gen_mips(_this: PTexture9) {}

// IDirect3DTexture9 slots 17..21
unsafe extern "win64" fn tex2d_get_level_desc(
    this: PTexture9,
    level: u32,
    out: *mut D3DSURFACE_DESC,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(level as usize) {
            return surf_get_desc(s, out);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn tex2d_get_surface_level(
    this: PTexture9,
    level: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(level as usize) {
            ComObj::add_ref(s);
            std::ptr::write_unaligned(out, s as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn tex2d_lock_rect(
    this: PTexture9,
    level: u32,
    out_locked: *mut D3DLOCKED_RECT,
    rect: *const RECT,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Tex2D(v) = &ComObj::inner(this).levels {
        if let Some(&s) = v.get(level as usize) {
            return surf_lock_rect(s, out_locked, rect, flags);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn tex2d_unlock_rect(this: PTexture9, level: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Tex2D(v) = &ComObj::inner(this).levels {
        if (level as usize) < v.len() {
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn tex_add_dirty(_this: PTexture9, _dirty: *const c_void) -> HRESULT {
    D3D_OK
}

fn tex2d9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tex_qi as *const () as usize,
            com_add_ref::<D3d9Texture> as *const () as usize,
            com_release::<D3d9Texture> as *const () as usize,
            tex_get_device as *const () as usize,
            tex_set_pd as *const () as usize,
            tex_get_pd as *const () as usize,
            tex_free_pd as *const () as usize,
            tex_set_priority as *const () as usize,
            tex_get_priority as *const () as usize,
            tex_preload as *const () as usize,
            tex_get_type as *const () as usize,
            tex_set_lod as *const () as usize,
            tex_get_lod as *const () as usize,
            tex_get_level_count as *const () as usize,
            tex_set_autogen_filter as *const () as usize,
            tex_get_autogen_filter as *const () as usize,
            tex_gen_mips as *const () as usize,
            tex2d_get_level_desc as *const () as usize,
            tex2d_get_surface_level as *const () as usize,
            tex2d_lock_rect as *const () as usize,
            tex2d_unlock_rect as *const () as usize,
            tex_add_dirty as *const () as usize,
        ]
    })
}

// IDirect3DCubeTexture9 slots 17..21
unsafe extern "win64" fn cube_get_level_desc(
    this: PTexture9,
    level: u32,
    out: *mut D3DSURFACE_DESC,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(faces) = v.get(level as usize) {
            return surf_get_desc(faces[0], out);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn cube_get_surface(
    this: PTexture9,
    face: u32,
    level: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() || face >= 6 {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(faces) = v.get(level as usize) {
            let s = faces[face as usize];
            ComObj::add_ref(s);
            std::ptr::write_unaligned(out, s as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn cube_lock_rect(
    this: PTexture9,
    face: u32,
    level: u32,
    out_locked: *mut D3DLOCKED_RECT,
    rect: *const RECT,
    flags: u32,
) -> HRESULT {
    if this.is_null() || face >= 6 {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Cube(v) = &ComObj::inner(this).levels {
        if let Some(faces) = v.get(level as usize) {
            return surf_lock_rect(faces[face as usize], out_locked, rect, flags);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn cube_unlock_rect(this: PTexture9, face: u32, level: u32) -> HRESULT {
    if this.is_null() || face >= 6 {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Cube(v) = &ComObj::inner(this).levels {
        if (level as usize) < v.len() {
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn cube_add_dirty(
    _this: PTexture9,
    _face: u32,
    _rect: *const RECT,
) -> HRESULT {
    D3D_OK
}

fn cube9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tex_qi as *const () as usize,
            com_add_ref::<D3d9Texture> as *const () as usize,
            com_release::<D3d9Texture> as *const () as usize,
            tex_get_device as *const () as usize,
            tex_set_pd as *const () as usize,
            tex_get_pd as *const () as usize,
            tex_free_pd as *const () as usize,
            tex_set_priority as *const () as usize,
            tex_get_priority as *const () as usize,
            tex_preload as *const () as usize,
            tex_get_type as *const () as usize,
            tex_set_lod as *const () as usize,
            tex_get_lod as *const () as usize,
            tex_get_level_count as *const () as usize,
            tex_set_autogen_filter as *const () as usize,
            tex_get_autogen_filter as *const () as usize,
            tex_gen_mips as *const () as usize,
            cube_get_level_desc as *const () as usize,
            cube_get_surface as *const () as usize,
            cube_lock_rect as *const () as usize,
            cube_unlock_rect as *const () as usize,
            cube_add_dirty as *const () as usize,
        ]
    })
}

// IDirect3DVolumeTexture9 slots 17..21
unsafe extern "win64" fn voltex_get_level_desc(
    this: PTexture9,
    level: u32,
    out: *mut D3DVOLUME_DESC,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(level as usize) {
            return vol_get_desc(vol, out);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn voltex_get_volume_level(
    this: PTexture9,
    level: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(level as usize) {
            ComObj::add_ref(vol);
            std::ptr::write_unaligned(out, vol as *mut c_void);
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn voltex_lock_box(
    this: PTexture9,
    level: u32,
    out_box: *mut D3DLOCKED_BOX,
    box_ptr: *const c_void,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Volume(v) = &ComObj::inner(this).levels {
        if let Some(&vol) = v.get(level as usize) {
            return vol_lock_box(vol, out_box, box_ptr, flags);
        }
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn voltex_unlock_box(this: PTexture9, level: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if let TexLevels::Volume(v) = &ComObj::inner(this).levels {
        if (level as usize) < v.len() {
            return D3D_OK;
        }
    }
    D3DERR_INVALIDCALL
}

fn voltex9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tex_qi as *const () as usize,
            com_add_ref::<D3d9Texture> as *const () as usize,
            com_release::<D3d9Texture> as *const () as usize,
            tex_get_device as *const () as usize,
            tex_set_pd as *const () as usize,
            tex_get_pd as *const () as usize,
            tex_free_pd as *const () as usize,
            tex_set_priority as *const () as usize,
            tex_get_priority as *const () as usize,
            tex_preload as *const () as usize,
            tex_get_type as *const () as usize,
            tex_set_lod as *const () as usize,
            tex_get_lod as *const () as usize,
            tex_get_level_count as *const () as usize,
            tex_set_autogen_filter as *const () as usize,
            tex_get_autogen_filter as *const () as usize,
            tex_gen_mips as *const () as usize,
            voltex_get_level_desc as *const () as usize,
            voltex_get_volume_level as *const () as usize,
            voltex_lock_box as *const () as usize,
            voltex_unlock_box as *const () as usize,
            tex_add_dirty as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// VertexBuffer & IndexBuffer (14 slots each)
// ---------------------------------------------------------------------------

enum BufferDesc9 {
    Vertex(D3DVERTEXBUFFER_DESC),
    Index(D3DINDEXBUFFER_DESC),
}

struct D3d9Buffer {
    device: PDevice9,
    desc: BufferDesc9,
    priority: AtomicU32,
    private: Mutex<PrivateData>,
    bytes: Mutex<Vec<u8>>,
}
unsafe impl Send for D3d9Buffer {}
unsafe impl Sync for D3d9Buffer {}

type PBuffer9 = *mut ComObj<D3d9Buffer>;

unsafe extern "win64" fn buf9_qi(
    this: PBuffer9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    let specific = match ComObj::inner(this).desc {
        BufferDesc9::Vertex(_) => IID_IDirect3DVertexBuffer9,
        BufferDesc9::Index(_) => IID_IDirect3DIndexBuffer9,
    };
    qi_helper(this, riid, ppv, &[IID_IDirect3DResource9, specific])
}

unsafe extern "win64" fn buf9_get_device(this: PBuffer9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn buf9_set_pd(
    this: PBuffer9,
    g: *const Guid,
    data: *const c_void,
    size: u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_set_private_data(&ComObj::inner(this).private, g, data, size, flags)
}

unsafe extern "win64" fn buf9_get_pd(
    this: PBuffer9,
    g: *const Guid,
    data: *mut c_void,
    size: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_get_private_data(&ComObj::inner(this).private, g, data, size)
}

unsafe extern "win64" fn buf9_free_pd(this: PBuffer9, g: *const Guid) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    d3d9_free_private_data(&ComObj::inner(this).private, g)
}

unsafe extern "win64" fn buf9_set_priority(this: PBuffer9, prio: u32) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.swap(prio, Ordering::AcqRel)
}

unsafe extern "win64" fn buf9_get_priority(this: PBuffer9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).priority.load(Ordering::Acquire)
}

unsafe extern "win64" fn buf9_preload(_this: PBuffer9) {}

unsafe extern "win64" fn buf9_get_type(this: PBuffer9) -> u32 {
    if this.is_null() {
        return 0;
    }
    match ComObj::inner(this).desc {
        BufferDesc9::Vertex(_) => D3DRTYPE_VERTEXBUFFER,
        BufferDesc9::Index(_) => D3DRTYPE_INDEXBUFFER,
    }
}

unsafe extern "win64" fn buf9_lock(
    this: PBuffer9,
    offset: u32,
    size_to_lock: u32,
    out_data: *mut *mut c_void,
    _flags: u32,
) -> HRESULT {
    write_null_out(out_data);
    if this.is_null() || out_data.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut b = ComObj::inner(this)
        .bytes
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let off = offset as usize;
    let sz = size_to_lock as usize;
    if off > b.len() || (sz != 0 && off.saturating_add(sz) > b.len()) {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out_data, b.as_mut_ptr().add(off) as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn buf9_unlock(_this: PBuffer9) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn buf9_get_desc(this: PBuffer9, out: *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    match ComObj::inner(this).desc {
        BufferDesc9::Vertex(d) => std::ptr::write_unaligned(out as *mut D3DVERTEXBUFFER_DESC, d),
        BufferDesc9::Index(d) => std::ptr::write_unaligned(out as *mut D3DINDEXBUFFER_DESC, d),
    }
    D3D_OK
}

fn buffer9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            buf9_qi as *const () as usize,
            com_add_ref::<D3d9Buffer> as *const () as usize,
            com_release::<D3d9Buffer> as *const () as usize,
            buf9_get_device as *const () as usize,
            buf9_set_pd as *const () as usize,
            buf9_get_pd as *const () as usize,
            buf9_free_pd as *const () as usize,
            buf9_set_priority as *const () as usize,
            buf9_get_priority as *const () as usize,
            buf9_preload as *const () as usize,
            buf9_get_type as *const () as usize,
            buf9_lock as *const () as usize,
            buf9_unlock as *const () as usize,
            buf9_get_desc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// VertexDeclaration, VertexShader, PixelShader (5 slots each)
// ---------------------------------------------------------------------------

struct D3d9VertexDecl {
    device: PDevice9,
    elements: Vec<D3DVERTEXELEMENT9>,
}
unsafe impl Send for D3d9VertexDecl {}
unsafe impl Sync for D3d9VertexDecl {}
type PDecl9 = *mut ComObj<D3d9VertexDecl>;

unsafe extern "win64" fn decl9_qi(this: PDecl9, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DVertexDeclaration9])
}
unsafe extern "win64" fn decl9_get_device(this: PDecl9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn decl9_get_declaration(
    this: PDecl9,
    out_elems: *mut D3DVERTEXELEMENT9,
    out_count: *mut u32,
) -> HRESULT {
    if this.is_null() || out_count.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let elems = &ComObj::inner(this).elements;
    std::ptr::write_unaligned(out_count, elems.len() as u32);
    if !out_elems.is_null() {
        for (i, &e) in elems.iter().enumerate() {
            std::ptr::write_unaligned(out_elems.add(i), e);
        }
    }
    D3D_OK
}
fn decl9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            decl9_qi as *const () as usize,
            com_add_ref::<D3d9VertexDecl> as *const () as usize,
            com_release::<D3d9VertexDecl> as *const () as usize,
            decl9_get_device as *const () as usize,
            decl9_get_declaration as *const () as usize,
        ]
    })
}

struct D3d9Shader {
    device: PDevice9,
    is_pixel: bool,
    function: sm13::Function,
}
unsafe impl Send for D3d9Shader {}
unsafe impl Sync for D3d9Shader {}
type PShader9 = *mut ComObj<D3d9Shader>;

unsafe extern "win64" fn shader9_qi(
    this: PShader9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    let iid = if ComObj::inner(this).is_pixel {
        IID_IDirect3DPixelShader9
    } else {
        IID_IDirect3DVertexShader9
    };
    qi_helper(this, riid, ppv, &[iid])
}
unsafe extern "win64" fn shader9_get_device(this: PShader9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn shader9_get_function(
    this: PShader9,
    out_data: *mut c_void,
    out_size: *mut u32,
) -> HRESULT {
    if this.is_null() || out_size.is_null() {
        return D3DERR_INVALIDCALL;
    }
    sm13::get_function(&ComObj::inner(this).function.bytes, out_data, out_size)
}
fn shader9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            shader9_qi as *const () as usize,
            com_add_ref::<D3d9Shader> as *const () as usize,
            com_release::<D3d9Shader> as *const () as usize,
            shader9_get_device as *const () as usize,
            shader9_get_function as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DStateBlock9 (6 slots)
// ---------------------------------------------------------------------------

struct D3d9StateBlock {
    device: PDevice9,
    render_states: Mutex<HashMap<u32, u32>>,
    sampler_states: Mutex<HashMap<(u32, u32), u32>>,
    tss_states: Mutex<HashMap<(u32, u32), u32>>,
}
unsafe impl Send for D3d9StateBlock {}
unsafe impl Sync for D3d9StateBlock {}
type PStateBlock9 = *mut ComObj<D3d9StateBlock>;

unsafe extern "win64" fn sb9_qi(
    this: PStateBlock9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DStateBlock9])
}
unsafe extern "win64" fn sb9_get_device(this: PStateBlock9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn sb9_capture(this: PStateBlock9) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let (rs, ss, tss) = {
        let st = ComObj::inner(inner.device)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (
            st.render_states.clone(),
            st.sampler_states.clone(),
            st.tss.clone(),
        )
    };
    *inner.render_states.lock().unwrap_or_else(|e| e.into_inner()) = rs;
    *inner.sampler_states.lock().unwrap_or_else(|e| e.into_inner()) = ss;
    *inner.tss_states.lock().unwrap_or_else(|e| e.into_inner()) = tss;
    D3D_OK
}
unsafe extern "win64" fn sb9_apply(this: PStateBlock9) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let inner = ComObj::inner(this);
    let rs = inner.render_states.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ss = inner.sampler_states.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let tss = inner.tss_states.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut st = ComObj::inner(inner.device)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for (k, v) in rs {
        st.render_states.insert(k, v);
    }
    for (k, v) in ss {
        st.sampler_states.insert(k, v);
    }
    for (k, v) in tss {
        st.tss.insert(k, v);
    }
    D3D_OK
}
fn sb9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sb9_qi as *const () as usize,
            com_add_ref::<D3d9StateBlock> as *const () as usize,
            com_release::<D3d9StateBlock> as *const () as usize,
            sb9_get_device as *const () as usize,
            sb9_capture as *const () as usize,
            sb9_apply as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DQuery9 (8 slots)
// ---------------------------------------------------------------------------

struct D3d9Query {
    device: PDevice9,
    query_type: u32,
    signaled: AtomicBool,
}
unsafe impl Send for D3d9Query {}
unsafe impl Sync for D3d9Query {}
type PQuery9 = *mut ComObj<D3d9Query>;

fn query9_data_size(qtype: u32) -> u32 {
    match qtype {
        8 => 4,  // D3DQUERYTYPE_EVENT (BOOL)
        9 => 4,  // D3DQUERYTYPE_OCCLUSION (DWORD)
        10 => 8, // D3DQUERYTYPE_TIMESTAMP (UINT64)
        11 => 4, // D3DQUERYTYPE_TIMESTAMPDISJOINT (BOOL)
        12 => 8, // D3DQUERYTYPE_TIMESTAMPFREQ (UINT64)
        _ => 4,
    }
}

unsafe extern "win64" fn query9_qi(
    this: PQuery9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirect3DQuery9])
}
unsafe extern "win64" fn query9_get_device(this: PQuery9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}
unsafe extern "win64" fn query9_get_type(this: PQuery9) -> u32 {
    if this.is_null() { 0 } else { ComObj::inner(this).query_type }
}
unsafe extern "win64" fn query9_get_data_size(this: PQuery9) -> u32 {
    if this.is_null() { 0 } else { query9_data_size(ComObj::inner(this).query_type) }
}
unsafe extern "win64" fn query9_issue(this: PQuery9, _flags: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this).signaled.store(true, Ordering::Release);
    D3D_OK
}
unsafe extern "win64" fn query9_get_data(
    this: PQuery9,
    data: *mut c_void,
    size: u32,
    _flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let qt = ComObj::inner(this).query_type;
    if !data.is_null() && size > 0 {
        std::ptr::write_bytes(data as *mut u8, 0, size as usize);
        match qt {
            8 if size >= 4 => std::ptr::write_unaligned(data as *mut BOOL, TRUE),
            11 if size >= 4 => std::ptr::write_unaligned(data as *mut BOOL, FALSE),
            12 if size >= 8 => std::ptr::write_unaligned(data as *mut u64, 1_000_000_000u64),
            _ => {}
        }
    }
    S_OK
}
fn query9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            query9_qi as *const () as usize,
            com_add_ref::<D3d9Query> as *const () as usize,
            com_release::<D3d9Query> as *const () as usize,
            query9_get_device as *const () as usize,
            query9_get_type as *const () as usize,
            query9_get_data_size as *const () as usize,
            query9_issue as *const () as usize,
            query9_get_data as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DSwapChain9 / IDirect3DSwapChain9Ex (13 slots)
// ---------------------------------------------------------------------------

struct D3d9SwapChain {
    device: PDevice9,
    is_ex: bool,
    pp: Mutex<D3DPRESENT_PARAMETERS>,
    backbuffers: Mutex<Vec<PSurface9>>,
    present_count: AtomicU32,
}
unsafe impl Send for D3d9SwapChain {}
unsafe impl Sync for D3d9SwapChain {}

impl Drop for D3d9SwapChain {
    fn drop(&mut self) {
        let bbs = {
            let mut g = self.backbuffers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        unsafe {
            for bb in bbs {
                if !bb.is_null() {
                    ComObj::release(bb);
                }
            }
        }
    }
}
type PSwapChain9 = *mut ComObj<D3d9SwapChain>;

unsafe extern "win64" fn sc9_qi(
    this: PSwapChain9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    if ComObj::inner(this).is_ex {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDirect3DSwapChain9, IID_IDirect3DSwapChain9Ex],
        )
    } else {
        qi_helper(this, riid, ppv, &[IID_IDirect3DSwapChain9])
    }
}

unsafe extern "win64" fn sc9_present(
    this: PSwapChain9,
    _src: *const RECT,
    _dst: *const RECT,
    _wnd: HWND,
    _dirty: *const c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .present_count
        .fetch_add(1, Ordering::AcqRel);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_front_buffer_data(
    _this: PSwapChain9,
    dst: *mut c_void,
) -> HRESULT {
    if dst.is_null() {
        return D3DERR_INVALIDCALL;
    }
    D3D_OK
}

unsafe extern "win64" fn sc9_get_back_buffer(
    this: PSwapChain9,
    index: u32,
    _bb_type: u32,
    out_surf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let surf = {
        let g = ComObj::inner(this)
            .backbuffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.get(index as usize).copied()
    };
    let Some(s) = surf else {
        return D3DERR_INVALIDCALL;
    };
    ComObj::add_ref(s);
    std::ptr::write_unaligned(out_surf, s as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_raster_status(
    _this: PSwapChain9,
    out: *mut D3DRASTER_STATUS,
) -> HRESULT {
    if out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(
        out,
        D3DRASTER_STATUS {
            in_vblank: FALSE,
            scan_line: 0,
        },
    );
    D3D_OK
}

unsafe extern "win64" fn sc9_get_display_mode(
    this: PSwapChain9,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = current_display_mode(0);
    std::ptr::write_unaligned(out, m);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_device(this: PSwapChain9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d = ComObj::inner(this).device;
    ComObj::add_ref(d);
    std::ptr::write_unaligned(out, d as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_present_parameters(
    this: PSwapChain9,
    out: *mut D3DPRESENT_PARAMETERS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let pp = *ComObj::inner(this)
        .pp
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, pp);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_last_present_count(
    this: PSwapChain9,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let n = ComObj::inner(this).present_count.load(Ordering::Acquire);
    std::ptr::write_unaligned(out, n);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_present_stats(
    this: PSwapChain9,
    out: *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_bytes(out as *mut u8, 0, 32);
    let n = ComObj::inner(this).present_count.load(Ordering::Acquire);
    std::ptr::write_unaligned(out as *mut u32, n);
    D3D_OK
}

unsafe extern "win64" fn sc9_get_display_mode_ex(
    _this: PSwapChain9,
    out_mode: *mut D3DDISPLAYMODEEX,
    out_rot: *mut u32,
) -> HRESULT {
    if out_mode.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = current_display_mode(0);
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
        std::ptr::write_unaligned(out_rot, 1); // D3DDISPLAYROTATION_IDENTITY
    }
    D3D_OK
}

fn swapchain9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc9_qi as *const () as usize,
            com_add_ref::<D3d9SwapChain> as *const () as usize,
            com_release::<D3d9SwapChain> as *const () as usize,
            sc9_present as *const () as usize,
            sc9_get_front_buffer_data as *const () as usize,
            sc9_get_back_buffer as *const () as usize,
            sc9_get_raster_status as *const () as usize,
            sc9_get_display_mode as *const () as usize,
            sc9_get_device as *const () as usize,
            sc9_get_present_parameters as *const () as usize,
            sc9_get_last_present_count as *const () as usize,
            sc9_get_present_stats as *const () as usize,
            sc9_get_display_mode_ex as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDirect3DDevice9 / IDirect3DDevice9Ex (134 vtable slots)
// ---------------------------------------------------------------------------

struct StreamBinding {
    vb: *mut c_void,
    offset: u32,
    stride: u32,
    freq: u32,
}

impl Default for StreamBinding {
    fn default() -> Self {
        Self {
            vb: std::ptr::null_mut(),
            offset: 0,
            stride: 0,
            freq: 1,
        }
    }
}

struct Device9State {
    render_targets: [*mut c_void; 4],
    depth_stencil: *mut c_void,
    textures: HashMap<u32, *mut c_void>,
    vertex_decl: *mut c_void,
    use_fvf: bool,
    fvf: u32,
    vs: *mut c_void,
    ps: *mut c_void,
    indices: *mut c_void,
    streams: [StreamBinding; 16],
    viewport: D3DVIEWPORT9,
    scissor: RECT,
    transforms: HashMap<u32, D3DMATRIX>,
    material: D3DMATERIAL9,
    lights: HashMap<u32, (D3DLIGHT9, bool)>,
    clip_planes: [[f32; 4]; 6],
    clip_status: [u32; 2],
    render_states: HashMap<u32, u32>,
    tss: HashMap<(u32, u32), u32>,
    sampler_states: HashMap<(u32, u32), u32>,
    vs_const_f: [[f32; 4]; 256],
    vs_const_i: [[i32; 4]; 16],
    vs_const_b: [BOOL; 16],
    ps_const_f: [[f32; 4]; 224],
    ps_const_i: [[i32; 4]; 16],
    ps_const_b: [BOOL; 16],
    gamma_ramp: D3DGAMMARAMP,
    palettes: HashMap<u32, Vec<u32>>,
    current_palette: u32,
    in_scene: bool,
    npatch_mode: f32,
    sw_vp: bool,
    cursor_visible: bool,
    recording_sb: bool,
    draw_calls: u64,
}
unsafe impl Send for Device9State {}
unsafe impl Sync for Device9State {}

impl Device9State {
    fn new(w: u32, h: u32) -> Self {
        let mut transforms = HashMap::new();
        let ident = D3DMATRIX::identity();
        transforms.insert(2, ident); // VIEW
        transforms.insert(3, ident); // PROJECTION
        transforms.insert(256, ident); // WORLD
        let mut gamma = D3DGAMMARAMP::default();
        for i in 0..256 {
            let v = (i as u16) << 8;
            gamma.red[i] = v;
            gamma.green[i] = v;
            gamma.blue[i] = v;
        }
        Self {
            render_targets: [std::ptr::null_mut(); 4],
            depth_stencil: std::ptr::null_mut(),
            textures: HashMap::new(),
            vertex_decl: std::ptr::null_mut(),
            use_fvf: false,
            fvf: 0,
            vs: std::ptr::null_mut(),
            ps: std::ptr::null_mut(),
            indices: std::ptr::null_mut(),
            streams: std::array::from_fn(|_| StreamBinding::default()),
            viewport: D3DVIEWPORT9 {
                x: 0,
                y: 0,
                width: w.max(1),
                height: h.max(1),
                min_z: 0.0,
                max_z: 1.0,
            },
            scissor: RECT::new(0, 0, w.max(1) as i32, h.max(1) as i32),
            transforms,
            material: D3DMATERIAL9::default(),
            lights: HashMap::new(),
            clip_planes: [[0.0; 4]; 6],
            clip_status: [0, 0xFFFF_FFFF],
            render_states: HashMap::new(),
            tss: HashMap::new(),
            sampler_states: HashMap::new(),
            vs_const_f: [[0.0; 4]; 256],
            vs_const_i: [[0; 4]; 16],
            vs_const_b: [FALSE; 16],
            ps_const_f: [[0.0; 4]; 224],
            ps_const_i: [[0; 4]; 16],
            ps_const_b: [FALSE; 16],
            gamma_ramp: gamma,
            palettes: HashMap::new(),
            current_palette: 0,
            in_scene: false,
            npatch_mode: 0.0,
            sw_vp: false,
            cursor_visible: false,
            recording_sb: false,
            draw_calls: 0,
        }
    }

    fn take_all_ptrs(&mut self) -> Vec<*mut c_void> {
        let mut v = Vec::new();
        for p in &mut self.render_targets {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                v.push(old);
            }
        }
        let mut take1 = |p: &mut *mut c_void| {
            let old = std::mem::replace(p, std::ptr::null_mut());
            if !old.is_null() {
                v.push(old);
            }
        };
        take1(&mut self.depth_stencil);
        take1(&mut self.vertex_decl);
        take1(&mut self.vs);
        take1(&mut self.ps);
        take1(&mut self.indices);
        for s in &mut self.streams {
            let old = std::mem::replace(&mut s.vb, std::ptr::null_mut());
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

pub(super) struct D3d9Device {
    native: bool,
    d3d9: *mut c_void,
    is_ex: bool,
    creation: D3DDEVICE_CREATION_PARAMETERS,
    swapchains: Mutex<Vec<PSwapChain9>>,
    gpu_priority: AtomicI32,
    max_frame_latency: AtomicU32,
    state: Mutex<Device9State>,
}
unsafe impl Send for D3d9Device {}
unsafe impl Sync for D3d9Device {}

impl Drop for D3d9Device {
    fn drop(&mut self) {
        let ptrs = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.take_all_ptrs()
        };
        let scs = {
            let mut g = self.swapchains.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        unsafe {
            for p in ptrs {
                com_call_release(p);
            }
            for sc in scs {
                if !sc.is_null() {
                    ComObj::release(sc);
                }
            }
            if !self.d3d9.is_null() {
                com_call_release(self.d3d9);
            }
        }
    }
}

pub(super) type PDevice9 = *mut ComObj<D3d9Device>;

pub(super) unsafe fn create_device9_obj(
    d3d9: *mut c_void,
    is_ex: bool,
    adapter: u32,
    device_type: u32,
    focus_window: HWND,
    behavior_flags: u32,
    pp_ptr: *mut D3DPRESENT_PARAMETERS,
    out_dev: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_dev);
    if pp_ptr.is_null() || out_dev.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut pp = std::ptr::read_unaligned(pp_ptr);
    let mode = current_display_mode(adapter);
    if pp.back_buffer_width == 0 {
        pp.back_buffer_width = mode.width;
    }
    if pp.back_buffer_height == 0 {
        pp.back_buffer_height = mode.height;
    }
    if pp.back_buffer_format == 0 {
        pp.back_buffer_format = D3DFMT_X8R8G8B8;
    }
    if pp.back_buffer_count == 0 {
        pp.back_buffer_count = 1;
    }
    std::ptr::write_unaligned(pp_ptr, pp);

    com_call_add_ref(d3d9);
    let dev = ComObj::new(
        device9_vtbl(),
        D3d9Device {
            native: sm13::enable_device(),
            d3d9,
            is_ex,
            creation: D3DDEVICE_CREATION_PARAMETERS {
                adapter_ordinal: adapter,
                device_type,
                focus_window,
                behavior_flags,
            },
            swapchains: Mutex::new(Vec::new()),
            gpu_priority: AtomicI32::new(0),
            max_frame_latency: AtomicU32::new(3),
            state: Mutex::new(Device9State::new(pp.back_buffer_width, pp.back_buffer_height)),
        },
    );

    // Create implicit swapchain 0 + backbuffer(s) + optional auto depth-stencil
    let mut bbs = Vec::with_capacity(pp.back_buffer_count as usize);
    for _ in 0..pp.back_buffer_count.min(4) {
        bbs.push(new_surface_raw(
            dev,
            std::ptr::null_mut(),
            pp.back_buffer_width,
            pp.back_buffer_height,
            pp.back_buffer_format,
            D3DUSAGE_RENDERTARGET,
            D3DPOOL_DEFAULT,
            pp.multi_sample_type,
            pp.multi_sample_quality,
        ));
    }
    let bb0 = bbs[0];
    ComObj::add_ref(bb0);

    let sc0 = ComObj::new(
        swapchain9_vtbl(),
        D3d9SwapChain {
            device: dev,
            is_ex,
            pp: Mutex::new(pp),
            backbuffers: Mutex::new(bbs),
            present_count: AtomicU32::new(0),
        },
    );
    ComObj::inner(dev)
        .swapchains
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(sc0);

    let ds = if pp.enable_auto_depth_stencil != FALSE {
        let fmt = if pp.auto_depth_stencil_format == 0 {
            D3DFMT_D24S8
        } else {
            pp.auto_depth_stencil_format
        };
        new_surface_raw(
            dev,
            std::ptr::null_mut(),
            pp.back_buffer_width,
            pp.back_buffer_height,
            fmt,
            D3DUSAGE_DEPTHSTENCIL,
            D3DPOOL_DEFAULT,
            pp.multi_sample_type,
            pp.multi_sample_quality,
        ) as *mut c_void
    } else {
        std::ptr::null_mut()
    };

    {
        let mut st = ComObj::inner(dev)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.render_targets[0] = bb0 as *mut c_void;
        st.depth_stencil = ds;
    }

    std::ptr::write_unaligned(out_dev, dev as *mut c_void);
    D3D_OK
}

// Re-check: let's remove the extra `ComObj::add_ref(dev)` / `ComObj::release(dev)` in D3d9 children right now!
// Let's write device.rs cleanly without child->device strong COM ref cycles!

unsafe extern "win64" fn dev_qi(
    this: PDevice9,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return D3DERR_INVALIDCALL;
    }
    if ComObj::inner(this).is_ex {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IDirect3DDevice9, IID_IDirect3DDevice9Ex],
        )
    } else {
        qi_helper(this, riid, ppv, &[IID_IDirect3DDevice9])
    }
}

unsafe extern "win64" fn dev_test_cooperative_level(_this: PDevice9) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_get_available_texture_mem(_this: PDevice9) -> u32 {
    let vram = mtl::device()
        .map(|d| d.reported_vram())
        .unwrap_or(2u64 << 30);
    vram.min(0xFFF0_0000) as u32
}

unsafe extern "win64" fn dev_evict_managed_resources(_this: PDevice9) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_get_direct3d(this: PDevice9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let d3d = ComObj::inner(this).d3d9;
    com_call_add_ref(d3d);
    std::ptr::write_unaligned(out, d3d);
    D3D_OK
}

unsafe extern "win64" fn dev_get_device_caps(this: PDevice9, out: *mut D3DCAPS9) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let c = ComObj::inner(this).creation;
    std::ptr::write_unaligned(out, build_d3dcaps9(c.adapter_ordinal, c.device_type));
    D3D_OK
}

unsafe extern "win64" fn dev_get_display_mode(
    this: PDevice9,
    _swapchain: u32,
    out: *mut D3DDISPLAYMODE,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let ad = ComObj::inner(this).creation.adapter_ordinal;
    std::ptr::write_unaligned(out, current_display_mode(ad));
    D3D_OK
}

unsafe extern "win64" fn dev_get_creation_params(
    this: PDevice9,
    out: *mut D3DDEVICE_CREATION_PARAMETERS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).creation);
    D3D_OK
}

unsafe extern "win64" fn dev_set_cursor_props(
    _this: PDevice9,
    _x_hot: u32,
    _y_hot: u32,
    _cursor_bitmap: *mut c_void,
) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_set_cursor_pos(_this: PDevice9, _x: i32, _y: i32, _flags: u32) {}

unsafe extern "win64" fn dev_show_cursor(this: PDevice9, show: BOOL) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = st.cursor_visible;
    st.cursor_visible = show != 0;
    if prev { TRUE } else { FALSE }
}

unsafe extern "win64" fn dev_create_additional_swapchain(
    this: PDevice9,
    pp_ptr: *mut D3DPRESENT_PARAMETERS,
    out_sc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_sc);
    if this.is_null() || pp_ptr.is_null() || out_sc.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut pp = std::ptr::read_unaligned(pp_ptr);
    let mode = current_display_mode(ComObj::inner(this).creation.adapter_ordinal);
    if pp.back_buffer_width == 0 {
        pp.back_buffer_width = mode.width;
    }
    if pp.back_buffer_height == 0 {
        pp.back_buffer_height = mode.height;
    }
    if pp.back_buffer_format == 0 {
        pp.back_buffer_format = D3DFMT_X8R8G8B8;
    }
    if pp.back_buffer_count == 0 {
        pp.back_buffer_count = 1;
    }
    std::ptr::write_unaligned(pp_ptr, pp);
    let mut bbs = Vec::new();
    for _ in 0..pp.back_buffer_count.min(4) {
        bbs.push(new_surface_raw(
            this,
            std::ptr::null_mut(),
            pp.back_buffer_width,
            pp.back_buffer_height,
            pp.back_buffer_format,
            D3DUSAGE_RENDERTARGET,
            D3DPOOL_DEFAULT,
            pp.multi_sample_type,
            pp.multi_sample_quality,
        ));
    }
    let sc = ComObj::new(
        swapchain9_vtbl(),
        D3d9SwapChain {
            device: this,
            is_ex: ComObj::inner(this).is_ex,
            pp: Mutex::new(pp),
            backbuffers: Mutex::new(bbs),
            present_count: AtomicU32::new(0),
        },
    );
    std::ptr::write_unaligned(out_sc, sc as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_get_swapchain(
    this: PDevice9,
    index: u32,
    out_sc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_sc);
    if this.is_null() || out_sc.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sc = {
        let g = ComObj::inner(this)
            .swapchains
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.get(index as usize).copied()
    };
    let Some(s) = sc else {
        return D3DERR_INVALIDCALL;
    };
    ComObj::add_ref(s);
    std::ptr::write_unaligned(out_sc, s as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_get_num_swapchains(this: PDevice9) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .swapchains
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len() as u32
}

unsafe extern "win64" fn dev_reset(this: PDevice9, pp_ptr: *mut D3DPRESENT_PARAMETERS) -> HRESULT {
    if this.is_null() || pp_ptr.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut pp = std::ptr::read_unaligned(pp_ptr);
    let mode = current_display_mode(ComObj::inner(this).creation.adapter_ordinal);
    if pp.back_buffer_width == 0 {
        pp.back_buffer_width = mode.width;
    }
    if pp.back_buffer_height == 0 {
        pp.back_buffer_height = mode.height;
    }
    if pp.back_buffer_format == 0 {
        pp.back_buffer_format = D3DFMT_X8R8G8B8;
    }
    if pp.back_buffer_count == 0 {
        pp.back_buffer_count = 1;
    }
    std::ptr::write_unaligned(pp_ptr, pp);

    let new_bb = new_surface_raw(
        this,
        std::ptr::null_mut(),
        pp.back_buffer_width,
        pp.back_buffer_height,
        pp.back_buffer_format,
        D3DUSAGE_RENDERTARGET,
        D3DPOOL_DEFAULT,
        pp.multi_sample_type,
        pp.multi_sample_quality,
    );
    let old_bbs = {
        let scs = ComObj::inner(this)
            .swapchains
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(&sc0) = scs.first() {
            *ComObj::inner(sc0).pp.lock().unwrap_or_else(|e| e.into_inner()) = pp;
            let mut bbg = ComObj::inner(sc0)
                .backbuffers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *bbg, vec![new_bb])
        } else {
            Vec::new()
        }
    };
    ComObj::add_ref(new_bb);
    let old_rt0 = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.viewport = D3DVIEWPORT9 {
            x: 0,
            y: 0,
            width: pp.back_buffer_width,
            height: pp.back_buffer_height,
            min_z: 0.0,
            max_z: 1.0,
        };
        st.scissor = RECT::new(0, 0, pp.back_buffer_width as i32, pp.back_buffer_height as i32);
        std::mem::replace(&mut st.render_targets[0], new_bb as *mut c_void)
    };
    if !old_rt0.is_null() {
        com_call_release(old_rt0);
    }
    for old in old_bbs {
        if !old.is_null() {
            ComObj::release(old);
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_present(
    this: PDevice9,
    src: *const RECT,
    dst: *const RECT,
    wnd: HWND,
    dirty: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sc0 = {
        let g = ComObj::inner(this)
            .swapchains
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.first().copied()
    };
    if let Some(sc) = sc0 {
        sc9_present(sc, src, dst, wnd, dirty, 0)
    } else {
        D3D_OK
    }
}

unsafe extern "win64" fn dev_get_back_buffer(
    this: PDevice9,
    swapchain: u32,
    back_buffer: u32,
    bb_type: u32,
    out_surf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sc = {
        let g = ComObj::inner(this)
            .swapchains
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.get(swapchain as usize).copied()
    };
    let Some(s) = sc else {
        return D3DERR_INVALIDCALL;
    };
    sc9_get_back_buffer(s, back_buffer, bb_type, out_surf)
}

unsafe extern "win64" fn dev_get_raster_status(
    this: PDevice9,
    _swapchain: u32,
    out: *mut D3DRASTER_STATUS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, D3DRASTER_STATUS { in_vblank: FALSE, scan_line: 0 });
    D3D_OK
}

unsafe extern "win64" fn dev_set_dialog_box_mode(_this: PDevice9, _enable: BOOL) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_set_gamma_ramp(
    this: PDevice9,
    _swapchain: u32,
    _flags: u32,
    ramp: *const D3DGAMMARAMP,
) {
    if !this.is_null() && !ramp.is_null() {
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gamma_ramp = std::ptr::read_unaligned(ramp);
    }
}

unsafe extern "win64" fn dev_get_gamma_ramp(
    this: PDevice9,
    _swapchain: u32,
    out: *mut D3DGAMMARAMP,
) {
    if !this.is_null() && !out.is_null() {
        let r = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .gamma_ramp;
        std::ptr::write_unaligned(out, r);
    }
}

unsafe fn calc_mip_count(max_dim: u32, levels: u32) -> u32 {
    if levels != 0 {
        levels.min(16)
    } else {
        (32 - max_dim.max(1).leading_zeros()).max(1)
    }
}

unsafe extern "win64" fn dev_create_texture(
    this: PDevice9,
    width: u32,
    height: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out_tex: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || width == 0 || height == 0 || out_tex.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mips = calc_mip_count(width.max(height), levels);
    let mut surfs = Vec::with_capacity(mips as usize);
    let mut w = width;
    let mut h = height;
    for _ in 0..mips {
        surfs.push(new_surface_raw(this, std::ptr::null_mut(), w, h, format, usage, pool, 0, 0));
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    let obj = ComObj::new(
        tex2d9_vtbl(),
        D3d9Texture {
            device: this,
            res_type: D3DRTYPE_TEXTURE,
            priority: AtomicU32::new(0),
            lod: AtomicU32::new(0),
            autogen_filter: AtomicU32::new(2),
            private: Mutex::new(PrivateData::default()),
            levels: TexLevels::Tex2D(surfs),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_volume_texture(
    this: PDevice9,
    width: u32,
    height: u32,
    depth: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out_tex: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || width == 0 || height == 0 || depth == 0 || out_tex.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mips = calc_mip_count(width.max(height).max(depth), levels);
    let mut vols = Vec::with_capacity(mips as usize);
    let mut w = width;
    let mut h = height;
    let mut d = depth;
    for _ in 0..mips {
        vols.push(new_volume_raw(this, w, h, d, format, usage, pool));
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        d = (d / 2).max(1);
    }
    let obj = ComObj::new(
        voltex9_vtbl(),
        D3d9Texture {
            device: this,
            res_type: D3DRTYPE_VOLUMETEXTURE,
            priority: AtomicU32::new(0),
            lod: AtomicU32::new(0),
            autogen_filter: AtomicU32::new(2),
            private: Mutex::new(PrivateData::default()),
            levels: TexLevels::Volume(vols),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_cube_texture(
    this: PDevice9,
    edge: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out_tex: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_tex);
    if this.is_null() || edge == 0 || out_tex.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mips = calc_mip_count(edge, levels);
    let mut cube_levels = Vec::with_capacity(mips as usize);
    let mut e = edge;
    for _ in 0..mips {
        let faces = std::array::from_fn(|_| {
            new_surface_raw(this, std::ptr::null_mut(), e, e, format, usage, pool, 0, 0)
        });
        cube_levels.push(faces);
        e = (e / 2).max(1);
    }
    let obj = ComObj::new(
        cube9_vtbl(),
        D3d9Texture {
            device: this,
            res_type: D3DRTYPE_CUBETEXTURE,
            priority: AtomicU32::new(0),
            lod: AtomicU32::new(0),
            autogen_filter: AtomicU32::new(2),
            private: Mutex::new(PrivateData::default()),
            levels: TexLevels::Cube(cube_levels),
        },
    );
    std::ptr::write_unaligned(out_tex, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_vertex_buffer(
    this: PDevice9,
    length: u32,
    usage: u32,
    fvf: u32,
    pool: u32,
    out_vb: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_vb);
    if this.is_null() || length == 0 || out_vb.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let len = (length as usize).min(256 * 1024 * 1024);
    let obj = ComObj::new(
        buffer9_vtbl(),
        D3d9Buffer {
            device: this,
            desc: BufferDesc9::Vertex(D3DVERTEXBUFFER_DESC {
                format: D3DFMT_VERTEXDATA,
                res_type: D3DRTYPE_VERTEXBUFFER,
                usage,
                pool,
                size: length,
                fvf,
            }),
            priority: AtomicU32::new(0),
            private: Mutex::new(PrivateData::default()),
            bytes: Mutex::new(vec![0u8; len]),
        },
    );
    std::ptr::write_unaligned(out_vb, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_index_buffer(
    this: PDevice9,
    length: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out_ib: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_ib);
    if this.is_null() || length == 0 || out_ib.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let len = (length as usize).min(256 * 1024 * 1024);
    let obj = ComObj::new(
        buffer9_vtbl(),
        D3d9Buffer {
            device: this,
            desc: BufferDesc9::Index(D3DINDEXBUFFER_DESC {
                format,
                res_type: D3DRTYPE_INDEXBUFFER,
                usage,
                pool,
                size: length,
            }),
            priority: AtomicU32::new(0),
            private: Mutex::new(PrivateData::default()),
            bytes: Mutex::new(vec![0u8; len]),
        },
    );
    std::ptr::write_unaligned(out_ib, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_render_target(
    this: PDevice9,
    width: u32,
    height: u32,
    format: u32,
    ms_type: u32,
    ms_quality: u32,
    _lockable: BOOL,
    out_surf: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || width == 0 || height == 0 || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let s = new_surface_raw(
        this,
        std::ptr::null_mut(),
        width,
        height,
        format,
        D3DUSAGE_RENDERTARGET,
        D3DPOOL_DEFAULT,
        ms_type,
        ms_quality,
    );
    std::ptr::write_unaligned(out_surf, s as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_create_depth_stencil_surface(
    this: PDevice9,
    width: u32,
    height: u32,
    format: u32,
    ms_type: u32,
    ms_quality: u32,
    _discard: BOOL,
    out_surf: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || width == 0 || height == 0 || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let s = new_surface_raw(
        this,
        std::ptr::null_mut(),
        width,
        height,
        format,
        D3DUSAGE_DEPTHSTENCIL,
        D3DPOOL_DEFAULT,
        ms_type,
        ms_quality,
    );
    std::ptr::write_unaligned(out_surf, s as *mut c_void);
    D3D_OK
}

unsafe fn copy_surface_bytes(src: *mut c_void, dst: *mut c_void) -> HRESULT {
    let (Some(s), Some(d)) = (
        ComObj::<D3d9Surface>::from_iface(src, surface9_vtbl()),
        ComObj::<D3d9Surface>::from_iface(dst, surface9_vtbl()),
    ) else {
        return D3DERR_INVALIDCALL;
    };
    if src == dst {
        return D3D_OK;
    }
    let data = s.inner.pixels.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut dst_px = d.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
    let n = data.len().min(dst_px.len());
    dst_px[..n].copy_from_slice(&data[..n]);
    D3D_OK
}

unsafe extern "win64" fn dev_update_surface(
    _this: PDevice9,
    src: *mut c_void,
    _src_rect: *const RECT,
    dst: *mut c_void,
    _dst_pt: *const c_void,
) -> HRESULT {
    copy_surface_bytes(src, dst)
}

unsafe extern "win64" fn dev_update_texture(
    _this: PDevice9,
    src: *mut c_void,
    dst: *mut c_void,
) -> HRESULT {
    if src.is_null() || dst.is_null() {
        return D3DERR_INVALIDCALL;
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_rt_data(
    _this: PDevice9,
    rt: *mut c_void,
    dst: *mut c_void,
) -> HRESULT {
    copy_surface_bytes(rt, dst)
}

unsafe extern "win64" fn dev_get_front_buffer_data(
    _this: PDevice9,
    _sc: u32,
    dst: *mut c_void,
) -> HRESULT {
    if dst.is_null() { D3DERR_INVALIDCALL } else { D3D_OK }
}

unsafe extern "win64" fn dev_stretch_rect(
    _this: PDevice9,
    src: *mut c_void,
    _src_rect: *const RECT,
    dst: *mut c_void,
    _dst_rect: *const RECT,
    _filter: u32,
) -> HRESULT {
    copy_surface_bytes(src, dst)
}

unsafe extern "win64" fn dev_color_fill(
    _this: PDevice9,
    surf: *mut c_void,
    _rect: *const RECT,
    color: u32,
) -> HRESULT {
    let Some(s) = ComObj::<D3d9Surface>::from_iface(surf, surface9_vtbl()) else {
        return D3DERR_INVALIDCALL;
    };
    let c = color.to_le_bytes();
    let mut px = s.inner.pixels.lock().unwrap_or_else(|e| e.into_inner());
    for chunk in px.chunks_exact_mut(4) {
        chunk.copy_from_slice(&c);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_create_offscreen_plain_surface(
    this: PDevice9,
    width: u32,
    height: u32,
    format: u32,
    pool: u32,
    out_surf: *mut *mut c_void,
    _shared: *mut HANDLE,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || width == 0 || height == 0 || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let s = new_surface_raw(this, std::ptr::null_mut(), width, height, format, 0, pool, 0, 0);
    std::ptr::write_unaligned(out_surf, s as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_set_rt(this: PDevice9, idx: u32, surf: *mut c_void) -> HRESULT {
    if this.is_null() || idx >= 4 || (idx == 0 && surf.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    if !surf.is_null() {
        com_call_add_ref(surf);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if idx == 0 && ComObj::inner(this).native {
            if let Some(obj) = ComObj::<D3d9Surface>::from_iface(surf, surface9_vtbl()) {
                let d = obj.inner.desc;
                st.viewport = sm13::full_viewport(d.width, d.height);
                st.scissor = RECT { left: 0, top: 0, right: d.width as i32, bottom: d.height as i32 };
            }
        }
        std::mem::replace(&mut st.render_targets[idx as usize], surf)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_rt(
    this: PDevice9,
    idx: u32,
    out_surf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || idx >= 4 || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .render_targets[idx as usize];
    if p.is_null() {
        return D3DERR_NOTFOUND;
    }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out_surf, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_ds(this: PDevice9, surf: *mut c_void) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !surf.is_null() {
        com_call_add_ref(surf);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.depth_stencil, surf)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_ds(this: PDevice9, out_surf: *mut *mut c_void) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || out_surf.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .depth_stencil;
    if p.is_null() {
        return D3DERR_NOTFOUND;
    }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out_surf, p);
    D3D_OK
}

unsafe extern "win64" fn dev_begin_scene(this: PDevice9) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.in_scene {
        return D3DERR_INVALIDCALL;
    }
    st.in_scene = true;
    D3D_OK
}

unsafe extern "win64" fn dev_end_scene(this: PDevice9) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.in_scene {
        return D3DERR_INVALIDCALL;
    }
    st.in_scene = false;
    D3D_OK
}

unsafe extern "win64" fn dev_clear_impl(
    this: PDevice9,
    count: u32,
    rects: *const c_void,
    flags: u32,
    color: u32,
    _z: f32,
    _stencil: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if ComObj::inner(this).native {
        return native::clear(this, count, rects, flags, color)
            .map_or_else(|e| sm13::fail("D3D9 Clear", e), |_| D3D_OK);
    }
    if (flags & 1) != 0 {
        let rt0 = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .render_targets[0];
        if !rt0.is_null() {
            let _ = dev_color_fill(this, rt0, std::ptr::null(), color);
        }
    }
    D3D_OK
}
crate::win64_bridge!(fn dev_clear_impl(PDevice9, u32, *const c_void, u32, u32, f32, u32) -> HRESULT);

unsafe extern "win64" fn dev_set_transform(
    this: PDevice9,
    state: u32,
    mat: *const D3DMATRIX,
) -> HRESULT {
    if this.is_null() || mat.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transforms
        .insert(state, std::ptr::read_unaligned(mat));
    D3D_OK
}

unsafe extern "win64" fn dev_get_transform(
    this: PDevice9,
    state: u32,
    out: *mut D3DMATRIX,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transforms
        .get(&state)
        .copied()
        .unwrap_or_else(D3DMATRIX::identity);
    std::ptr::write_unaligned(out, m);
    D3D_OK
}

unsafe extern "win64" fn dev_multiply_transform(
    this: PDevice9,
    state: u32,
    mat: *const D3DMATRIX,
) -> HRESULT {
    if this.is_null() || mat.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let rhs = std::ptr::read_unaligned(mat);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let lhs = st.transforms.get(&state).copied().unwrap_or_else(D3DMATRIX::identity);
    let mut res = D3DMATRIX { m: [[0.0; 4]; 4] };
    for r in 0..4 {
        for c in 0..4 {
            let mut sum = 0.0f32;
            for k in 0..4 {
                sum += lhs.m[r][k] * rhs.m[k][c];
            }
            res.m[r][c] = sum;
        }
    }
    st.transforms.insert(state, res);
    D3D_OK
}

unsafe extern "win64" fn dev_set_viewport(this: PDevice9, vp: *const D3DVIEWPORT9) -> HRESULT {
    if this.is_null() || vp.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport = std::ptr::read_unaligned(vp);
    D3D_OK
}

unsafe extern "win64" fn dev_get_viewport(this: PDevice9, out: *mut D3DVIEWPORT9) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let vp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport;
    std::ptr::write_unaligned(out, vp);
    D3D_OK
}

unsafe extern "win64" fn dev_set_material(this: PDevice9, mat: *const D3DMATERIAL9) -> HRESULT {
    if this.is_null() || mat.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .material = std::ptr::read_unaligned(mat);
    D3D_OK
}

unsafe extern "win64" fn dev_get_material(this: PDevice9, out: *mut D3DMATERIAL9) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .material;
    std::ptr::write_unaligned(out, m);
    D3D_OK
}

unsafe extern "win64" fn dev_set_light(
    this: PDevice9,
    idx: u32,
    light: *const D3DLIGHT9,
) -> HRESULT {
    if this.is_null() || light.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let l = std::ptr::read_unaligned(light);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let enabled = st.lights.get(&idx).map(|x| x.1).unwrap_or(false);
    st.lights.insert(idx, (l, enabled));
    D3D_OK
}

unsafe extern "win64" fn dev_get_light(
    this: PDevice9,
    idx: u32,
    out: *mut D3DLIGHT9,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let Some((l, _)) = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lights
        .get(&idx)
        .copied()
    else {
        return D3DERR_INVALIDCALL;
    };
    std::ptr::write_unaligned(out, l);
    D3D_OK
}

unsafe extern "win64" fn dev_light_enable(this: PDevice9, idx: u32, enable: BOOL) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = st.lights.entry(idx).or_insert((D3DLIGHT9::default(), false));
    entry.1 = enable != 0;
    D3D_OK
}

unsafe extern "win64" fn dev_get_light_enable(
    this: PDevice9,
    idx: u32,
    out: *mut BOOL,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let en = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lights
        .get(&idx)
        .map(|x| x.1)
        .unwrap_or(false);
    std::ptr::write_unaligned(out, if en { TRUE } else { FALSE });
    D3D_OK
}

unsafe extern "win64" fn dev_set_clip_plane(
    this: PDevice9,
    idx: u32,
    plane: *const [f32; 4],
) -> HRESULT {
    if this.is_null() || idx >= 6 || plane.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clip_planes[idx as usize] = std::ptr::read_unaligned(plane);
    D3D_OK
}

unsafe extern "win64" fn dev_get_clip_plane(
    this: PDevice9,
    idx: u32,
    out: *mut [f32; 4],
) -> HRESULT {
    if this.is_null() || idx >= 6 || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clip_planes[idx as usize];
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_render_state(
    this: PDevice9,
    state: u32,
    value: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .render_states
        .insert(state, value);
    D3D_OK
}

unsafe extern "win64" fn dev_get_render_state(
    this: PDevice9,
    state: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .render_states
        .get(&state)
        .copied()
        .unwrap_or(0);
    std::ptr::write_unaligned(out, v);
    D3D_OK
}

unsafe extern "win64" fn dev_create_stateblock(
    this: PDevice9,
    _sb_type: u32,
    out_sb: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_sb);
    if this.is_null() || out_sb.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let sb = ComObj::new(
        sb9_vtbl(),
        D3d9StateBlock {
            device: this,
            render_states: Mutex::new(HashMap::new()),
            sampler_states: Mutex::new(HashMap::new()),
            tss_states: Mutex::new(HashMap::new()),
        },
    );
    let _ = sb9_capture(sb);
    std::ptr::write_unaligned(out_sb, sb as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_begin_stateblock(this: PDevice9) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.recording_sb {
        return D3DERR_INVALIDCALL;
    }
    st.recording_sb = true;
    D3D_OK
}

unsafe extern "win64" fn dev_end_stateblock(
    this: PDevice9,
    out_sb: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_sb);
    if this.is_null() || out_sb.is_null() {
        return D3DERR_INVALIDCALL;
    }
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !st.recording_sb {
            return D3DERR_INVALIDCALL;
        }
        st.recording_sb = false;
    }
    dev_create_stateblock(this, 1, out_sb)
}

unsafe extern "win64" fn dev_set_clip_status(this: PDevice9, cs: *const [u32; 2]) -> HRESULT {
    if this.is_null() || cs.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clip_status = std::ptr::read_unaligned(cs);
    D3D_OK
}

unsafe extern "win64" fn dev_get_clip_status(this: PDevice9, out: *mut [u32; 2]) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let cs = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clip_status;
    std::ptr::write_unaligned(out, cs);
    D3D_OK
}

unsafe extern "win64" fn dev_get_texture(
    this: PDevice9,
    stage: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .textures
        .get(&stage)
        .copied()
        .unwrap_or(std::ptr::null_mut());
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_texture(
    this: PDevice9,
    stage: u32,
    tex: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !tex.is_null() {
        com_call_add_ref(tex);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if tex.is_null() {
            st.textures.remove(&stage).unwrap_or(std::ptr::null_mut())
        } else {
            st.textures.insert(stage, tex).unwrap_or(std::ptr::null_mut())
        }
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_tss(
    this: PDevice9,
    stage: u32,
    ty: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tss
        .get(&(stage, ty))
        .copied()
        .unwrap_or(0);
    std::ptr::write_unaligned(out, v);
    D3D_OK
}

unsafe extern "win64" fn dev_set_tss(
    this: PDevice9,
    stage: u32,
    ty: u32,
    val: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tss
        .insert((stage, ty), val);
    D3D_OK
}

unsafe extern "win64" fn dev_get_sampler_state(
    this: PDevice9,
    sampler: u32,
    ty: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sampler_states
        .get(&(sampler, ty))
        .copied()
        .unwrap_or(1);
    std::ptr::write_unaligned(out, v);
    D3D_OK
}

unsafe extern "win64" fn dev_set_sampler_state(
    this: PDevice9,
    sampler: u32,
    ty: u32,
    val: u32,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sampler_states
        .insert((sampler, ty), val);
    D3D_OK
}

unsafe extern "win64" fn dev_validate_device(
    _this: PDevice9,
    out_passes: *mut u32,
) -> HRESULT {
    if !out_passes.is_null() {
        std::ptr::write_unaligned(out_passes, 1);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_palette_entries(
    this: PDevice9,
    num: u32,
    entries: *const u32,
) -> HRESULT {
    if this.is_null() || entries.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut v = Vec::with_capacity(256);
    for i in 0..256 {
        v.push(std::ptr::read_unaligned(entries.add(i)));
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .palettes
        .insert(num, v);
    D3D_OK
}

unsafe extern "win64" fn dev_get_palette_entries(
    this: PDevice9,
    num: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let pal = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .palettes
        .get(&num)
        .cloned();
    for i in 0..256 {
        let val = pal.as_ref().and_then(|v| v.get(i)).copied().unwrap_or(0);
        std::ptr::write_unaligned(out.add(i), val);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_current_palette(this: PDevice9, num: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_palette = num;
    D3D_OK
}

unsafe extern "win64" fn dev_get_current_palette(this: PDevice9, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let n = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_palette;
    std::ptr::write_unaligned(out, n);
    D3D_OK
}

unsafe extern "win64" fn dev_set_scissor(this: PDevice9, rect: *const RECT) -> HRESULT {
    if this.is_null() || rect.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scissor = std::ptr::read_unaligned(rect);
    D3D_OK
}

unsafe extern "win64" fn dev_get_scissor(this: PDevice9, out: *mut RECT) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let r = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scissor;
    std::ptr::write_unaligned(out, r);
    D3D_OK
}

unsafe extern "win64" fn dev_set_sw_vp(this: PDevice9, sw: BOOL) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sw_vp = sw != 0;
    D3D_OK
}

unsafe extern "win64" fn dev_get_sw_vp(this: PDevice9) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sw_vp
    {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn dev_set_npatch_mode_impl(this: PDevice9, segs: f32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .npatch_mode = segs;
    D3D_OK
}
crate::win64_bridge!(fn dev_set_npatch_mode_impl(PDevice9, f32) -> HRESULT);

unsafe extern "win64" fn dev_get_npatch_mode_impl(this: PDevice9) -> f32 {
    if this.is_null() {
        return 0.0;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .npatch_mode
}
crate::win64_bridge!(fn dev_get_npatch_mode_impl(PDevice9) -> f32);

unsafe extern "win64" fn dev_draw_primitive(
    this: PDevice9,
    primitive: u32,
    start: u32,
    count: u32,
) -> HRESULT {
    native::submit(this, sm13::Draw { primitive, count, source: sm13::Source::Bound { start } })
}

unsafe extern "win64" fn dev_draw_indexed_primitive(
    this: PDevice9,
    primitive: u32,
    base: i32,
    min: u32,
    num: u32,
    start: u32,
    count: u32,
) -> HRESULT {
    let source = sm13::Source::Indexed { base, min, num, start };
    native::submit(this, sm13::Draw { primitive, count, source })
}

unsafe extern "win64" fn dev_draw_primitive_up(
    this: PDevice9,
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

unsafe extern "win64" fn dev_draw_indexed_primitive_up(
    this: PDevice9,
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

unsafe extern "win64" fn dev_process_vertices(
    this: PDevice9,
    _src_start: u32,
    _dst_idx: u32,
    _count: u32,
    dst_vb: *mut c_void,
    _decl: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if native::active(this) {
        return sm13::fail("D3D9 ProcessVertices", "programmable vertex processing into a buffer is unsupported");
    }
    if dst_vb.is_null() { D3DERR_INVALIDCALL } else { D3D_OK }
}

unsafe extern "win64" fn dev_create_vertex_decl(
    this: PDevice9,
    elements: *const D3DVERTEXELEMENT9,
    out_decl: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_decl);
    if this.is_null() || elements.is_null() || out_decl.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut list = Vec::new();
    for i in 0..65usize {
        let e = if ComObj::inner(this).native {
            let mut bytes = [0u8; std::mem::size_of::<D3DVERTEXELEMENT9>()];
            if !crate::crash::safe_read(elements.wrapping_add(i) as u64, &mut bytes) {
                return sm13::fail("D3D9 CreateVertexDeclaration", "unreadable element");
            }
            std::ptr::read_unaligned(bytes.as_ptr().cast())
        } else {
            std::ptr::read_unaligned(elements.add(i))
        };
        list.push(e);
        if e.stream == 0xFF && e.elem_type == 17 {
            break;
        }
    }
    if ComObj::inner(this).native && !list.last().is_some_and(|e| e.stream == 0xff && e.elem_type == 17) {
        return sm13::fail("D3D9 CreateVertexDeclaration", "missing D3DDECL_END");
    }
    let obj = ComObj::new(
        decl9_vtbl(),
        D3d9VertexDecl {
            device: this,
            elements: list,
        },
    );
    std::ptr::write_unaligned(out_decl, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_set_vertex_decl(this: PDevice9, decl: *mut c_void) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !decl.is_null() {
        com_call_add_ref(decl);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.use_fvf = false;
        std::mem::replace(&mut st.vertex_decl, decl)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_vertex_decl(
    this: PDevice9,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .vertex_decl;
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_fvf(this: PDevice9, fvf: u32) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.fvf = fvf;
    st.use_fvf = true;
    D3D_OK
}

unsafe extern "win64" fn dev_get_fvf(this: PDevice9, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fvf;
    std::ptr::write_unaligned(out, f);
    D3D_OK
}

unsafe extern "win64" fn dev_create_vs(
    this: PDevice9,
    func: *const u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let function = match sm13::Function::read(
        func, dxil_metal::ShaderStage::Vertex, ComObj::inner(this).native, false,
    ) {
        Ok(f) => f,
        Err(e) => return sm13::fail("D3D9 CreateVertexShader", e),
    };
    let obj = ComObj::new(
        shader9_vtbl(),
        D3d9Shader {
            device: this,
            is_pixel: false,
            function,
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_set_vs(this: PDevice9, vs: *mut c_void) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !vs.is_null() {
        com_call_add_ref(vs);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.vs, vs)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_vs(this: PDevice9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .vs;
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_vs_const_f(
    this: PDevice9,
    start: u32,
    data: *const [f32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.vs_const_f.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_vs_const_f(
    this: PDevice9,
    start: u32,
    out: *mut [f32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.vs_const_f.get(start as usize + i).copied().unwrap_or([0.0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_vs_const_i(
    this: PDevice9,
    start: u32,
    data: *const [i32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.vs_const_i.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_vs_const_i(
    this: PDevice9,
    start: u32,
    out: *mut [i32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.vs_const_i.get(start as usize + i).copied().unwrap_or([0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_vs_const_b(
    this: PDevice9,
    start: u32,
    data: *const BOOL,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.vs_const_b.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_vs_const_b(
    this: PDevice9,
    start: u32,
    out: *mut BOOL,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.vs_const_b.get(start as usize + i).copied().unwrap_or(FALSE);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_stream_source(
    this: PDevice9,
    stream: u32,
    vb: *mut c_void,
    offset: u32,
    stride: u32,
) -> HRESULT {
    if this.is_null() || stream >= 16 {
        return D3DERR_INVALIDCALL;
    }
    if !vb.is_null() {
        com_call_add_ref(vb);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let s = &mut st.streams[stream as usize];
        s.offset = offset;
        s.stride = stride;
        std::mem::replace(&mut s.vb, vb)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_stream_source(
    this: PDevice9,
    stream: u32,
    out_vb: *mut *mut c_void,
    out_offset: *mut u32,
    out_stride: *mut u32,
) -> HRESULT {
    write_null_out(out_vb);
    if this.is_null() || stream >= 16 {
        return D3DERR_INVALIDCALL;
    }
    let (vb, off, stride) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let s = &st.streams[stream as usize];
        (s.vb, s.offset, s.stride)
    };
    if !out_vb.is_null() {
        if !vb.is_null() {
            com_call_add_ref(vb);
        }
        std::ptr::write_unaligned(out_vb, vb);
    }
    if !out_offset.is_null() {
        std::ptr::write_unaligned(out_offset, off);
    }
    if !out_stride.is_null() {
        std::ptr::write_unaligned(out_stride, stride);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_stream_source_freq(
    this: PDevice9,
    stream: u32,
    freq: u32,
) -> HRESULT {
    if this.is_null() || stream >= 16 {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams[stream as usize]
        .freq = freq;
    D3D_OK
}

unsafe extern "win64" fn dev_get_stream_source_freq(
    this: PDevice9,
    stream: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || stream >= 16 || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let f = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .streams[stream as usize]
        .freq;
    std::ptr::write_unaligned(out, f);
    D3D_OK
}

unsafe extern "win64" fn dev_set_indices(this: PDevice9, ib: *mut c_void) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !ib.is_null() {
        com_call_add_ref(ib);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.indices, ib)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_indices(this: PDevice9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .indices;
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_create_ps(
    this: PDevice9,
    func: *const u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let function = match sm13::Function::read(
        func, dxil_metal::ShaderStage::Fragment, ComObj::inner(this).native, false,
    ) {
        Ok(f) => f,
        Err(e) => return sm13::fail("D3D9 CreatePixelShader", e),
    };
    let obj = ComObj::new(
        shader9_vtbl(),
        D3d9Shader {
            device: this,
            is_pixel: true,
            function,
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    D3D_OK
}

unsafe extern "win64" fn dev_set_ps(this: PDevice9, ps: *mut c_void) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !ps.is_null() {
        com_call_add_ref(ps);
    }
    let old = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.ps, ps)
    };
    if !old.is_null() {
        com_call_release(old);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_ps(this: PDevice9, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ps;
    if !p.is_null() {
        com_call_add_ref(p);
    }
    std::ptr::write_unaligned(out, p);
    D3D_OK
}

unsafe extern "win64" fn dev_set_ps_const_f(
    this: PDevice9,
    start: u32,
    data: *const [f32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.ps_const_f.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_ps_const_f(
    this: PDevice9,
    start: u32,
    out: *mut [f32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.ps_const_f.get(start as usize + i).copied().unwrap_or([0.0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_ps_const_i(
    this: PDevice9,
    start: u32,
    data: *const [i32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.ps_const_i.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_ps_const_i(
    this: PDevice9,
    start: u32,
    out: *mut [i32; 4],
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.ps_const_i.get(start as usize + i).copied().unwrap_or([0; 4]);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_set_ps_const_b(
    this: PDevice9,
    start: u32,
    data: *const BOOL,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && data.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        if let Some(slot) = st.ps_const_b.get_mut(start as usize + i) {
            *slot = std::ptr::read_unaligned(data.add(i));
        }
    }
    D3D_OK
}

unsafe extern "win64" fn dev_get_ps_const_b(
    this: PDevice9,
    start: u32,
    out: *mut BOOL,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && out.is_null()) {
        return D3DERR_INVALIDCALL;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let v = st.ps_const_b.get(start as usize + i).copied().unwrap_or(FALSE);
        std::ptr::write_unaligned(out.add(i), v);
    }
    D3D_OK
}

unsafe extern "win64" fn dev_draw_patch(
    this: PDevice9,
    _handle: u32,
    _segs: *const f32,
    _info: *const c_void,
) -> HRESULT {
    if native::active(this) {
        return sm13::fail("D3D9 DrawPatch", "programmable patch tessellation is unsupported");
    }
    D3D_OK
}

unsafe extern "win64" fn dev_delete_patch(_this: PDevice9, _handle: u32) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_create_query(
    this: PDevice9,
    qtype: u32,
    out_q: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return D3DERR_INVALIDCALL;
    }
    if !matches!(qtype, 4 | 5 | 6 | 8 | 9 | 10 | 11 | 12 | 13..=19) {
        write_null_out(out_q);
        return D3DERR_NOTAVAILABLE;
    }
    if out_q.is_null() {
        return D3D_OK; // D3D9 convention: NULL ppQuery tests support
    }
    let obj = ComObj::new(
        query9_vtbl(),
        D3d9Query {
            device: this,
            query_type: qtype,
            signaled: AtomicBool::new(false),
        },
    );
    std::ptr::write_unaligned(out_q, obj as *mut c_void);
    D3D_OK
}

// IDirect3DDevice9Ex slots 119..133
unsafe extern "win64" fn dev_set_conv_mono_kernel(
    _this: PDevice9,
    _w: u32,
    _h: u32,
    _rows: *mut f32,
    _cols: *mut f32,
) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_compose_rects(
    _this: PDevice9,
    _src: *mut c_void,
    _dst: *mut c_void,
    _src_descs: *mut c_void,
    _num: u32,
    _dst_descs: *mut c_void,
    _op: u32,
    _x_off: i32,
    _y_off: i32,
) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_present_ex(
    this: PDevice9,
    src: *const RECT,
    dst: *const RECT,
    wnd: HWND,
    dirty: *const c_void,
    _flags: u32,
) -> HRESULT {
    dev_present(this, src, dst, wnd, dirty)
}

unsafe extern "win64" fn dev_get_gpu_priority(this: PDevice9, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).gpu_priority.load(Ordering::Acquire));
    D3D_OK
}

unsafe extern "win64" fn dev_set_gpu_priority(this: PDevice9, prio: i32) -> HRESULT {
    if this.is_null() || !(-7..=7).contains(&prio) {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this).gpu_priority.store(prio, Ordering::Release);
    D3D_OK
}

unsafe extern "win64" fn dev_wait_for_vblank(_this: PDevice9, _sc: u32) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_check_resource_residency(
    _this: PDevice9,
    _res: *mut *mut c_void,
    _num: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn dev_set_max_frame_latency(this: PDevice9, max_lat: u32) -> HRESULT {
    if this.is_null() || max_lat > 30 {
        return D3DERR_INVALIDCALL;
    }
    ComObj::inner(this)
        .max_frame_latency
        .store(if max_lat == 0 { 3 } else { max_lat }, Ordering::Release);
    D3D_OK
}

unsafe extern "win64" fn dev_get_max_frame_latency(this: PDevice9, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return D3DERR_INVALIDCALL;
    }
    std::ptr::write_unaligned(
        out,
        ComObj::inner(this).max_frame_latency.load(Ordering::Acquire),
    );
    D3D_OK
}

unsafe extern "win64" fn dev_check_device_state(_this: PDevice9, _wnd: HWND) -> HRESULT {
    D3D_OK
}

unsafe extern "win64" fn dev_create_rt_ex(
    this: PDevice9,
    w: u32,
    h: u32,
    fmt: u32,
    ms: u32,
    msq: u32,
    lockable: BOOL,
    out: *mut *mut c_void,
    shared: *mut HANDLE,
    _usage: u32,
) -> HRESULT {
    dev_create_render_target(this, w, h, fmt, ms, msq, lockable, out, shared)
}

unsafe extern "win64" fn dev_create_offscreen_ex(
    this: PDevice9,
    w: u32,
    h: u32,
    fmt: u32,
    pool: u32,
    out: *mut *mut c_void,
    shared: *mut HANDLE,
    _usage: u32,
) -> HRESULT {
    dev_create_offscreen_plain_surface(this, w, h, fmt, pool, out, shared)
}

unsafe extern "win64" fn dev_create_ds_ex(
    this: PDevice9,
    w: u32,
    h: u32,
    fmt: u32,
    ms: u32,
    msq: u32,
    discard: BOOL,
    out: *mut *mut c_void,
    shared: *mut HANDLE,
    _usage: u32,
) -> HRESULT {
    dev_create_depth_stencil_surface(this, w, h, fmt, ms, msq, discard, out, shared)
}

unsafe extern "win64" fn dev_reset_ex(
    this: PDevice9,
    pp: *mut D3DPRESENT_PARAMETERS,
    _fs_mode: *mut D3DDISPLAYMODEEX,
) -> HRESULT {
    dev_reset(this, pp)
}

unsafe extern "win64" fn dev_get_display_mode_ex(
    this: PDevice9,
    _sc: u32,
    out_mode: *mut D3DDISPLAYMODEEX,
    out_rot: *mut u32,
) -> HRESULT {
    if this.is_null() || out_mode.is_null() {
        return D3DERR_INVALIDCALL;
    }
    let m = current_display_mode(ComObj::inner(this).creation.adapter_ordinal);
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

// Helper constructors without cyclic strong refs to `device` (all D3D9 children store a non-owning device ptr).
unsafe fn new_surface_raw(
    device: PDevice9,
    container: *mut c_void,
    width: u32,
    height: u32,
    format: u32,
    usage: u32,
    pool: u32,
    ms_type: u32,
    ms_quality: u32,
) -> PSurface9 {
    let w = width.max(1);
    let h = height.max(1);
    let bpp = d3d9_format_bpp(format);
    let pitch = (w as usize).saturating_mul(bpp);
    let total = pitch.saturating_mul(h as usize).min(64 * 1024 * 1024);
    ComObj::new(
        surface9_vtbl(),
        D3d9Surface {
            device,
            container,
            desc: D3DSURFACE_DESC {
                format,
                res_type: D3DRTYPE_SURFACE,
                usage,
                pool,
                multi_sample_type: ms_type,
                multi_sample_quality: ms_quality,
                width: w,
                height: h,
            },
            priority: AtomicU32::new(0),
            private: Mutex::new(PrivateData::default()),
            pitch: pitch as i32,
            pixels: Mutex::new(vec![0u8; total]),
        },
    )
}

unsafe fn new_volume_raw(
    device: PDevice9,
    width: u32,
    height: u32,
    depth: u32,
    format: u32,
    usage: u32,
    pool: u32,
) -> PVolume9 {
    let w = width.max(1);
    let h = height.max(1);
    let d = depth.max(1);
    let bpp = d3d9_format_bpp(format);
    let row = (w as usize).saturating_mul(bpp);
    let slice = row.saturating_mul(h as usize);
    let total = slice.saturating_mul(d as usize).min(64 * 1024 * 1024);
    ComObj::new(
        volume9_vtbl(),
        D3d9Volume {
            device,
            desc: D3DVOLUME_DESC {
                format,
                res_type: D3DRTYPE_VOLUME,
                usage,
                pool,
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

fn device9_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 134]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            // IUnknown (0..3)
            dev_qi as *const () as usize,                             // 0
            com_add_ref::<D3d9Device> as *const () as usize,          // 1
            com_release::<D3d9Device> as *const () as usize,          // 2
            // IDirect3DDevice9 (3..119)
            dev_test_cooperative_level as *const () as usize,         // 3
            dev_get_available_texture_mem as *const () as usize,      // 4
            dev_evict_managed_resources as *const () as usize,        // 5
            dev_get_direct3d as *const () as usize,                   // 6
            dev_get_device_caps as *const () as usize,                // 7
            dev_get_display_mode as *const () as usize,               // 8
            dev_get_creation_params as *const () as usize,            // 9
            dev_set_cursor_props as *const () as usize,               // 10
            dev_set_cursor_pos as *const () as usize,                 // 11
            dev_show_cursor as *const () as usize,                    // 12
            dev_create_additional_swapchain as *const () as usize,    // 13
            dev_get_swapchain as *const () as usize,                  // 14
            dev_get_num_swapchains as *const () as usize,             // 15
            dev_reset as *const () as usize,                          // 16
            dev_present as *const () as usize,                        // 17
            dev_get_back_buffer as *const () as usize,                // 18
            dev_get_raster_status as *const () as usize,              // 19
            dev_set_dialog_box_mode as *const () as usize,            // 20
            dev_set_gamma_ramp as *const () as usize,                 // 21
            dev_get_gamma_ramp as *const () as usize,                 // 22
            dev_create_texture as *const () as usize,                 // 23
            dev_create_volume_texture as *const () as usize,          // 24
            dev_create_cube_texture as *const () as usize,            // 25
            dev_create_vertex_buffer as *const () as usize,           // 26
            dev_create_index_buffer as *const () as usize,            // 27
            dev_create_render_target as *const () as usize,           // 28
            dev_create_depth_stencil_surface as *const () as usize,   // 29
            dev_update_surface as *const () as usize,                 // 30
            dev_update_texture as *const () as usize,                 // 31
            dev_get_rt_data as *const () as usize,                    // 32
            dev_get_front_buffer_data as *const () as usize,          // 33
            dev_stretch_rect as *const () as usize,                   // 34
            dev_color_fill as *const () as usize,                     // 35
            dev_create_offscreen_plain_surface as *const () as usize, // 36
            dev_set_rt as *const () as usize,                         // 37
            dev_get_rt as *const () as usize,                         // 38
            dev_set_ds as *const () as usize,                         // 39
            dev_get_ds as *const () as usize,                         // 40
            dev_begin_scene as *const () as usize,                    // 41
            dev_end_scene as *const () as usize,                      // 42
            crate::bridge_entry!(dev_clear_impl) as usize,            // 43 (f32 z)
            dev_set_transform as *const () as usize,                  // 44
            dev_get_transform as *const () as usize,                  // 45
            dev_multiply_transform as *const () as usize,             // 46
            dev_set_viewport as *const () as usize,                   // 47
            dev_get_viewport as *const () as usize,                   // 48
            dev_set_material as *const () as usize,                   // 49
            dev_get_material as *const () as usize,                   // 50
            dev_set_light as *const () as usize,                      // 51
            dev_get_light as *const () as usize,                      // 52
            dev_light_enable as *const () as usize,                   // 53
            dev_get_light_enable as *const () as usize,               // 54
            dev_set_clip_plane as *const () as usize,                 // 55
            dev_get_clip_plane as *const () as usize,                 // 56
            dev_set_render_state as *const () as usize,               // 57
            dev_get_render_state as *const () as usize,               // 58
            dev_create_stateblock as *const () as usize,              // 59
            dev_begin_stateblock as *const () as usize,               // 60
            dev_end_stateblock as *const () as usize,                 // 61
            dev_set_clip_status as *const () as usize,                // 62
            dev_get_clip_status as *const () as usize,                // 63
            dev_get_texture as *const () as usize,                    // 64
            dev_set_texture as *const () as usize,                    // 65
            dev_get_tss as *const () as usize,                        // 66
            dev_set_tss as *const () as usize,                        // 67
            dev_get_sampler_state as *const () as usize,              // 68
            dev_set_sampler_state as *const () as usize,              // 69
            dev_validate_device as *const () as usize,                // 70
            dev_set_palette_entries as *const () as usize,            // 71
            dev_get_palette_entries as *const () as usize,            // 72
            dev_set_current_palette as *const () as usize,            // 73
            dev_get_current_palette as *const () as usize,            // 74
            dev_set_scissor as *const () as usize,                    // 75
            dev_get_scissor as *const () as usize,                    // 76
            dev_set_sw_vp as *const () as usize,                      // 77
            dev_get_sw_vp as *const () as usize,                      // 78
            crate::bridge_entry!(dev_set_npatch_mode_impl) as usize,  // 79 (f32)
            crate::bridge_entry!(dev_get_npatch_mode_impl) as usize,  // 80 (-> f32)
            dev_draw_primitive as *const () as usize,                 // 81
            dev_draw_indexed_primitive as *const () as usize,         // 82
            dev_draw_primitive_up as *const () as usize,              // 83
            dev_draw_indexed_primitive_up as *const () as usize,      // 84
            dev_process_vertices as *const () as usize,               // 85
            dev_create_vertex_decl as *const () as usize,             // 86
            dev_set_vertex_decl as *const () as usize,                // 87
            dev_get_vertex_decl as *const () as usize,                // 88
            dev_set_fvf as *const () as usize,                        // 89
            dev_get_fvf as *const () as usize,                        // 90
            dev_create_vs as *const () as usize,                      // 91
            dev_set_vs as *const () as usize,                         // 92
            dev_get_vs as *const () as usize,                         // 93
            dev_set_vs_const_f as *const () as usize,                 // 94
            dev_get_vs_const_f as *const () as usize,                 // 95
            dev_set_vs_const_i as *const () as usize,                 // 96
            dev_get_vs_const_i as *const () as usize,                 // 97
            dev_set_vs_const_b as *const () as usize,                 // 98
            dev_get_vs_const_b as *const () as usize,                 // 99
            dev_set_stream_source as *const () as usize,              // 100
            dev_get_stream_source as *const () as usize,              // 101
            dev_set_stream_source_freq as *const () as usize,         // 102
            dev_get_stream_source_freq as *const () as usize,         // 103
            dev_set_indices as *const () as usize,                    // 104
            dev_get_indices as *const () as usize,                    // 105
            dev_create_ps as *const () as usize,                      // 106
            dev_set_ps as *const () as usize,                         // 107
            dev_get_ps as *const () as usize,                         // 108
            dev_set_ps_const_f as *const () as usize,                 // 109
            dev_get_ps_const_f as *const () as usize,                 // 110
            dev_set_ps_const_i as *const () as usize,                 // 111
            dev_get_ps_const_i as *const () as usize,                 // 112
            dev_set_ps_const_b as *const () as usize,                 // 113
            dev_get_ps_const_b as *const () as usize,                 // 114
            dev_draw_patch as *const () as usize,                     // 115
            dev_draw_patch as *const () as usize,                     // 116
            dev_delete_patch as *const () as usize,                   // 117
            dev_create_query as *const () as usize,                   // 118
            // IDirect3DDevice9Ex (119..134)
            dev_set_conv_mono_kernel as *const () as usize,           // 119
            dev_compose_rects as *const () as usize,                  // 120
            dev_present_ex as *const () as usize,                     // 121
            dev_get_gpu_priority as *const () as usize,               // 122
            dev_set_gpu_priority as *const () as usize,               // 123
            dev_wait_for_vblank as *const () as usize,                // 124
            dev_check_resource_residency as *const () as usize,       // 125
            dev_set_max_frame_latency as *const () as usize,          // 126
            dev_get_max_frame_latency as *const () as usize,          // 127
            dev_check_device_state as *const () as usize,             // 128
            dev_create_rt_ex as *const () as usize,                   // 129
            dev_create_offscreen_ex as *const () as usize,            // 130
            dev_create_ds_ex as *const () as usize,                   // 131
            dev_reset_ex as *const () as usize,                       // 132
            dev_get_display_mode_ex as *const () as usize,            // 133
        ]
    })
}
