// Ported from Wine 11.23 dlls/ddraw/ (LGPL-2.1-or-later)
//! ddraw.dll: DirectDraw 1..7 COM runtime (`DirectDrawCreate`,
//! `DirectDrawCreateEx`, `DirectDrawCreateClipper`, `DirectDrawEnumerateA/W`,
//! `DirectDrawEnumerateExA/W`, `GetSurfaceFromDC`, `DllGetClassObject`,
//! `DllCanUnloadNow`) with `IDirectDraw7`, `IDirectDrawSurface7`,
//! `IDirectDrawClipper`, and `IDirectDrawPalette` backed by host display and
//! adapter queries.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, name_iid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, PrivateData,
    IID_IClassFactory, IID_IUnknown,
};
use crate::d3d12::mtl;
use crate::dxgi::adapter::{REVISION_APPLE, SUBSYS_APPLE, UMD_DRIVER_VERSION, VENDOR_APPLE};
use crate::misc::d3d9;
use crate::types::*;
use crate::user32::RECT;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
mod retail51;
pub use retail51::{DDInternalLock, DDInternalUnlock, DSoundHelp};
// @exports DDInternalLock DDInternalUnlock DSoundHelp

mod vidmem;
mod vid175;
pub use vid175::{VidMemAmountFree, VidMemFini, VidMemInit, VidMemLargestFree};
// @exports VidMemAmountFree VidMemFini VidMemInit VidMemLargestFree
mod mip115;
pub use mip115::{GetNextMipMap, InternalLock, InternalUnlock, LateAllocateSurfaceMem};
// @exports GetNextMipMap InternalLock InternalUnlock LateAllocateSurfaceMem
pub use vidmem::{
    DDHAL32_VidMemAlloc, DDHAL32_VidMemFree, HeapVidMemAllocAligned, VidMemAlloc, VidMemFree,
};
// @exports DDHAL32_VidMemAlloc DDHAL32_VidMemFree HeapVidMemAllocAligned VidMemAlloc VidMemFree

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Constants (<ddraw.h>)
// ---------------------------------------------------------------------------

pub const CLSID_DirectDraw: Guid = guid("d7b70ee0-4340-11cf-b063-0020afc2cd35");
pub const CLSID_DirectDraw7: Guid = guid("3c305196-50db-11d3-9cfe-00c04fd930c5");
pub const CLSID_DirectDrawClipper: Guid = guid("593817a0-7db3-11cf-a2de-00aa00b93356");

pub const IID_IDirectDraw: Guid = guid("6c14db80-a733-11ce-a521-0020af0be560");
pub const IID_IDirectDraw2: Guid = guid("b3a6f3e0-2b43-11cf-a2de-00aa00b93356");
pub const IID_IDirectDraw3: Guid = guid("618f8ad4-8b7a-11d0-8fcc-00c04fd9189d");
pub const IID_IDirectDraw4: Guid = guid("9c59509a-39bd-11d1-8c4a-00c04fd930c5");
pub const IID_IDirectDraw7: Guid = guid("15e65ec0-3b9c-11d2-b92f-00609797ea5b");

pub const IID_IDirectDrawSurface: Guid = guid("6c14db81-a733-11ce-a521-0020af0be560");
pub const IID_IDirectDrawSurface2: Guid = guid("57805885-6eec-11cf-9441-a82303c10e27");
pub const IID_IDirectDrawSurface3: Guid = guid("da044e00-69b2-11d0-a1d5-00aa00b8dfbb");
pub const IID_IDirectDrawSurface4: Guid = guid("0b2b8630-ad35-11d0-8ea6-00609797ea5b");
pub const IID_IDirectDrawSurface7: Guid = guid("06675a80-3b9b-11d2-b92f-00609797ea5b");

pub const IID_IDirectDrawPalette: Guid = guid("6c14db84-a733-11ce-a521-0020af0be560");
pub const IID_IDirectDrawClipper: Guid = guid("6c14db85-a733-11ce-a521-0020af0be560");

pub const DD_OK: HRESULT = 0;
pub const DDERR_ALREADYINITIALIZED: HRESULT = 0x8876_0005u32 as i32;
pub const DDERR_INVALIDOBJECT: HRESULT = 0x8876_0082u32 as i32;
pub const DDERR_NOCLIPLIST: HRESULT = 0x8876_00CDu32 as i32;
pub const DDERR_NOCLIPPERATTACHED: HRESULT = 0x8876_0238u32 as i32;
pub const DDERR_NOPALETTEATTACHED: HRESULT = 0x8876_023Cu32 as i32;
pub const DDERR_NOTFOUND: HRESULT = 0x8876_00FFu32 as i32;
pub const DDERR_INVALIDPARAMS: HRESULT = E_INVALIDARG;
pub const DDERR_UNSUPPORTED: HRESULT = E_NOTIMPL;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const DDSD_CAPS: u32 = 0x0000_0001;
const DDSD_HEIGHT: u32 = 0x0000_0002;
const DDSD_WIDTH: u32 = 0x0000_0004;
const DDSD_PITCH: u32 = 0x0000_0008;
const DDSD_BACKBUFFERCOUNT: u32 = 0x0000_0020;
const DDSD_LPSURFACE: u32 = 0x0000_0800;
const DDSD_PIXELFORMAT: u32 = 0x0000_1000;
const DDSD_REFRESHRATE: u32 = 0x0004_0000;

const DDPF_RGB: u32 = 0x0000_0040;
const DDSCAPS_BACKBUFFER: u32 = 0x0000_0004;
const DDSCAPS_COMPLEX: u32 = 0x0000_0008;
const DDSCAPS_FLIP: u32 = 0x0000_0010;
const DDSCAPS_PRIMARYSURFACE: u32 = 0x0000_0200;

const DDENUM_ATTACHEDSECONDARYDEVICES: u32 = 0x0000_0001;
const DDENUMRET_CANCEL: BOOL = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (CLSID_DirectDraw, "CLSID_DirectDraw"),
            (CLSID_DirectDraw7, "CLSID_DirectDraw7"),
            (CLSID_DirectDrawClipper, "CLSID_DirectDrawClipper"),
            (IID_IDirectDraw, "IDirectDraw"),
            (IID_IDirectDraw2, "IDirectDraw2"),
            (IID_IDirectDraw3, "IDirectDraw3"),
            (IID_IDirectDraw4, "IDirectDraw4"),
            (IID_IDirectDraw7, "IDirectDraw7"),
            (IID_IDirectDrawSurface, "IDirectDrawSurface"),
            (IID_IDirectDrawSurface2, "IDirectDrawSurface2"),
            (IID_IDirectDrawSurface3, "IDirectDrawSurface3"),
            (IID_IDirectDrawSurface4, "IDirectDrawSurface4"),
            (IID_IDirectDrawSurface7, "IDirectDrawSurface7"),
            (IID_IDirectDrawPalette, "IDirectDrawPalette"),
            (IID_IDirectDrawClipper, "IDirectDrawClipper"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// Exact Win64 ABI Structs (<ddraw.h>)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DDCOLORKEY {
    pub low: u32,
    pub high: u32,
}
const _: () = assert!(std::mem::size_of::<DDCOLORKEY>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DDPIXELFORMAT {
    pub size: u32,
    pub flags: u32,
    pub four_cc: u32,
    pub rgb_bit_count: u32,
    pub r_bit_mask: u32,
    pub g_bit_mask: u32,
    pub b_bit_mask: u32,
    pub rgb_alpha_bit_mask: u32,
}
const _: () = assert!(std::mem::size_of::<DDPIXELFORMAT>() == 32);

impl DDPIXELFORMAT {
    pub fn x8r8g8b8() -> Self {
        Self {
            size: 32,
            flags: DDPF_RGB,
            four_cc: 0,
            rgb_bit_count: 32,
            r_bit_mask: 0x00FF_0000,
            g_bit_mask: 0x0000_FF00,
            b_bit_mask: 0x0000_00FF,
            rgb_alpha_bit_mask: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DDSCAPS2 {
    pub caps: u32,
    pub caps2: u32,
    pub caps3: u32,
    pub caps4: u32,
}
const _: () = assert!(std::mem::size_of::<DDSCAPS2>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DDSURFACEDESC2 {
    pub size: u32,
    pub flags: u32,
    pub height: u32,
    pub width: u32,
    pub pitch_or_linear_size: i32,
    pub back_buffer_count: u32,
    pub mip_map_count_or_refresh: u32,
    pub alpha_bit_depth: u32,
    pub reserved: u32,
    pub surface: *mut c_void,
    pub ck_dest_overlay: DDCOLORKEY,
    pub ck_dest_blt: DDCOLORKEY,
    pub ck_src_overlay: DDCOLORKEY,
    pub ck_src_blt: DDCOLORKEY,
    pub pixel_format: DDPIXELFORMAT,
    pub dds_caps: DDSCAPS2,
    pub texture_stage: u32,
}
const _: () = assert!(std::mem::size_of::<DDSURFACEDESC2>() == 136);

impl Default for DDSURFACEDESC2 {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<DDSURFACEDESC2>() as u32,
            flags: 0,
            height: 0,
            width: 0,
            pitch_or_linear_size: 0,
            back_buffer_count: 0,
            mip_map_count_or_refresh: 0,
            alpha_bit_depth: 0,
            reserved: 0,
            surface: std::ptr::null_mut(),
            ck_dest_overlay: DDCOLORKEY::default(),
            ck_dest_blt: DDCOLORKEY::default(),
            ck_src_overlay: DDCOLORKEY::default(),
            ck_src_blt: DDCOLORKEY::default(),
            pixel_format: DDPIXELFORMAT::x8r8g8b8(),
            dds_caps: DDSCAPS2::default(),
            texture_stage: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DDCAPS_DX7 {
    pub size: u32,
    pub caps: u32,
    pub caps2: u32,
    pub ckey_caps: u32,
    pub fx_caps: u32,
    pub fx_alpha_caps: u32,
    pub pal_caps: u32,
    pub sv_caps: u32,
    pub alpha_blt_const_bit_depths: u32,
    pub alpha_blt_pixel_bit_depths: u32,
    pub alpha_blt_surface_bit_depths: u32,
    pub alpha_overlay_const_bit_depths: u32,
    pub alpha_overlay_pixel_bit_depths: u32,
    pub alpha_overlay_surface_bit_depths: u32,
    pub zbuffer_bit_depths: u32,
    pub vid_mem_total: u32,
    pub vid_mem_free: u32,
    pub max_visible_overlays: u32,
    pub curr_visible_overlays: u32,
    pub num_four_cc_codes: u32,
    pub align_boundary_src: u32,
    pub align_size_src: u32,
    pub align_boundary_dest: u32,
    pub align_size_dest: u32,
    pub align_stride_align: u32,
    pub rops: [u32; 8],
    pub old_caps: u32,
    pub min_overlay_stretch: u32,
    pub max_overlay_stretch: u32,
    pub min_live_video_stretch: u32,
    pub max_live_video_stretch: u32,
    pub min_hw_codec_stretch: u32,
    pub max_hw_codec_stretch: u32,
    pub reserved1: u32,
    pub reserved2: u32,
    pub reserved3: u32,
    pub svb_caps: u32,
    pub svb_ckey_caps: u32,
    pub svb_fx_caps: u32,
    pub svb_rops: [u32; 8],
    pub vsb_caps: u32,
    pub vsb_ckey_caps: u32,
    pub vsb_fx_caps: u32,
    pub vsb_rops: [u32; 8],
    pub ssb_caps: u32,
    pub ssb_ckey_caps: u32,
    pub ssb_fx_caps: u32,
    pub ssb_rops: [u32; 8],
    pub max_video_ports: u32,
    pub curr_video_ports: u32,
    pub svb_caps2: u32,
    pub nlvb_caps: u32,
    pub nlvb_caps2: u32,
    pub nlvb_ckey_caps: u32,
    pub nlvb_fx_caps: u32,
    pub nlvb_rops: [u32; 8],
    pub dds_caps: DDSCAPS2,
}
const _: () = assert!(std::mem::size_of::<DDCAPS_DX7>() == 380);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DDDEVICEIDENTIFIER2 {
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
const _: () = assert!(std::mem::size_of::<DDDEVICEIDENTIFIER2>() == 1072);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RGNDATAHEADER {
    pub size: u32,
    pub i_type: u32,
    pub count: u32,
    pub rgn_size: u32,
    pub rc_bound: RECT,
}
const _: () = assert!(std::mem::size_of::<RGNDATAHEADER>() == 32);

fn copy_cstr_buf(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let n = s.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

// ---------------------------------------------------------------------------
// IDirectDrawClipper (9 vtable slots)
// ---------------------------------------------------------------------------

struct DDrawClipper {
    initialized: AtomicBool,
    hwnd: Mutex<HWND>,
    clip_rects: Mutex<Vec<RECT>>,
    changed: AtomicBool,
}
unsafe impl Send for DDrawClipper {}
unsafe impl Sync for DDrawClipper {}

impl Drop for DDrawClipper {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClipper = *mut ComObj<DDrawClipper>;

unsafe extern "win64" fn clip_qi(this: PClipper, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectDrawClipper])
}

unsafe extern "win64" fn clip_get_clip_list(
    this: PClipper,
    rect: *const RECT,
    rgn_data: *mut c_void,
    out_size: *mut u32,
) -> HRESULT {
    if this.is_null() || out_size.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let rects = ComObj::inner(this)
        .clip_rects
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let effective: Vec<RECT> = if rects.is_empty() {
        let hwnd = *ComObj::inner(this).hwnd.lock().unwrap_or_else(|e| e.into_inner());
        if hwnd.is_null() {
            return DDERR_NOCLIPLIST;
        }
        let cur = d3d9::current_display_mode(0);
        vec![RECT::new(0, 0, cur.width as i32, cur.height as i32)]
    } else if !rect.is_null() {
        let clip_r = std::ptr::read_unaligned(rect);
        rects
            .into_iter()
            .filter_map(|r| r.intersect(&clip_r))
            .collect()
    } else {
        rects
    };
    let rgn_bytes = effective.len() * std::mem::size_of::<RECT>();
    let total = std::mem::size_of::<RGNDATAHEADER>() + rgn_bytes;
    if rgn_data.is_null() {
        std::ptr::write_unaligned(out_size, total as u32);
        return DD_OK;
    }
    let cap = std::ptr::read_unaligned(out_size) as usize;
    std::ptr::write_unaligned(out_size, total as u32);
    if cap < total {
        return E_INVALIDARG;
    }
    let mut bound = effective.first().copied().unwrap_or_else(|| RECT::new(0, 0, 0, 0));
    for r in &effective {
        bound.left = bound.left.min(r.left);
        bound.top = bound.top.min(r.top);
        bound.right = bound.right.max(r.right);
        bound.bottom = bound.bottom.max(r.bottom);
    }
    let hdr = RGNDATAHEADER {
        size: std::mem::size_of::<RGNDATAHEADER>() as u32,
        i_type: 1, // RDH_RECTANGLES
        count: effective.len() as u32,
        rgn_size: rgn_bytes as u32,
        rc_bound: bound,
    };
    std::ptr::write_unaligned(rgn_data as *mut RGNDATAHEADER, hdr);
    let dst = (rgn_data as *mut u8).add(std::mem::size_of::<RGNDATAHEADER>()) as *mut RECT;
    for (i, &r) in effective.iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), r);
    }
    DD_OK
}

unsafe extern "win64" fn clip_get_hwnd(this: PClipper, out: *mut HWND) -> HRESULT {
    if this.is_null() || out.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let h = *ComObj::inner(this).hwnd.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, h);
    DD_OK
}

unsafe extern "win64" fn clip_initialize(
    this: PClipper,
    _dd: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    if ComObj::inner(this).initialized.swap(true, Ordering::AcqRel) {
        return DDERR_ALREADYINITIALIZED;
    }
    DD_OK
}

unsafe extern "win64" fn clip_is_changed(this: PClipper, out: *mut BOOL) -> HRESULT {
    if this.is_null() || out.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let c = ComObj::inner(this).changed.swap(false, Ordering::AcqRel);
    std::ptr::write_unaligned(out, if c { TRUE } else { FALSE });
    DD_OK
}

unsafe extern "win64" fn clip_set_clip_list(
    this: PClipper,
    rgn_data: *const c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    let mut rects = Vec::new();
    if !rgn_data.is_null() {
        let hdr = std::ptr::read_unaligned(rgn_data as *const RGNDATAHEADER);
        let src = (rgn_data as *const u8).add(std::mem::size_of::<RGNDATAHEADER>()) as *const RECT;
        for i in 0..(hdr.count as usize).min(4096) {
            rects.push(std::ptr::read_unaligned(src.add(i)));
        }
    }
    *ComObj::inner(this)
        .clip_rects
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = rects;
    ComObj::inner(this).changed.store(true, Ordering::Release);
    DD_OK
}

unsafe extern "win64" fn clip_set_hwnd(this: PClipper, _flags: u32, hwnd: HWND) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    *ComObj::inner(this).hwnd.lock().unwrap_or_else(|e| e.into_inner()) = hwnd;
    ComObj::inner(this).changed.store(true, Ordering::Release);
    DD_OK
}

fn clipper_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        clip_qi as *const () as usize,
        com_add_ref::<DDrawClipper> as *const () as usize,
        com_release::<DDrawClipper> as *const () as usize,
        clip_get_clip_list as *const () as usize,
        clip_get_hwnd as *const () as usize,
        clip_initialize as *const () as usize,
        clip_is_changed as *const () as usize,
        clip_set_clip_list as *const () as usize,
        clip_set_hwnd as *const () as usize,
    ])
}

fn new_clipper(initialized: bool) -> PClipper {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        clipper_vtbl(),
        DDrawClipper {
            initialized: AtomicBool::new(initialized),
            hwnd: Mutex::new(std::ptr::null_mut()),
            clip_rects: Mutex::new(Vec::new()),
            changed: AtomicBool::new(false),
        },
    )
}

// ---------------------------------------------------------------------------
// IDirectDrawPalette (7 vtable slots)
// ---------------------------------------------------------------------------

struct DDrawPalette {
    caps: u32,
    entries: Mutex<[u32; 256]>,
}
impl Drop for DDrawPalette {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PPalette = *mut ComObj<DDrawPalette>;

unsafe extern "win64" fn pal_qi(this: PPalette, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectDrawPalette])
}
unsafe extern "win64" fn pal_get_caps(this: PPalette, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, ComObj::inner(this).caps);
    DD_OK
}
unsafe extern "win64" fn pal_get_entries(
    this: PPalette,
    _flags: u32,
    base: u32,
    count: u32,
    out: *mut u32,
) -> HRESULT {
    if this.is_null() || out.is_null() || base.saturating_add(count) > 256 {
        return DDERR_INVALIDPARAMS;
    }
    let g = ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        std::ptr::write_unaligned(out.add(i), g[base as usize + i]);
    }
    DD_OK
}
unsafe extern "win64" fn pal_init(_this: PPalette, _dd: *mut c_void, _flags: u32, _entries: *const u32) -> HRESULT {
    DDERR_ALREADYINITIALIZED
}
unsafe extern "win64" fn pal_set_entries(
    this: PPalette,
    _flags: u32,
    base: u32,
    count: u32,
    entries: *const u32,
) -> HRESULT {
    if this.is_null() || entries.is_null() || base.saturating_add(count) > 256 {
        return DDERR_INVALIDPARAMS;
    }
    let mut g = ComObj::inner(this).entries.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        g[base as usize + i] = std::ptr::read_unaligned(entries.add(i));
    }
    DD_OK
}
fn palette_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        pal_qi as *const () as usize,
        com_add_ref::<DDrawPalette> as *const () as usize,
        com_release::<DDrawPalette> as *const () as usize,
        pal_get_caps as *const () as usize,
        pal_get_entries as *const () as usize,
        pal_init as *const () as usize,
        pal_set_entries as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IDirectDrawSurface7 (49 vtable slots)
// ---------------------------------------------------------------------------

struct DDrawSurface {
    ddraw: PDDraw,
    self_addr: AtomicUsize,
    desc: Mutex<DDSURFACEDESC2>,
    pixels: Mutex<Vec<u8>>,
    attached: Mutex<Vec<*mut c_void>>,
    clipper: Mutex<*mut c_void>,
    palette: Mutex<*mut c_void>,
    color_keys: Mutex<[Option<DDCOLORKEY>; 4]>,
    overlay_pos: Mutex<(i32, i32)>,
    uniqueness: AtomicU32,
    priority: AtomicU32,
    lod: AtomicU32,
    private: Mutex<PrivateData>,
}
unsafe impl Send for DDrawSurface {}
unsafe impl Sync for DDrawSurface {}

impl Drop for DDrawSurface {
    fn drop(&mut self) {
        let addr = self.self_addr.swap(0, Ordering::AcqRel);
        if addr != 0 {
            if let Some(id) = unregister_live_surface(addr) {
                notify_surface_retired(id);
            }
        }
        let attached = {
            let mut g = self.attached.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        let clip = {
            let mut g = self.clipper.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, std::ptr::null_mut())
        };
        let pal = {
            let mut g = self.palette.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *g, std::ptr::null_mut())
        };
        unsafe {
            for p in attached {
                if !p.is_null() {
                    com_call_release(p);
                }
            }
            if !clip.is_null() {
                com_call_release(clip);
            }
            if !pal.is_null() {
                com_call_release(pal);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PSurface = *mut ComObj<DDrawSurface>;

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);
static SURFACE_RETIRE_HOOK: OnceLock<fn(u64)> = OnceLock::new();

fn live_surfaces() -> &'static Mutex<HashMap<usize, u64>> {
    static REG: OnceLock<Mutex<HashMap<usize, u64>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

#[allow(dead_code)]
fn register_surface_retire_hook(hook: fn(u64)) {
    if SURFACE_RETIRE_HOOK.get().is_none() {
        let _ = SURFACE_RETIRE_HOOK.set(hook);
    }
}

fn register_live_surface(surf: PSurface) {
    let addr = surf as usize;
    let id = NEXT_SURFACE_ID.fetch_add(1, Ordering::Relaxed);
    unsafe {
        (*surf).inner.self_addr.store(addr, Ordering::Release);
    }
    live_surfaces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, id);
}

fn unregister_live_surface(addr: usize) -> Option<u64> {
    live_surfaces()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&addr)
}

fn notify_surface_retired(id: u64) {
    if let Some(&hook) = SURFACE_RETIRE_HOOK.get() {
        hook(id);
    }
}

/// RAII pin for a privately registered, live runtime `ComObj<DDrawSurface>`.
///
/// Holds a COM reference acquired via a non-resurrecting atomic increment while
/// the live-surface registry lock prevents retirement, and releases it outside
/// all locks on drop.
#[allow(dead_code)]
struct PinnedSurface {
    ptr: PSurface,
    id: u64,
}

#[allow(dead_code)]
impl PinnedSurface {
    #[inline]
    fn id(&self) -> u64 {
        self.id
    }

    #[inline]
    fn as_ref(&self) -> &ComObj<DDrawSurface> {
        // SAFETY: `self.ptr` was verified in `live_surfaces()` and pinned with a
        // non-resurrecting COM reference (`refs >= 1`) held until `Drop`.
        unsafe { &*self.ptr }
    }
}

impl Drop for PinnedSurface {
    fn drop(&mut self) {
        // SAFETY: Releases the COM reference acquired in `lookup_live_surface`
        // outside all registry and surface locks.
        unsafe {
            release_live_surface(self.ptr);
        }
    }
}

/// Classification of an opaque pointer against the private live runtime
/// `DDrawSurface` allocation registry.
#[allow(dead_code)]
enum LiveSurfaceLookup {
    /// Privately registered live `ComObj<DDrawSurface>`, pinned via a
    /// non-resurrecting COM reference.
    Live(PinnedSurface),
    /// Not a live registered allocation (or already retiring with `refs == 0`),
    /// yet its header carries `surface_vtbl()` (forged or retired runtime header).
    /// Callers must reject immediately without falling back to `DDRAWI_*` DDI paths.
    ForgedOrRetired,
    /// Neither a live registered runtime surface nor a `surface_vtbl()` header.
    NotRuntime,
}

#[allow(dead_code)]
unsafe fn lookup_live_surface(ptr: *mut c_void) -> LiveSurfaceLookup {
    if ptr.is_null() {
        return LiveSurfaceLookup::NotRuntime;
    }
    let addr = ptr as usize;

    let found = {
        let reg = live_surfaces().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = reg.get(&addr) {
            let surf_ptr = addr as PSurface;
            let pinned = (*surf_ptr)
                .refs
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
                    if r > 0 {
                        r.checked_add(1)
                    } else {
                        None
                    }
                })
                .is_ok();
            Some(if pinned {
                LiveSurfaceLookup::Live(PinnedSurface { ptr: surf_ptr, id })
            } else {
                LiveSurfaceLookup::ForgedOrRetired
            })
        } else {
            None
        }
    };
    if let Some(res) = found {
        return res;
    }

    if crate::kernel32::memory::guest_io_accessible(addr, std::mem::size_of::<usize>(), false) {
        let vt = std::ptr::read_unaligned(ptr.cast::<*const usize>());
        if vt == surface_vtbl() {
            return LiveSurfaceLookup::ForgedOrRetired;
        }
    }

    LiveSurfaceLookup::NotRuntime
}

unsafe fn release_live_surface(this: PSurface) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = match (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
            (r > 0).then_some(r - 1)
        }) {
        Ok(prev) => prev,
        Err(_) => return 0,
    };
    if prev > 1 {
        return prev - 1;
    }
    // Unregister BEFORE taking exclusive `Box::from_raw` ownership so any
    // concurrent `lookup_live_surface` finishes inspecting `refs` first.
    let retired_id = unregister_live_surface(this as usize);
    (*this).inner.self_addr.store(0, Ordering::Release);
    if let Some(id) = retired_id {
        notify_surface_retired(id);
    }
    drop(Box::from_raw(this));
    0
}

unsafe extern "win64" fn dds_add_ref(this: PSurface) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this)
        .refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
            if r > 0 {
                r.checked_add(1)
            } else {
                None
            }
        })
        .map(|prev| prev + 1)
        .unwrap_or(0)
}

unsafe extern "win64" fn dds_release(this: PSurface) -> u32 {
    release_live_surface(this)
}

unsafe fn new_dd_surface(ddraw: PDDraw, mut desc: DDSURFACEDESC2) -> PSurface {
    let mode = d3d9::current_display_mode(0);
    if desc.width == 0 {
        desc.width = mode.width;
    }
    if desc.height == 0 {
        desc.height = mode.height;
    }
    if desc.pixel_format.rgb_bit_count == 0 {
        desc.pixel_format = DDPIXELFORMAT::x8r8g8b8();
    }
    let bpp = ((desc.pixel_format.rgb_bit_count + 7) / 8).clamp(1, 16) as usize;
    let pitch = (desc.width as usize).saturating_mul(bpp);
    desc.pitch_or_linear_size = pitch as i32;
    desc.flags |= DDSD_WIDTH | DDSD_HEIGHT | DDSD_PITCH | DDSD_PIXELFORMAT | DDSD_CAPS;
    let total = pitch.saturating_mul(desc.height as usize).min(64 * 1024 * 1024);

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let surf = ComObj::new(
        surface_vtbl(),
        DDrawSurface {
            ddraw,
            self_addr: AtomicUsize::new(0),
            desc: Mutex::new(desc),
            pixels: Mutex::new(vec![0u8; total]),
            attached: Mutex::new(Vec::new()),
            clipper: Mutex::new(std::ptr::null_mut()),
            palette: Mutex::new(std::ptr::null_mut()),
            color_keys: Mutex::new([None; 4]),
            overlay_pos: Mutex::new((0, 0)),
            uniqueness: AtomicU32::new(1),
            priority: AtomicU32::new(0),
            lod: AtomicU32::new(0),
            private: Mutex::new(PrivateData::default()),
        },
    );
    register_live_surface(surf);

    // If DDSCAPS_COMPLEX + DDSCAPS_FLIP + backbuffer count > 0, attach backbuffer surface(s)
    if (desc.dds_caps.caps & (DDSCAPS_COMPLEX | DDSCAPS_FLIP)) == (DDSCAPS_COMPLEX | DDSCAPS_FLIP)
        && (desc.flags & DDSD_BACKBUFFERCOUNT) != 0
        && desc.back_buffer_count > 0
    {
        let mut bb_desc = desc;
        bb_desc.back_buffer_count = 0;
        bb_desc.flags &= !DDSD_BACKBUFFERCOUNT;
        bb_desc.dds_caps.caps = (desc.dds_caps.caps & !(DDSCAPS_PRIMARYSURFACE | DDSCAPS_COMPLEX)) | DDSCAPS_BACKBUFFER;
        let bb = new_dd_surface(ddraw, bb_desc);
        ComObj::inner(surf)
            .attached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(bb as *mut c_void);
    }

    surf
}

unsafe extern "win64" fn dds_qi(this: PSurface, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IDirectDrawSurface,
            IID_IDirectDrawSurface2,
            IID_IDirectDrawSurface3,
            IID_IDirectDrawSurface4,
            IID_IDirectDrawSurface7,
        ],
    )
}

unsafe extern "win64" fn dds_add_attached(this: PSurface, attach: *mut c_void) -> HRESULT {
    if this.is_null() || attach.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    com_call_add_ref(attach);
    ComObj::inner(this)
        .attached
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(attach);
    DD_OK
}

unsafe extern "win64" fn dds_add_overlay_dirty(_this: PSurface, _r: *const RECT) -> HRESULT {
    DD_OK
}

unsafe extern "win64" fn dds_blt(
    this: PSurface,
    _dst_rect: *const RECT,
    src_surf: *mut c_void,
    _src_rect: *const RECT,
    _flags: u32,
    _bltfx: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    if !src_surf.is_null() && src_surf != this as *mut c_void {
        if let Some(src) = ComObj::<DDrawSurface>::from_iface(src_surf, surface_vtbl()) {
            let bytes = src.inner.pixels.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut dst = ComObj::inner(this).pixels.lock().unwrap_or_else(|e| e.into_inner());
            let n = bytes.len().min(dst.len());
            dst[..n].copy_from_slice(&bytes[..n]);
        }
    }
    ComObj::inner(this).uniqueness.fetch_add(1, Ordering::AcqRel);
    DD_OK
}

unsafe extern "win64" fn dds_blt_batch(_this: PSurface, _batch: *mut c_void, _count: u32, _flags: u32) -> HRESULT {
    DDERR_UNSUPPORTED
}

unsafe extern "win64" fn dds_blt_fast(
    this: PSurface,
    _x: u32,
    _y: u32,
    src_surf: *mut c_void,
    src_rect: *const RECT,
    _trans: u32,
) -> HRESULT {
    dds_blt(this, std::ptr::null(), src_surf, src_rect, 0, std::ptr::null())
}

unsafe extern "win64" fn dds_del_attached(this: PSurface, _flags: u32, attach: *mut c_void) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    let removed = {
        let mut g = ComObj::inner(this).attached.lock().unwrap_or_else(|e| e.into_inner());
        if attach.is_null() {
            std::mem::take(&mut *g)
        } else if let Some(pos) = g.iter().position(|&p| p == attach) {
            vec![g.remove(pos)]
        } else {
            return DDERR_NOTFOUND;
        }
    };
    for p in removed {
        com_call_release(p);
    }
    DD_OK
}

unsafe extern "win64" fn dds_enum_attached(
    this: PSurface,
    ctx: *mut c_void,
    cb: *mut c_void,
) -> HRESULT {
    if this.is_null() || cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let list = ComObj::inner(this).attached.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for s in list {
        com_call_add_ref(s);
        let mut desc = if let Some(so) = ComObj::<DDrawSurface>::from_iface(s, surface_vtbl()) {
            *so.inner.desc.lock().unwrap_or_else(|e| e.into_inner())
        } else {
            DDSURFACEDESC2::default()
        };
        let ret = crate::call_guest8(
            cb as usize,
            s as u64,
            &mut desc as *mut DDSURFACEDESC2 as u64,
            ctx as u64,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if ret == DDENUMRET_CANCEL {
            break;
        }
    }
    DD_OK
}

unsafe extern "win64" fn dds_enum_overlay(_this: PSurface, _flags: u32, _ctx: *mut c_void, cb: *mut c_void) -> HRESULT {
    if cb.is_null() { DDERR_INVALIDPARAMS } else { DD_OK }
}

unsafe extern "win64" fn dds_flip(this: PSurface, _target: *mut c_void, _flags: u32) -> HRESULT {
    if this.is_null() {
        return DDERR_INVALIDOBJECT;
    }
    let bb_ptr = {
        ComObj::inner(this)
            .attached
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .first()
            .copied()
    };
    if let Some(bb) = bb_ptr {
        if let Some(bbo) = ComObj::<DDrawSurface>::from_iface(bb, surface_vtbl()) {
            let bb_bytes = bbo.inner.pixels.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let mut front = ComObj::inner(this).pixels.lock().unwrap_or_else(|e| e.into_inner());
            let n = bb_bytes.len().min(front.len());
            front[..n].copy_from_slice(&bb_bytes[..n]);
        }
    }
    ComObj::inner(this).uniqueness.fetch_add(1, Ordering::AcqRel);
    DD_OK
}

unsafe extern "win64" fn dds_get_attached(
    this: PSurface,
    caps: *mut DDSCAPS2,
    out_surf: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surf);
    if this.is_null() || caps.is_null() || out_surf.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let want = std::ptr::read_unaligned(caps).caps;
    let found = {
        let g = ComObj::inner(this).attached.lock().unwrap_or_else(|e| e.into_inner());
        g.iter()
            .copied()
            .find(|&p| {
                if let Some(so) = ComObj::<DDrawSurface>::from_iface(p, surface_vtbl()) {
                    let c = so.inner.desc.lock().unwrap_or_else(|e| e.into_inner()).dds_caps.caps;
                    (c & want) == want
                } else {
                    false
                }
            })
            .or_else(|| g.first().copied())
    };
    let Some(s) = found else {
        return DDERR_NOTFOUND;
    };
    com_call_add_ref(s);
    std::ptr::write_unaligned(out_surf, s);
    DD_OK
}

unsafe extern "win64" fn dds_get_blt_status(_this: PSurface, _flags: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_get_caps(this: PSurface, out: *mut DDSCAPS2) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let c = ComObj::inner(this).desc.lock().unwrap_or_else(|e| e.into_inner()).dds_caps;
    std::ptr::write_unaligned(out, c);
    DD_OK
}
unsafe extern "win64" fn dds_get_clipper(this: PSurface, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let p = *ComObj::inner(this).clipper.lock().unwrap_or_else(|e| e.into_inner());
    if p.is_null() { return DDERR_NOCLIPPERATTACHED; }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    DD_OK
}
unsafe extern "win64" fn dds_get_color_key(this: PSurface, flags: u32, out: *mut DDCOLORKEY) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let idx = match flags { 1 => 0, 2 => 1, 4 => 2, 8 => 3, _ => return DDERR_INVALIDPARAMS };
    let Some(ck) = ComObj::inner(this).color_keys.lock().unwrap_or_else(|e| e.into_inner())[idx] else {
        return DDERR_NOTFOUND;
    };
    std::ptr::write_unaligned(out, ck);
    DD_OK
}
unsafe extern "win64" fn dds_get_dc(_this: PSurface, out_hdc: *mut HANDLE) -> HRESULT {
    if out_hdc.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out_hdc, std::ptr::null_mut());
    DDERR_UNSUPPORTED
}
unsafe extern "win64" fn dds_get_flip_status(_this: PSurface, _flags: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_get_overlay_pos(this: PSurface, out_x: *mut i32, out_y: *mut i32) -> HRESULT {
    if this.is_null() || out_x.is_null() || out_y.is_null() { return DDERR_INVALIDPARAMS; }
    let (x, y) = *ComObj::inner(this).overlay_pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out_x, x);
    std::ptr::write_unaligned(out_y, y);
    DD_OK
}
unsafe extern "win64" fn dds_get_palette(this: PSurface, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let p = *ComObj::inner(this).palette.lock().unwrap_or_else(|e| e.into_inner());
    if p.is_null() { return DDERR_NOPALETTEATTACHED; }
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    DD_OK
}
unsafe extern "win64" fn dds_get_pixel_format(this: PSurface, out: *mut DDPIXELFORMAT) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let pf = ComObj::inner(this).desc.lock().unwrap_or_else(|e| e.into_inner()).pixel_format;
    std::ptr::write_unaligned(out, pf);
    DD_OK
}
unsafe extern "win64" fn dds_get_surface_desc(this: PSurface, out: *mut DDSURFACEDESC2) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let req_sz = std::ptr::read_unaligned(out as *const u32) as usize;
    let d = *ComObj::inner(this).desc.lock().unwrap_or_else(|e| e.into_inner());
    let copy_len = if req_sz == 0 || req_sz >= std::mem::size_of::<DDSURFACEDESC2>() {
        std::mem::size_of::<DDSURFACEDESC2>()
    } else {
        req_sz
    };
    std::ptr::copy_nonoverlapping(&d as *const DDSURFACEDESC2 as *const u8, out as *mut u8, copy_len);
    DD_OK
}
unsafe extern "win64" fn dds_initialize(_this: PSurface, _dd: *mut c_void, _desc: *mut DDSURFACEDESC2) -> HRESULT {
    DDERR_ALREADYINITIALIZED
}
unsafe extern "win64" fn dds_is_lost(_this: PSurface) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_lock(
    this: PSurface,
    _rect: *const RECT,
    desc_out: *mut DDSURFACEDESC2,
    _flags: u32,
    _event: HANDLE,
) -> HRESULT {
    if this.is_null() || desc_out.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let req_sz = std::ptr::read_unaligned(desc_out as *const u32) as usize;
    let ptr = {
        let mut px = ComObj::inner(this).pixels.lock().unwrap_or_else(|e| e.into_inner());
        px.as_mut_ptr() as *mut c_void
    };
    let mut d = *ComObj::inner(this).desc.lock().unwrap_or_else(|e| e.into_inner());
    d.surface = ptr;
    d.flags |= DDSD_LPSURFACE;
    let copy_len = if req_sz == 0 || req_sz >= std::mem::size_of::<DDSURFACEDESC2>() {
        std::mem::size_of::<DDSURFACEDESC2>()
    } else {
        req_sz
    };
    std::ptr::copy_nonoverlapping(&d as *const DDSURFACEDESC2 as *const u8, desc_out as *mut u8, copy_len);
    DD_OK
}
unsafe extern "win64" fn dds_release_dc(_this: PSurface, _hdc: HANDLE) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_restore(_this: PSurface) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_set_clipper(this: PSurface, clip: *mut c_void) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    if !clip.is_null() { com_call_add_ref(clip); }
    let old = {
        let mut g = ComObj::inner(this).clipper.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, clip)
    };
    if !old.is_null() { com_call_release(old); }
    DD_OK
}
unsafe extern "win64" fn dds_set_color_key(this: PSurface, flags: u32, ck: *const DDCOLORKEY) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    let idx = match flags & 0xF { 1 => 0, 2 => 1, 4 => 2, 8 => 3, _ => return DDERR_INVALIDPARAMS };
    let val = if ck.is_null() { None } else { Some(std::ptr::read_unaligned(ck)) };
    ComObj::inner(this).color_keys.lock().unwrap_or_else(|e| e.into_inner())[idx] = val;
    DD_OK
}
unsafe extern "win64" fn dds_set_overlay_pos(this: PSurface, x: i32, y: i32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    *ComObj::inner(this).overlay_pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y);
    DD_OK
}
unsafe extern "win64" fn dds_set_palette(this: PSurface, pal: *mut c_void) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    if !pal.is_null() { com_call_add_ref(pal); }
    let old = {
        let mut g = ComObj::inner(this).palette.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *g, pal)
    };
    if !old.is_null() { com_call_release(old); }
    DD_OK
}
unsafe extern "win64" fn dds_unlock(this: PSurface, _rect: *const RECT) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    ComObj::inner(this).uniqueness.fetch_add(1, Ordering::AcqRel);
    DD_OK
}
unsafe extern "win64" fn dds_update_overlay(_this: PSurface, _sr: *const RECT, _dst: *mut c_void, _dr: *const RECT, _fl: u32, _fx: *const c_void) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_update_overlay_disp(_this: PSurface, _fl: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_update_overlay_z(_this: PSurface, _fl: u32, _ref_s: *mut c_void) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_get_dd_iface(this: PSurface, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let dd = ComObj::inner(this).ddraw;
    if !dd.is_null() {
        ComObj::add_ref(dd);
    }
    std::ptr::write_unaligned(out, dd as *mut c_void);
    DD_OK
}
unsafe extern "win64" fn dds_page_lock(_this: PSurface, _fl: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_page_unlock(_this: PSurface, _fl: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dds_set_surface_desc(this: PSurface, desc: *const DDSURFACEDESC2, _fl: u32) -> HRESULT {
    if this.is_null() || desc.is_null() { return DDERR_INVALIDPARAMS; }
    *ComObj::inner(this).desc.lock().unwrap_or_else(|e| e.into_inner()) = std::ptr::read_unaligned(desc);
    DD_OK
}
unsafe extern "win64" fn dds_set_pd(this: PSurface, g: *const Guid, data: *const c_void, sz: u32, fl: u32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    if (fl & 1) != 0 {
        ComObj::inner(this).private.lock().unwrap_or_else(|e| e.into_inner()).set_private_data_interface(g, data as *mut c_void)
    } else {
        ComObj::inner(this).private.lock().unwrap_or_else(|e| e.into_inner()).set_private_data(g, sz, data)
    }
}
unsafe extern "win64" fn dds_get_pd(this: PSurface, g: *const Guid, data: *mut c_void, sz: *mut u32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    match ComObj::inner(this).private.lock().unwrap_or_else(|e| e.into_inner()).get_private_data(g, sz, data) {
        crate::com::DXGI_ERROR_NOT_FOUND => DDERR_NOTFOUND,
        other => other,
    }
}
unsafe extern "win64" fn dds_free_pd(this: PSurface, g: *const Guid) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    let _ = ComObj::inner(this).private.lock().unwrap_or_else(|e| e.into_inner()).set_private_data(g, 0, std::ptr::null());
    DD_OK
}
unsafe extern "win64" fn dds_get_uniqueness(this: PSurface, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, ComObj::inner(this).uniqueness.load(Ordering::Acquire));
    DD_OK
}
unsafe extern "win64" fn dds_change_uniqueness(this: PSurface) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    ComObj::inner(this).uniqueness.fetch_add(1, Ordering::AcqRel);
    DD_OK
}
unsafe extern "win64" fn dds_set_priority(this: PSurface, p: u32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    ComObj::inner(this).priority.store(p, Ordering::Release);
    DD_OK
}
unsafe extern "win64" fn dds_get_priority(this: PSurface, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, ComObj::inner(this).priority.load(Ordering::Acquire));
    DD_OK
}
unsafe extern "win64" fn dds_set_lod(this: PSurface, l: u32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    ComObj::inner(this).lod.store(l, Ordering::Release);
    DD_OK
}
unsafe extern "win64" fn dds_get_lod(this: PSurface, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, ComObj::inner(this).lod.load(Ordering::Acquire));
    DD_OK
}

fn surface_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 49]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        dds_qi as *const () as usize,                 // 0
        dds_add_ref as *const () as usize,            // 1
        dds_release as *const () as usize,            // 2
        dds_add_attached as *const () as usize,       // 3
        dds_add_overlay_dirty as *const () as usize,  // 4
        dds_blt as *const () as usize,                // 5
        dds_blt_batch as *const () as usize,          // 6
        dds_blt_fast as *const () as usize,           // 7
        dds_del_attached as *const () as usize,       // 8
        dds_enum_attached as *const () as usize,      // 9
        dds_enum_overlay as *const () as usize,       // 10
        dds_flip as *const () as usize,               // 11
        dds_get_attached as *const () as usize,       // 12
        dds_get_blt_status as *const () as usize,     // 13
        dds_get_caps as *const () as usize,           // 14
        dds_get_clipper as *const () as usize,        // 15
        dds_get_color_key as *const () as usize,      // 16
        dds_get_dc as *const () as usize,             // 17
        dds_get_flip_status as *const () as usize,    // 18
        dds_get_overlay_pos as *const () as usize,    // 19
        dds_get_palette as *const () as usize,        // 20
        dds_get_pixel_format as *const () as usize,   // 21
        dds_get_surface_desc as *const () as usize,   // 22
        dds_initialize as *const () as usize,         // 23
        dds_is_lost as *const () as usize,            // 24
        dds_lock as *const () as usize,               // 25
        dds_release_dc as *const () as usize,         // 26
        dds_restore as *const () as usize,            // 27
        dds_set_clipper as *const () as usize,        // 28
        dds_set_color_key as *const () as usize,      // 29
        dds_set_overlay_pos as *const () as usize,    // 30
        dds_set_palette as *const () as usize,        // 31
        dds_unlock as *const () as usize,             // 32
        dds_update_overlay as *const () as usize,     // 33
        dds_update_overlay_disp as *const () as usize,// 34
        dds_update_overlay_z as *const () as usize,   // 35
        dds_get_dd_iface as *const () as usize,       // 36
        dds_page_lock as *const () as usize,          // 37
        dds_page_unlock as *const () as usize,        // 38
        dds_set_surface_desc as *const () as usize,   // 39
        dds_set_pd as *const () as usize,             // 40
        dds_get_pd as *const () as usize,             // 41
        dds_free_pd as *const () as usize,            // 42
        dds_get_uniqueness as *const () as usize,     // 43
        dds_change_uniqueness as *const () as usize,  // 44
        dds_set_priority as *const () as usize,       // 45
        dds_get_priority as *const () as usize,       // 46
        dds_set_lod as *const () as usize,            // 47
        dds_get_lod as *const () as usize,            // 48
    ])
}

// ---------------------------------------------------------------------------
// IDirectDraw7 (30 vtable slots, also answers IDirectDraw..IDirectDraw4)
// ---------------------------------------------------------------------------

struct DDrawState {
    initialized: bool,
    coop_hwnd: HWND,
    coop_flags: u32,
    width: u32,
    height: u32,
    bpp: u32,
    refresh_hz: u32,
}
unsafe impl Send for DDrawState {}
unsafe impl Sync for DDrawState {}

struct DDrawObj {
    state: Mutex<DDrawState>,
}
impl Drop for DDrawObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PDDraw = *mut ComObj<DDrawObj>;

unsafe extern "win64" fn dd_qi(this: PDDraw, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IDirectDraw,
            IID_IDirectDraw2,
            IID_IDirectDraw3,
            IID_IDirectDraw4,
            IID_IDirectDraw7,
        ],
    )
}
unsafe extern "win64" fn dd_compact(_this: PDDraw) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_create_clipper(_this: PDDraw, _flags: u32, out: *mut *mut c_void, outer: *mut c_void) -> HRESULT {
    write_null_out(out);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    if out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, new_clipper(true) as *mut c_void);
    DD_OK
}
unsafe extern "win64" fn dd_create_palette(
    _this: PDDraw,
    flags: u32,
    entries: *const u32,
    out: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    if out.is_null() { return DDERR_INVALIDPARAMS; }
    let mut table = [0u32; 256];
    if !entries.is_null() {
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = std::ptr::read_unaligned(entries.add(i));
        }
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(palette_vtbl(), DDrawPalette { caps: flags, entries: Mutex::new(table) });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    DD_OK
}
unsafe extern "win64" fn dd_create_surface(
    this: PDDraw,
    desc_ptr: *const DDSURFACEDESC2,
    out_surf: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    write_null_out(out_surf);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    if this.is_null() || desc_ptr.is_null() || out_surf.is_null() { return DDERR_INVALIDPARAMS; }
    let sz = std::ptr::read_unaligned(desc_ptr as *const u32) as usize;
    let mut desc = DDSURFACEDESC2::default();
    let copy_len = if sz == 0 || sz >= std::mem::size_of::<DDSURFACEDESC2>() {
        std::mem::size_of::<DDSURFACEDESC2>()
    } else {
        sz
    };
    std::ptr::copy_nonoverlapping(desc_ptr as *const u8, &mut desc as *mut DDSURFACEDESC2 as *mut u8, copy_len);
    desc.size = std::mem::size_of::<DDSURFACEDESC2>() as u32;
    let surf = new_dd_surface(this, desc);
    std::ptr::write_unaligned(out_surf, surf as *mut c_void);
    DD_OK
}
unsafe extern "win64" fn dd_duplicate_surface(
    this: PDDraw,
    src: *mut c_void,
    out_dst: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_dst);
    if this.is_null() || src.is_null() || out_dst.is_null() { return DDERR_INVALIDPARAMS; }
    let Some(so) = ComObj::<DDrawSurface>::from_iface(src, surface_vtbl()) else {
        return DDERR_INVALIDPARAMS;
    };
    let desc = *so.inner.desc.lock().unwrap_or_else(|e| e.into_inner());
    let dup = new_dd_surface(this, desc);
    let data = so.inner.pixels.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut dst_px = ComObj::inner(dup).pixels.lock().unwrap_or_else(|e| e.into_inner());
    let n = data.len().min(dst_px.len());
    dst_px[..n].copy_from_slice(&data[..n]);
    std::ptr::write_unaligned(out_dst, dup as *mut c_void);
    DD_OK
}
unsafe extern "win64" fn dd_enum_display_modes(
    _this: PDDraw,
    _flags: u32,
    _filter: *const DDSURFACEDESC2,
    ctx: *mut c_void,
    cb: *mut c_void,
) -> HRESULT {
    if cb.is_null() { return DDERR_INVALIDPARAMS; }
    let modes = d3d9::adapter_modes_for_format(0, d3d9::D3DFMT_X8R8G8B8);
    for m in modes {
        let mut d = DDSURFACEDESC2 {
            size: std::mem::size_of::<DDSURFACEDESC2>() as u32,
            flags: DDSD_WIDTH | DDSD_HEIGHT | DDSD_PITCH | DDSD_PIXELFORMAT | DDSD_REFRESHRATE,
            height: m.height,
            width: m.width,
            pitch_or_linear_size: (m.width * 4) as i32,
            mip_map_count_or_refresh: m.refresh_rate,
            pixel_format: DDPIXELFORMAT::x8r8g8b8(),
            ..Default::default()
        };
        let ret = crate::call_guest8(cb as usize, &mut d as *mut DDSURFACEDESC2 as u64, ctx as u64, 0, 0, 0, 0, 0, 0) as BOOL;
        if ret == DDENUMRET_CANCEL { break; }
    }
    DD_OK
}
unsafe extern "win64" fn dd_enum_surfaces(_this: PDDraw, _flags: u32, _desc: *const DDSURFACEDESC2, _ctx: *mut c_void, cb: *mut c_void) -> HRESULT {
    if cb.is_null() { DDERR_INVALIDPARAMS } else { DD_OK }
}
unsafe extern "win64" fn dd_flip_to_gdi(_this: PDDraw) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_get_caps(
    _this: PDDraw,
    hw_caps: *mut DDCAPS_DX7,
    hel_caps: *mut DDCAPS_DX7,
) -> HRESULT {
    if hw_caps.is_null() && hel_caps.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let vram = mtl::device().map(|d| d.reported_vram()).unwrap_or(512 << 20).min(0x7FFF_0000) as u32;
    let fill = |dst: *mut DDCAPS_DX7| {
        let req = std::ptr::read_unaligned(dst as *const u32) as usize;
        let mut c: DDCAPS_DX7 = std::mem::zeroed();
        c.size = if req == 0 { std::mem::size_of::<DDCAPS_DX7>() as u32 } else { req as u32 };
        c.caps = 0x8540_0041; // BLT | BLTQUEUE | BLTSTRETCH | CANBLTSYSMEM | COLORKEY | GDI | 3D
        c.caps2 = 0x0002_0000; // CANRENDERWINDOWED
        c.ckey_caps = 0x0000_0200; // SRCBLT
        c.fx_caps = 0x0000_03FF;
        c.zbuffer_bit_depths = 0x0000_0600; // 16 | 24
        c.vid_mem_total = vram;
        c.vid_mem_free = vram;
        c.dds_caps = DDSCAPS2 { caps: 0x1000_021C, caps2: 0, caps3: 0, caps4: 0 };
        let copy_len = if req == 0 || req >= std::mem::size_of::<DDCAPS_DX7>() {
            std::mem::size_of::<DDCAPS_DX7>()
        } else {
            req
        };
        std::ptr::copy_nonoverlapping(&c as *const DDCAPS_DX7 as *const u8, dst as *mut u8, copy_len);
    };
    if !hw_caps.is_null() { fill(hw_caps); }
    if !hel_caps.is_null() { fill(hel_caps); }
    DD_OK
}
unsafe extern "win64" fn dd_get_display_mode(this: PDDraw, out: *mut DDSURFACEDESC2) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let req_sz = std::ptr::read_unaligned(out as *const u32) as usize;
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let d = DDSURFACEDESC2 {
        size: if req_sz == 0 { std::mem::size_of::<DDSURFACEDESC2>() as u32 } else { req_sz as u32 },
        flags: DDSD_WIDTH | DDSD_HEIGHT | DDSD_PITCH | DDSD_PIXELFORMAT | DDSD_REFRESHRATE,
        height: st.height,
        width: st.width,
        pitch_or_linear_size: (st.width * (st.bpp / 8).max(1)) as i32,
        mip_map_count_or_refresh: st.refresh_hz,
        pixel_format: DDPIXELFORMAT::x8r8g8b8(),
        ..Default::default()
    };
    let copy_len = if req_sz == 0 || req_sz >= std::mem::size_of::<DDSURFACEDESC2>() {
        std::mem::size_of::<DDSURFACEDESC2>()
    } else {
        req_sz
    };
    std::ptr::copy_nonoverlapping(&d as *const DDSURFACEDESC2 as *const u8, out as *mut u8, copy_len);
    DD_OK
}
unsafe extern "win64" fn dd_get_fourcc(_this: PDDraw, num: *mut u32, _codes: *mut u32) -> HRESULT {
    if num.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(num, 0);
    DD_OK
}
unsafe extern "win64" fn dd_get_gdi_surface(_this: PDDraw, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    DDERR_NOTFOUND
}
unsafe extern "win64" fn dd_get_monitor_freq(this: PDDraw, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() { return DDERR_INVALIDPARAMS; }
    let hz = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).refresh_hz;
    std::ptr::write_unaligned(out, hz);
    DD_OK
}
unsafe extern "win64" fn dd_get_scanline(_this: PDDraw, out: *mut u32) -> HRESULT {
    if out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, 0);
    DD_OK
}
unsafe extern "win64" fn dd_get_vblank(_this: PDDraw, out: *mut BOOL) -> HRESULT {
    if out.is_null() { return DDERR_INVALIDPARAMS; }
    std::ptr::write_unaligned(out, FALSE);
    DD_OK
}
unsafe extern "win64" fn dd_initialize(this: PDDraw, _guid: *const Guid) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized { return DDERR_ALREADYINITIALIZED; }
    st.initialized = true;
    DD_OK
}
unsafe extern "win64" fn dd_restore_display_mode(this: PDDraw) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    let m = d3d9::current_display_mode(0);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.width = m.width;
    st.height = m.height;
    st.bpp = 32;
    st.refresh_hz = m.refresh_rate;
    DD_OK
}
unsafe extern "win64" fn dd_set_coop_level(this: PDDraw, hwnd: HWND, flags: u32) -> HRESULT {
    if this.is_null() { return DDERR_INVALIDOBJECT; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.coop_hwnd = hwnd;
    st.coop_flags = flags;
    DD_OK
}
unsafe extern "win64" fn dd_set_display_mode(
    this: PDDraw,
    w: u32,
    h: u32,
    bpp: u32,
    refresh: u32,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || w == 0 || h == 0 || bpp == 0 { return DDERR_INVALIDPARAMS; }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.width = w;
    st.height = h;
    st.bpp = bpp;
    if refresh != 0 { st.refresh_hz = refresh; }
    DD_OK
}
unsafe extern "win64" fn dd_wait_vblank(_this: PDDraw, _flags: u32, _ev: HANDLE) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_get_avail_vid_mem(
    _this: PDDraw,
    _caps: *const DDSCAPS2,
    total: *mut u32,
    free: *mut u32,
) -> HRESULT {
    let vram = mtl::device().map(|d| d.reported_vram()).unwrap_or(512 << 20).min(0x7FFF_0000) as u32;
    if !total.is_null() { std::ptr::write_unaligned(total, vram); }
    if !free.is_null() { std::ptr::write_unaligned(free, vram); }
    DD_OK
}
unsafe extern "win64" fn dd_get_surface_from_dc(_this: PDDraw, _hdc: HANDLE, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    DDERR_NOTFOUND
}
unsafe extern "win64" fn dd_restore_all(_this: PDDraw) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_test_coop(_this: PDDraw) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_get_device_id(
    _this: PDDraw,
    out: *mut DDDEVICEIDENTIFIER2,
    _flags: u32,
) -> HRESULT {
    if out.is_null() { return DDERR_INVALIDPARAMS; }
    let mtl_dev = mtl::device();
    let desc = mtl_dev.map(|d| d.name.as_str()).unwrap_or("Apple Silicon GPU");
    let dev_id = mtl_dev.map(|d| d.pci_device_id()).unwrap_or(0x0001);
    let mut id = DDDEVICEIDENTIFIER2 {
        driver: [0; 512],
        description: [0; 512],
        driver_version: UMD_DRIVER_VERSION as i64,
        vendor_id: VENDOR_APPLE,
        device_id: dev_id,
        sub_sys_id: SUBSYS_APPLE,
        revision: REVISION_APPLE,
        device_identifier: guid("d7b7106b-0007-11cf-b063-0020afc2cd35"),
        whql_level: 1,
    };
    copy_cstr_buf(&mut id.driver, "ddraw_metal.dll");
    copy_cstr_buf(&mut id.description, desc);
    std::ptr::write_unaligned(out, id);
    DD_OK
}
unsafe extern "win64" fn dd_start_mode_test(_this: PDDraw, _modes: *mut c_void, _num: u32, _flags: u32) -> HRESULT { DD_OK }
unsafe extern "win64" fn dd_eval_mode(_this: PDDraw, _flags: u32, timeout: *mut u32) -> HRESULT {
    if !timeout.is_null() { std::ptr::write_unaligned(timeout, 0); }
    DD_OK
}

fn ddraw_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 30]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        dd_qi as *const () as usize,                 // 0
        com_add_ref::<DDrawObj> as *const () as usize,// 1
        com_release::<DDrawObj> as *const () as usize,// 2
        dd_compact as *const () as usize,            // 3
        dd_create_clipper as *const () as usize,     // 4
        dd_create_palette as *const () as usize,     // 5
        dd_create_surface as *const () as usize,     // 6
        dd_duplicate_surface as *const () as usize,  // 7
        dd_enum_display_modes as *const () as usize, // 8
        dd_enum_surfaces as *const () as usize,      // 9
        dd_flip_to_gdi as *const () as usize,        // 10
        dd_get_caps as *const () as usize,           // 11
        dd_get_display_mode as *const () as usize,   // 12
        dd_get_fourcc as *const () as usize,         // 13
        dd_get_gdi_surface as *const () as usize,    // 14
        dd_get_monitor_freq as *const () as usize,   // 15
        dd_get_scanline as *const () as usize,       // 16
        dd_get_vblank as *const () as usize,         // 17
        dd_initialize as *const () as usize,         // 18
        dd_restore_display_mode as *const () as usize,// 19
        dd_set_coop_level as *const () as usize,     // 20
        dd_set_display_mode as *const () as usize,   // 21
        dd_wait_vblank as *const () as usize,        // 22
        dd_get_avail_vid_mem as *const () as usize,  // 23
        dd_get_surface_from_dc as *const () as usize,// 24
        dd_restore_all as *const () as usize,        // 25
        dd_test_coop as *const () as usize,          // 26
        dd_get_device_id as *const () as usize,      // 27
        dd_start_mode_test as *const () as usize,    // 28
        dd_eval_mode as *const () as usize,          // 29
    ])
}

pub(crate) fn new_ddraw_obj(initialized: bool) -> *mut c_void {
    register_names();
    let mode = d3d9::current_display_mode(0);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        ddraw_vtbl(),
        DDrawObj {
            state: Mutex::new(DDrawState {
                initialized,
                coop_hwnd: std::ptr::null_mut(),
                coop_flags: 0,
                width: mode.width,
                height: mode.height,
                bpp: 32,
                refresh_hz: mode.refresh_rate,
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IClassFactory for DllGetClassObject
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DDrawClassKind {
    DirectDraw,
    DirectDraw7,
    Clipper,
}

struct DDrawClassFactory {
    kind: DDrawClassKind,
}
impl Drop for DDrawClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PCF = *mut ComObj<DDrawClassFactory>;

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    this: PCF,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if this.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        DDrawClassKind::DirectDraw | DDrawClassKind::DirectDraw7 => {
            let obj = new_ddraw_obj(false) as PDDraw;
            let hr = dd_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        DDrawClassKind::Clipper => {
            let obj = new_clipper(false);
            let hr = clip_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}
unsafe extern "win64" fn cf_lock_server(_this: PCF, _lock: BOOL) -> HRESULT { S_OK }
fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cf_qi as *const () as usize,
        com_add_ref::<DDrawClassFactory> as *const () as usize,
        com_release::<DDrawClassFactory> as *const () as usize,
        cf_create_instance as *const () as usize,
        cf_lock_server as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`ddraw.dll` — NO `#[no_mangle]`!)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DirectDrawCreate(
    _guid: *const Guid,
    out_dd: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_dd);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if out_dd.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    std::ptr::write_unaligned(out_dd, new_ddraw_obj(true));
    DD_OK
}

pub unsafe extern "win64" fn DirectDrawCreateEx(
    _guid: *const Guid,
    out_dd: *mut *mut c_void,
    riid: *const Guid,
    outer: *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_dd);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if out_dd.is_null() || riid.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let Some(iid) = read_guid(riid) else {
        return DDERR_INVALIDPARAMS;
    };
    if iid != IID_IDirectDraw7 && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let obj = new_ddraw_obj(true) as PDDraw;
    let hr = dd_qi(obj, riid, out_dd);
    ComObj::release(obj);
    hr
}

pub unsafe extern "win64" fn DirectDrawCreateClipper(
    _flags: u32,
    out_clipper: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_clipper);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if out_clipper.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    std::ptr::write_unaligned(out_clipper, new_clipper(true) as *mut c_void);
    DD_OK
}

pub unsafe extern "win64" fn DirectDrawEnumerateA(
    cb: *mut c_void,
    ctx: *mut c_void,
) -> HRESULT {
    if cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let desc = b"Primary Display Driver\0";
    let name = b"display\0";
    let _ = crate::call_guest8(
        cb as usize,
        0,
        desc.as_ptr() as u64,
        name.as_ptr() as u64,
        ctx as u64,
        0,
        0,
        0,
        0,
    );
    DD_OK
}

pub unsafe extern "win64" fn DirectDrawEnumerateW(
    cb: *mut c_void,
    ctx: *mut c_void,
) -> HRESULT {
    if cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let desc: Vec<u16> = "Primary Display Driver\0".encode_utf16().collect();
    let name: Vec<u16> = "display\0".encode_utf16().collect();
    let _ = crate::call_guest8(
        cb as usize,
        0,
        desc.as_ptr() as u64,
        name.as_ptr() as u64,
        ctx as u64,
        0,
        0,
        0,
        0,
    );
    DD_OK
}

pub unsafe extern "win64" fn DirectDrawEnumerateExA(
    cb: *mut c_void,
    ctx: *mut c_void,
    flags: u32,
) -> HRESULT {
    if cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let desc = b"Primary Display Driver\0";
    let name = b"display\0";
    let cont = crate::call_guest8(
        cb as usize,
        0,
        desc.as_ptr() as u64,
        name.as_ptr() as u64,
        ctx as u64,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if cont != DDENUMRET_CANCEL && (flags & DDENUM_ATTACHEDSECONDARYDEVICES) != 0 {
        for (idx, mon) in crate::macos::display::monitors().iter().enumerate() {
            let mut g = guid("d7b7106b-0007-11cf-b063-0020afc2cd35");
            g.d1 = g.d1.wrapping_add(idx as u32 + 1);
            let d = format!("{}\0", mon.name);
            let n = format!("\\\\.\\DISPLAY{}\0", idx + 1);
            let hmon = crate::user32::monitor::hmonitor_for_id(mon.id);
            let r = crate::call_guest8(
                cb as usize,
                &g as *const Guid as u64,
                d.as_ptr() as u64,
                n.as_ptr() as u64,
                ctx as u64,
                hmon as u64,
                0,
                0,
                0,
            ) as BOOL;
            if r == DDENUMRET_CANCEL {
                break;
            }
        }
    }
    DD_OK
}

pub unsafe extern "win64" fn DirectDrawEnumerateExW(
    cb: *mut c_void,
    ctx: *mut c_void,
    flags: u32,
) -> HRESULT {
    if cb.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let desc: Vec<u16> = "Primary Display Driver\0".encode_utf16().collect();
    let name: Vec<u16> = "display\0".encode_utf16().collect();
    let cont = crate::call_guest8(
        cb as usize,
        0,
        desc.as_ptr() as u64,
        name.as_ptr() as u64,
        ctx as u64,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if cont != DDENUMRET_CANCEL && (flags & DDENUM_ATTACHEDSECONDARYDEVICES) != 0 {
        for (idx, mon) in crate::macos::display::monitors().iter().enumerate() {
            let mut g = guid("d7b7106b-0007-11cf-b063-0020afc2cd35");
            g.d1 = g.d1.wrapping_add(idx as u32 + 1);
            let d: Vec<u16> = format!("{}\0", mon.name).encode_utf16().collect();
            let n: Vec<u16> = format!("\\\\.\\DISPLAY{}\0", idx + 1).encode_utf16().collect();
            let hmon = crate::user32::monitor::hmonitor_for_id(mon.id);
            let r = crate::call_guest8(
                cb as usize,
                &g as *const Guid as u64,
                d.as_ptr() as u64,
                n.as_ptr() as u64,
                ctx as u64,
                hmon as u64,
                0,
                0,
                0,
            ) as BOOL;
            if r == DDENUMRET_CANCEL {
                break;
            }
        }
    }
    DD_OK
}

pub unsafe extern "win64" fn GetSurfaceFromDC(
    _hdc: HANDLE,
    out_surface: *mut *mut c_void,
    out_dd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_surface);
    write_null_out(out_dd);
    DDERR_NOTFOUND
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(ppv);
    if ppv.is_null() {
        return E_POINTER;
    }
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let kind = if clsid == CLSID_DirectDraw {
        DDrawClassKind::DirectDraw
    } else if clsid == CLSID_DirectDraw7 {
        DDrawClassKind::DirectDraw7
    } else if clsid == CLSID_DirectDrawClipper {
        DDrawClassKind::Clipper
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtbl(), DDrawClassFactory { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;

    unsafe extern "win64" fn test_enum_cb_a(
        _guid: *mut Guid,
        desc: LPCSTR,
        _name: LPCSTR,
        ctx: *mut c_void,
    ) -> BOOL {
        if !desc.is_null() && !ctx.is_null() {
            let count = ctx as *mut u32;
            *count += 1;
        }
        TRUE
    }

    unsafe extern "win64" fn test_enum_ex_cb_w(
        _guid: *mut Guid,
        desc: LPCWSTR,
        _name: LPCWSTR,
        ctx: *mut c_void,
        _hmon: HANDLE,
    ) -> BOOL {
        if !desc.is_null() && !ctx.is_null() {
            let count = ctx as *mut u32;
            *count += 1;
        }
        TRUE
    }

    #[test]
    fn ddraw_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("ddraw.dll"))
            .expect("ddraw.dll missing");
        for name in [
            "DirectDrawCreate",
            "DirectDrawCreateEx",
            "DirectDrawCreateClipper",
            "DirectDrawEnumerateA",
            "DirectDrawEnumerateW",
            "DirectDrawEnumerateExA",
            "DirectDrawEnumerateExW",
            "DllGetClassObject",
            "DllCanUnloadNow",
            "GetSurfaceFromDC",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "ddraw.dll missing export {name}"
            );
        }
    }

    #[test]
    fn ddraw7_surfaces_clipper_enumerate_and_class_factory() {
        unsafe {
            // EnumerateA and EnumerateExW
            let mut n_a = 0u32;
            assert_eq!(
                DirectDrawEnumerateA(
                    test_enum_cb_a as *const () as *mut c_void,
                    &mut n_a as *mut u32 as *mut c_void,
                ),
                DD_OK
            );
            assert_eq!(n_a, 1);

            let mut n_ex = 0u32;
            assert_eq!(
                DirectDrawEnumerateExW(
                    test_enum_ex_cb_w as *const () as *mut c_void,
                    &mut n_ex as *mut u32 as *mut c_void,
                    DDENUM_ATTACHEDSECONDARYDEVICES,
                ),
                DD_OK
            );
            assert!(n_ex >= 2);

            // DirectDrawCreateEx -> IDirectDraw7
            let mut dd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DirectDrawCreateEx(std::ptr::null(), &mut dd, &IID_IDirectDraw7, std::ptr::null_mut()),
                DD_OK
            );
            assert!(!dd.is_null());

            // CreateSurface (primary + flipping backbuffer)
            let desc = DDSURFACEDESC2 {
                size: std::mem::size_of::<DDSURFACEDESC2>() as u32,
                flags: DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_BACKBUFFERCOUNT,
                width: 320,
                height: 240,
                back_buffer_count: 1,
                dds_caps: DDSCAPS2 {
                    caps: DDSCAPS_PRIMARYSURFACE | DDSCAPS_FLIP | DDSCAPS_COMPLEX,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut surf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dd,
                    6, // CreateSurface
                    &desc as *const DDSURFACEDESC2 as u64,
                    &mut surf as *mut *mut c_void as u64,
                    0,
                ),
                DD_OK
            );
            assert!(!surf.is_null());

            // GetAttachedSurface (slot 12) for backbuffer
            let mut want = DDSCAPS2 { caps: DDSCAPS_BACKBUFFER, ..Default::default() };
            let mut bb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    surf,
                    12,
                    &mut want as *mut DDSCAPS2 as u64,
                    &mut bb as *mut *mut c_void as u64,
                    0,
                ),
                DD_OK
            );
            assert!(!bb.is_null());

            // Lock/write/Unlock on backbuffer, Flip on primary
            let mut locked = DDSURFACEDESC2::default();
            let svt = *(bb as *const *const usize);
            let lock_fn: unsafe extern "win64" fn(
                *mut c_void,
                *const RECT,
                *mut DDSURFACEDESC2,
                u32,
                HANDLE,
            ) -> HRESULT = std::mem::transmute(*svt.add(25));
            assert_eq!(lock_fn(bb, std::ptr::null(), &mut locked, 0, std::ptr::null_mut()), DD_OK);
            assert!(!locked.surface.is_null());
            *(locked.surface as *mut u32) = 0xAABB_CCDD;
            assert_eq!(com_call_slot(bb, 32, 0, 0, 0), DD_OK); // Unlock
            assert_eq!(com_call_slot(surf, 11, 0, 0, 0), DD_OK); // Flip

            // Clipper attach + clip list roundtrip
            let mut clip: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectDrawCreateClipper(0, &mut clip, std::ptr::null_mut()), DD_OK);
            assert_eq!(com_call_slot(clip, 8, 0, 0x1000, 0), DD_OK); // SetHWnd
            let mut h: HWND = std::ptr::null_mut();
            assert_eq!(com_call_slot(clip, 4, &mut h as *mut HWND as u64, 0, 0), DD_OK);
            assert_eq!(h as usize, 0x1000);
            assert_eq!(com_call_slot(surf, 28, clip as u64, 0, 0), DD_OK); // SetClipper

            assert_eq!(com_call_release(clip), 1);
            assert_eq!(com_call_release(bb), 1);
            assert_eq!(com_call_release(surf), 0);
            assert_eq!(com_call_release(dd), 0);

            // DllGetClassObject for CLSID_DirectDraw7
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectDraw7, &IID_IClassFactory, &mut cf), S_OK);
            let mut dd2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IDirectDraw7 as *const Guid as u64, &mut dd2 as *mut *mut c_void as u64),
                S_OK
            );
            assert_eq!(com_call_release(dd2), 0);
            assert_eq!(com_call_release(cf), 0);
        }
    }
}
