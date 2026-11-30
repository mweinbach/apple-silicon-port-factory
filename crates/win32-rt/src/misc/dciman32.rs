// Ported from Wine 11.23 dlls/dciman32/ (LGPL-2.1-or-later)
//! `dciman32.dll`: Display Control Interface (DCI) provider, primary/offscreen/overlay
//! surface management, region data queries, and `WinWatch*` window clip trackers.

#![allow(non_camel_case_types, non_snake_case)]

use crate::misc::gdi32::{self, GdiRect};
use crate::teb::set_last_error;
use crate::types::err::{ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::types::{BOOL, DWORD, FALSE, HWND, LPVOID, TRUE};
use crate::user32::{window, LPARAM, RECT};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// DCI return codes (<dciddi.h>)
pub const DCI_OK: i32 = 0;
pub const DCI_FAIL_GENERIC: i32 = -1;
pub const DCI_FAIL_UNSUPPORTEDVERSION: i32 = -2;
pub const DCI_FAIL_INVALIDSURFACE: i32 = -3;
pub const DCI_FAIL_UNSUPPORTED: i32 = -4;
pub const DCI_STATUS_POINTERCHANGED: i32 = 1;
pub const DCI_STATUS_STRIDECHANGED: i32 = 2;
pub const DCI_STATUS_FORMATCHANGED: i32 = 4;
pub const DCI_STATUS_SURFACEINFOCHANGED: i32 = 8;
pub const DCI_STATUS_CHROMAKEYCHANGED: i32 = 16;
pub const DCI_STATUS_WASSTILLDRAWING: i32 = 32;

// DCI caps flags
pub const DCI_SURFACE_TYPE: u32 = 0x0000_000F;
pub const DCI_PRIMARY: u32 = 0x0000_0000;
pub const DCI_OFFSCREEN: u32 = 0x0000_0001;
pub const DCI_OVERLAY: u32 = 0x0000_0002;
pub const DCI_VISIBLE: u32 = 0x0000_0010;
pub const DCI_CHROMAKEY: u32 = 0x0000_0020;
pub const DCI_1632_ACCESS: u32 = 0x0000_0040;
pub const DCI_DWORDSIZE: u32 = 0x0000_0080;
pub const DCI_DWORDALIGN: u32 = 0x0000_0100;
pub const DCI_WRITEONLY: u32 = 0x0000_0200;
pub const DCI_ASYNC: u32 = 0x0000_0400;

const RDH_RECTANGLES: u32 = 1;
const HORZRES: i32 = 8;
const VERTRES: i32 = 10;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

/// Exact x64 layout of `DCISURFACEINFO` (`<dciddi.h>`): 88 bytes, zero implicit padding.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DCISURFACEINFO {
    pub dwSize: u32,
    pub dwDCICaps: u32,
    pub dwCompression: u32,
    pub dwMask: [u32; 3],
    pub dwWidth: u32,
    pub dwHeight: u32,
    pub lStride: i32,
    pub dwBitCount: u32,
    pub dwOffSurface: usize,
    pub wSelSurface: u16,
    pub wReserved: u16,
    pub dwReserved1: u32,
    pub dwReserved2: u32,
    pub dwReserved3: u32,
    pub BeginAccess: usize,
    pub EndAccess: usize,
    pub DestroySurface: usize,
}
const _: () = assert!(std::mem::size_of::<DCISURFACEINFO>() == 88);

/// Exact x64 layout of `DCIOFFSCREEN` (`<dciddi.h>`): extends `DCISURFACEINFO` with
/// Draw / SetClipList / SetDestination callbacks and clip/destination metadata.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DCIOFFSCREEN {
    pub dciInfo: DCISURFACEINFO,
    pub Draw: usize,
    pub SetClipList: usize,
    pub SetDestination: usize,
}
const _: () = assert!(std::mem::size_of::<DCIOFFSCREEN>() == 112);

/// Exact x64 layout of `DCIOVERLAY` (`<dciddi.h>`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DCIOVERLAY {
    pub dciInfo: DCISURFACEINFO,
    pub dwChromakeyValue: u32,
    pub dwChromakeyMask: u32,
}
const _: () = assert!(std::mem::size_of::<DCIOVERLAY>() == 96);

struct SurfaceRecord {
    /// Guest-accessible `DCISURFACEINFO` (or `DCIOFFSCREEN`/`DCIOVERLAY`) heap block.
    info_ptr: usize,
    /// Backing pixel buffer allocated from `crate::heap`.
    pixels_ptr: usize,
    pixels_len: usize,
    width: u32,
    height: u32,
    locked: bool,
    src_rect: RECT,
    dst_rect: RECT,
    clip_rects: Vec<RECT>,
}

struct WinWatchRecord {
    hwnd: usize,
    last_rect: RECT,
    changed: bool,
    notify_cb: usize,
    notify_param: LPARAM,
}

struct DciState {
    providers: HashSet<usize>,
    surfaces: HashMap<usize, SurfaceRecord>,
    watches: HashMap<usize, WinWatchRecord>,
}

static NEXT_WATCH: AtomicUsize = AtomicUsize::new(0x0DC1_0004);

fn state() -> &'static Mutex<DciState> {
    static STATE: OnceLock<Mutex<DciState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DciState {
            providers: HashSet::new(),
            surfaces: HashMap::new(),
            watches: HashMap::new(),
        })
    })
}

// Guest-callable callback thunks embedded inside DCISURFACEINFO / DCIOFFSCREEN.
unsafe extern "win64" fn surface_cb_begin_access(pdci: *mut DCISURFACEINFO, prc: *const RECT) -> i32 {
    if pdci.is_null() {
        return DCI_FAIL_INVALIDSURFACE;
    }
    let (x, y, dx, dy) = if prc.is_null() {
        (0, 0, 0, 0)
    } else {
        let r = prc.read_unaligned();
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    };
    DCIBeginAccess(pdci, x, y, dx, dy)
}

unsafe extern "win64" fn surface_cb_end_access(pdci: *mut DCISURFACEINFO) {
    DCIEndAccess(pdci);
}

unsafe extern "win64" fn surface_cb_destroy(pdci: *mut DCISURFACEINFO) {
    DCIDestroy(pdci);
}

unsafe extern "win64" fn surface_cb_draw(pdci: *mut DCISURFACEINFO) -> i32 {
    DCIDraw(pdci)
}

unsafe extern "win64" fn surface_cb_set_clip_list(pdci: *mut DCISURFACEINFO, prd: *const u8) -> i32 {
    DCISetClipList(pdci, prd)
}

unsafe extern "win64" fn surface_cb_set_destination(
    pdci: *mut DCISURFACEINFO,
    dst: *const RECT,
    src: *const RECT,
) -> i32 {
    DCISetDestination(pdci, dst, src)
}

struct SurfaceCallbacks {
    begin_access: usize,
    end_access: usize,
    destroy_surface: usize,
    draw: usize,
    set_clip_list: usize,
    set_destination: usize,
}

fn callbacks() -> &'static SurfaceCallbacks {
    static CBS: OnceLock<SurfaceCallbacks> = OnceLock::new();
    CBS.get_or_init(|| {
        let reg = |f: *const ()| {
            let p = f as usize;
            crate::register_native_va(p as u64, p);
            p
        };
        SurfaceCallbacks {
            begin_access: reg(surface_cb_begin_access as *const ()),
            end_access: reg(surface_cb_end_access as *const ()),
            destroy_surface: reg(surface_cb_destroy as *const ()),
            draw: reg(surface_cb_draw as *const ()),
            set_clip_list: reg(surface_cb_set_clip_list as *const ()),
            set_destination: reg(surface_cb_set_destination as *const ()),
        }
    })
}

fn write_single_rect_rgndata(rc: RECT, size: u32, prd: *mut u8) -> u32 {
    const TOTAL: u32 = 48; // 32-byte RGNDATAHEADER + 16-byte RECT
    if prd.is_null() || size == 0 {
        return TOTAL;
    }
    if size < TOTAL {
        return 0;
    }
    let mut buf = [0u8; 48];
    buf[0..4].copy_from_slice(&32u32.to_le_bytes()); // dwSize
    buf[4..8].copy_from_slice(&RDH_RECTANGLES.to_le_bytes()); // iType
    buf[8..12].copy_from_slice(&1u32.to_le_bytes()); // nCount
    buf[12..16].copy_from_slice(&16u32.to_le_bytes()); // nRgnSize
    buf[16..20].copy_from_slice(&rc.left.to_le_bytes());
    buf[20..24].copy_from_slice(&rc.top.to_le_bytes());
    buf[24..28].copy_from_slice(&rc.right.to_le_bytes());
    buf[28..32].copy_from_slice(&rc.bottom.to_le_bytes());
    buf[32..36].copy_from_slice(&rc.left.to_le_bytes());
    buf[36..40].copy_from_slice(&rc.top.to_le_bytes());
    buf[40..44].copy_from_slice(&rc.right.to_le_bytes());
    buf[44..48].copy_from_slice(&rc.bottom.to_le_bytes());
    unsafe {
        std::ptr::copy_nonoverlapping(buf.as_ptr(), prd, buf.len());
    }
    TOTAL
}

fn parse_rgndata_rects(prd: *const u8) -> Option<Vec<RECT>> {
    if prd.is_null() {
        return None;
    }
    unsafe {
        let dw_size = (prd as *const u32).read_unaligned();
        let i_type = (prd.add(4) as *const u32).read_unaligned();
        let n_count = (prd.add(8) as *const u32).read_unaligned() as usize;
        if dw_size < 32 || i_type != RDH_RECTANGLES || n_count > 65536 {
            return None;
        }
        let mut rects = Vec::with_capacity(n_count);
        for i in 0..n_count {
            let base = prd.add(dw_size as usize + i * 16);
            rects.push(RECT {
                left: (base as *const i32).read_unaligned(),
                top: (base.add(4) as *const i32).read_unaligned(),
                right: (base.add(8) as *const i32).read_unaligned(),
                bottom: (base.add(12) as *const i32).read_unaligned(),
            });
        }
        Some(rects)
    }
}

fn alloc_surface_common(
    struct_bytes: usize,
    caps: u32,
    compression: u32,
    masks: [u32; 3],
    width: u32,
    height: u32,
    bpp: u32,
) -> Option<(usize, SurfaceRecord)> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return None;
    }
    let effective_bpp = match bpp {
        8 | 16 | 24 | 32 => bpp,
        0 => 32,
        _ => return None,
    };
    let stride = ((width as usize) * (effective_bpp as usize / 8) + 3) & !3;
    let total = stride.checked_mul(height as usize)?;
    if total > 256 * 1024 * 1024 {
        return None;
    }
    let pixels_ptr = unsafe { crate::heap::alloc(total.max(4), true) } as usize;
    if pixels_ptr == 0 {
        return None;
    }
    let info_ptr = unsafe { crate::heap::alloc(struct_bytes, true) } as usize;
    if info_ptr == 0 {
        unsafe { crate::heap::free(pixels_ptr as *mut c_void) };
        return None;
    }
    let cbs = callbacks();
    let info = DCISURFACEINFO {
        dwSize: struct_bytes as u32,
        dwDCICaps: caps,
        dwCompression: compression,
        dwMask: masks,
        dwWidth: width,
        dwHeight: height,
        lStride: stride as i32,
        dwBitCount: effective_bpp,
        dwOffSurface: pixels_ptr,
        wSelSurface: 0,
        wReserved: 0,
        dwReserved1: 0,
        dwReserved2: 0,
        dwReserved3: 0,
        BeginAccess: cbs.begin_access,
        EndAccess: cbs.end_access,
        DestroySurface: cbs.destroy_surface,
    };
    unsafe {
        (info_ptr as *mut DCISURFACEINFO).write_unaligned(info);
    }
    let full = RECT {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    let rec = SurfaceRecord {
        info_ptr,
        pixels_ptr,
        pixels_len: total,
        width,
        height,
        locked: false,
        src_rect: full,
        dst_rect: full,
        clip_rects: vec![full],
    };
    Some((info_ptr, rec))
}

pub unsafe extern "win64" fn DCIOpenProvider() -> usize {
    let hdc = gdi32::CreateCompatibleDC(0);
    if hdc != 0 {
        state().lock().unwrap().providers.insert(hdc);
    }
    hdc
}

pub unsafe extern "win64" fn DCICloseProvider(hdc: usize) {
    if hdc == 0 {
        return;
    }
    let owned = state().lock().unwrap().providers.remove(&hdc);
    if owned {
        gdi32::DeleteDC(hdc);
    }
}

pub unsafe extern "win64" fn DCICreatePrimary(
    hdc: usize,
    pp_surface: *mut *mut DCISURFACEINFO,
) -> i32 {
    if pp_surface.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return DCI_FAIL_GENERIC;
    }
    pp_surface.write_unaligned(std::ptr::null_mut());
    if hdc == 0 || gdi32::GetObjectType(hdc) == 0 {
        set_last_error(ERROR_INVALID_HANDLE);
        return DCI_FAIL_GENERIC;
    }
    let w = gdi32::GetDeviceCaps(hdc, HORZRES);
    let h = gdi32::GetDeviceCaps(hdc, VERTRES);
    let width = if w > 0 { w as u32 } else { 1024 };
    let height = if h > 0 { h as u32 } else { 768 };

    let Some((info_ptr, rec)) = alloc_surface_common(
        std::mem::size_of::<DCISURFACEINFO>(),
        DCI_PRIMARY | DCI_VISIBLE | DCI_1632_ACCESS,
        BI_RGB,
        [0x00FF_0000, 0x0000_FF00, 0x0000_00FF],
        width,
        height,
        32,
    ) else {
        return DCI_FAIL_GENERIC;
    };

    state().lock().unwrap().surfaces.insert(info_ptr, rec);
    pp_surface.write_unaligned(info_ptr as *mut DCISURFACEINFO);
    DCI_OK
}

pub unsafe extern "win64" fn DCICreateOffscreen(
    hdc: usize,
    dw_compression: DWORD,
    dw_red_mask: DWORD,
    dw_green_mask: DWORD,
    dw_blue_mask: DWORD,
    dw_width: DWORD,
    dw_height: DWORD,
    dw_dci_caps: DWORD,
    dw_bit_count: DWORD,
    pp_surface: *mut *mut DCIOFFSCREEN,
) -> i32 {
    if pp_surface.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return DCI_FAIL_GENERIC;
    }
    pp_surface.write_unaligned(std::ptr::null_mut());
    if hdc == 0 || gdi32::GetObjectType(hdc) == 0 {
        set_last_error(ERROR_INVALID_HANDLE);
        return DCI_FAIL_GENERIC;
    }
    if dw_compression != BI_RGB && dw_compression != BI_BITFIELDS {
        return DCI_FAIL_UNSUPPORTED;
    }
    let Some((info_ptr, rec)) = alloc_surface_common(
        std::mem::size_of::<DCIOFFSCREEN>(),
        (dw_dci_caps & !DCI_SURFACE_TYPE) | DCI_OFFSCREEN,
        dw_compression,
        [dw_red_mask, dw_green_mask, dw_blue_mask],
        dw_width,
        dw_height,
        dw_bit_count,
    ) else {
        return DCI_FAIL_GENERIC;
    };
    let cbs = callbacks();
    let off = info_ptr as *mut DCIOFFSCREEN;
    let mut s = off.read_unaligned();
    s.Draw = cbs.draw;
    s.SetClipList = cbs.set_clip_list;
    s.SetDestination = cbs.set_destination;
    off.write_unaligned(s);

    state().lock().unwrap().surfaces.insert(info_ptr, rec);
    pp_surface.write_unaligned(off);
    DCI_OK
}

pub unsafe extern "win64" fn DCICreateOverlay(
    hdc: usize,
    lp_offscreen_surf: *mut DCISURFACEINFO,
    pp_surface: *mut *mut DCIOVERLAY,
) -> i32 {
    if pp_surface.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return DCI_FAIL_GENERIC;
    }
    pp_surface.write_unaligned(std::ptr::null_mut());
    if hdc == 0 || gdi32::GetObjectType(hdc) == 0 {
        set_last_error(ERROR_INVALID_HANDLE);
        return DCI_FAIL_GENERIC;
    }
    let (w, h, bpp, comp, masks) = if !lp_offscreen_surf.is_null() {
        let src = lp_offscreen_surf.read_unaligned();
        (
            src.dwWidth.max(1),
            src.dwHeight.max(1),
            if src.dwBitCount == 0 { 32 } else { src.dwBitCount },
            src.dwCompression,
            src.dwMask,
        )
    } else {
        (640, 480, 32, BI_RGB, [0x00FF_0000, 0x0000_FF00, 0x0000_00FF])
    };
    let Some((info_ptr, rec)) = alloc_surface_common(
        std::mem::size_of::<DCIOVERLAY>(),
        DCI_OVERLAY | DCI_VISIBLE,
        comp,
        masks,
        w,
        h,
        bpp,
    ) else {
        return DCI_FAIL_UNSUPPORTED;
    };
    state().lock().unwrap().surfaces.insert(info_ptr, rec);
    pp_surface.write_unaligned(info_ptr as *mut DCIOVERLAY);
    DCI_OK
}

pub unsafe extern "win64" fn DCIBeginAccess(
    pdci: *mut DCISURFACEINFO,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
) -> i32 {
    if pdci.is_null() {
        return DCI_FAIL_INVALIDSURFACE;
    }
    if x < 0 || y < 0 || dx < 0 || dy < 0 {
        return DCI_FAIL_GENERIC;
    }
    let key = pdci as usize;
    let mut st = state().lock().unwrap();
    let Some(rec) = st.surfaces.get_mut(&key) else {
        return DCI_FAIL_INVALIDSURFACE;
    };
    if (x as u32) > rec.width || (y as u32) > rec.height {
        return DCI_FAIL_GENERIC;
    }
    rec.locked = true;
    DCI_OK
}

pub unsafe extern "win64" fn DCIEndAccess(pdci: *mut DCISURFACEINFO) {
    if pdci.is_null() {
        return;
    }
    let key = pdci as usize;
    if let Some(rec) = state().lock().unwrap().surfaces.get_mut(&key) {
        rec.locked = false;
    }
}

pub unsafe extern "win64" fn DCIDestroy(pdci: *mut DCISURFACEINFO) {
    if pdci.is_null() {
        return;
    }
    let key = pdci as usize;
    let removed = state().lock().unwrap().surfaces.remove(&key);
    if let Some(rec) = removed {
        let _ = rec.pixels_len;
        crate::heap::free(rec.pixels_ptr as *mut c_void);
        crate::heap::free(rec.info_ptr as *mut c_void);
    }
}

pub unsafe extern "win64" fn DCIDraw(pdci: *mut DCISURFACEINFO) -> i32 {
    if pdci.is_null() {
        return DCI_FAIL_INVALIDSURFACE;
    }
    let key = pdci as usize;
    if !state().lock().unwrap().surfaces.contains_key(&key) {
        return DCI_FAIL_INVALIDSURFACE;
    }
    DCI_OK
}

pub unsafe extern "win64" fn DCIEnum(
    hdc: usize,
    _lprc_dst: *const RECT,
    _lprc_src: *const RECT,
    lpfn_callback: LPVOID,
    _lp_context: LPVOID,
) -> i32 {
    if hdc == 0 || gdi32::GetObjectType(hdc) == 0 || lpfn_callback.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return DCI_FAIL_GENERIC;
    }
    // No hardware-specific overlay modes to enumerate beyond standard primary surface.
    DCI_OK
}

pub unsafe extern "win64" fn DCISetClipList(pdci: *mut DCISURFACEINFO, prd: *const u8) -> i32 {
    if pdci.is_null() {
        return DCI_FAIL_INVALIDSURFACE;
    }
    let key = pdci as usize;
    let rects = if prd.is_null() {
        Vec::new()
    } else {
        let Some(parsed) = parse_rgndata_rects(prd) else {
            return DCI_FAIL_GENERIC;
        };
        parsed
    };
    let mut st = state().lock().unwrap();
    let Some(rec) = st.surfaces.get_mut(&key) else {
        return DCI_FAIL_INVALIDSURFACE;
    };
    rec.clip_rects = rects;
    DCI_OK
}

pub unsafe extern "win64" fn DCISetDestination(
    pdci: *mut DCISURFACEINFO,
    dst: *const RECT,
    src: *const RECT,
) -> i32 {
    if pdci.is_null() || dst.is_null() || src.is_null() {
        return DCI_FAIL_GENERIC;
    }
    let key = pdci as usize;
    let d = dst.read_unaligned();
    let s = src.read_unaligned();
    let mut st = state().lock().unwrap();
    let Some(rec) = st.surfaces.get_mut(&key) else {
        return DCI_FAIL_INVALIDSURFACE;
    };
    rec.dst_rect = d;
    rec.src_rect = s;
    DCI_OK
}

pub unsafe extern "win64" fn DCISetSrcDestClip(
    pdci: *mut DCISURFACEINFO,
    srcrc: *const RECT,
    destrc: *const RECT,
    prd: *const u8,
) -> i32 {
    let r1 = DCISetDestination(pdci, destrc, srcrc);
    if r1 != DCI_OK {
        return r1;
    }
    DCISetClipList(pdci, prd)
}

pub unsafe extern "win64" fn GetDCRegionData(hdc: usize, size: DWORD, prd: *mut u8) -> DWORD {
    if hdc == 0 || gdi32::GetObjectType(hdc) == 0 {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let hrgn = gdi32::CreateRectRgn(0, 0, 0, 0);
    if hrgn != 0 {
        let has_clip = gdi32::GetClipRgn(hdc, hrgn);
        if has_clip == 1 {
            let ret = if prd.is_null() || size == 0 {
                gdi32::GetRegionData(hrgn, 0, std::ptr::null_mut())
            } else {
                gdi32::GetRegionData(hrgn, size, prd)
            };
            gdi32::DeleteObject(hrgn);
            return ret;
        }
        gdi32::DeleteObject(hrgn);
    }
    let mut box_rc = GdiRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let rc = if gdi32::GetClipBox(hdc, &mut box_rc) > 0 && box_rc.right > box_rc.left && box_rc.bottom > box_rc.top {
        RECT {
            left: box_rc.left,
            top: box_rc.top,
            right: box_rc.right,
            bottom: box_rc.bottom,
        }
    } else {
        let w = gdi32::GetDeviceCaps(hdc, HORZRES);
        let h = gdi32::GetDeviceCaps(hdc, VERTRES);
        RECT {
            left: 0,
            top: 0,
            right: if w > 0 { w } else { 1024 },
            bottom: if h > 0 { h } else { 768 },
        }
    };
    write_single_rect_rgndata(rc, size, prd)
}

pub unsafe extern "win64" fn GetWindowRegionData(hwnd: HWND, size: DWORD, prd: *mut u8) -> DWORD {
    if hwnd.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let mut rc = RECT::default();
    if window::GetWindowRect(hwnd, &mut rc) == FALSE {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    write_single_rect_rgndata(rc, size, prd)
}

pub unsafe extern "win64" fn WinWatchOpen(hwnd: HWND) -> usize {
    if hwnd.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let mut rc = RECT::default();
    let _ = window::GetWindowRect(hwnd, &mut rc);
    let h = NEXT_WATCH.fetch_add(4, Ordering::Relaxed);
    state().lock().unwrap().watches.insert(
        h,
        WinWatchRecord {
            hwnd: hwnd as usize,
            last_rect: rc,
            changed: true,
            notify_cb: 0,
            notify_param: 0,
        },
    );
    h
}

pub unsafe extern "win64" fn WinWatchClose(hww: usize) {
    if hww != 0 {
        state().lock().unwrap().watches.remove(&hww);
    }
}

pub unsafe extern "win64" fn WinWatchGetClipList(
    hww: usize,
    prc: *const RECT,
    size: DWORD,
    prd: *mut u8,
) -> DWORD {
    let hwnd = {
        let mut st = state().lock().unwrap();
        let Some(w) = st.watches.get_mut(&hww) else {
            return 0;
        };
        w.changed = false;
        w.hwnd as HWND
    };
    let mut win_rc = RECT::default();
    let have_win_rect = window::GetWindowRect(hwnd, &mut win_rc) != FALSE;
    let mut rc = if have_win_rect {
        win_rc
    } else if !prc.is_null() {
        prc.read_unaligned()
    } else {
        return 0;
    };
    if have_win_rect && !prc.is_null() {
        let clip = prc.read_unaligned();
        rc = RECT {
            left: rc.left.max(clip.left),
            top: rc.top.max(clip.top),
            right: rc.right.min(clip.right),
            bottom: rc.bottom.min(clip.bottom),
        };
        if rc.right < rc.left {
            rc.right = rc.left;
        }
        if rc.bottom < rc.top {
            rc.bottom = rc.top;
        }
    }
    if have_win_rect {
        if let Some(w) = state().lock().unwrap().watches.get_mut(&hww) {
            w.last_rect = win_rc;
        }
    }
    write_single_rect_rgndata(rc, size, prd)
}

pub unsafe extern "win64" fn WinWatchDidStatusChange(hww: usize) -> BOOL {
    let mut st = state().lock().unwrap();
    let Some(w) = st.watches.get_mut(&hww) else {
        return FALSE;
    };
    let mut cur = RECT::default();
    if window::GetWindowRect(w.hwnd as HWND, &mut cur) != FALSE && cur != w.last_rect {
        w.last_rect = cur;
        w.changed = true;
    }
    if w.changed { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn WinWatchNotify(
    hww: usize,
    notify_cb: LPVOID,
    notify_param: LPARAM,
) -> BOOL {
    let mut st = state().lock().unwrap();
    let Some(w) = st.watches.get_mut(&hww) else {
        return FALSE;
    };
    w.notify_cb = notify_cb as usize;
    w.notify_param = notify_param;
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_dciman32_table() {
        for sym in [
            "DCIBeginAccess",
            "DCICloseProvider",
            "DCICreateOffscreen",
            "DCICreateOverlay",
            "DCICreatePrimary",
            "DCIDestroy",
            "DCIDraw",
            "DCIEndAccess",
            "DCIEnum",
            "DCIOpenProvider",
            "DCISetClipList",
            "DCISetDestination",
            "DCISetSrcDestClip",
            "GetDCRegionData",
            "GetWindowRegionData",
            "WinWatchClose",
            "WinWatchDidStatusChange",
            "WinWatchGetClipList",
            "WinWatchNotify",
            "WinWatchOpen",
        ] {
            assert!(
                crate::lookup("dciman32.dll", sym).is_some(),
                "missing dciman32.dll!{sym}"
            );
        }
    }

    #[test]
    fn primary_offscreen_overlay_lifecycle_and_clip() {
        unsafe {
            let hdc = DCIOpenProvider();
            assert_ne!(hdc, 0);

            let mut primary: *mut DCISURFACEINFO = std::ptr::null_mut();
            assert_eq!(DCICreatePrimary(hdc, &mut primary), DCI_OK);
            assert!(!primary.is_null());

            let info = primary.read_unaligned();
            assert_eq!(info.dwSize as usize, std::mem::size_of::<DCISURFACEINFO>());
            assert_eq!(info.dwBitCount, 32);
            assert_ne!(info.dwOffSurface, 0);
            assert_ne!(info.BeginAccess, 0);
            assert_ne!(info.EndAccess, 0);
            assert_ne!(info.DestroySurface, 0);

            assert_eq!(DCIBeginAccess(primary, 0, 0, 16, 16), DCI_OK);
            DCIEndAccess(primary);

            let src = RECT { left: 0, top: 0, right: 64, bottom: 64 };
            let dst = RECT { left: 10, top: 20, right: 74, bottom: 84 };
            assert_eq!(DCISetDestination(primary, &dst, &src), DCI_OK);

            // Build a 1-rect RGNDATA and apply clip list
            let mut rgn = [0u8; 48];
            let sz = GetDCRegionData(hdc, 0, std::ptr::null_mut());
            assert!(sz >= 48);
            assert_eq!(GetDCRegionData(hdc, rgn.len() as u32, rgn.as_mut_ptr()), 48);
            assert_eq!(DCISetClipList(primary, rgn.as_ptr()), DCI_OK);
            assert_eq!(DCIDraw(primary), DCI_OK);

            // Offscreen & overlay surfaces
            let mut off: *mut DCIOFFSCREEN = std::ptr::null_mut();
            assert_eq!(
                DCICreateOffscreen(hdc, BI_RGB, 0, 0, 0, 32, 32, 0, 32, &mut off),
                DCI_OK
            );
            assert!(!off.is_null());
            let mut ovl: *mut DCIOVERLAY = std::ptr::null_mut();
            assert_eq!(DCICreateOverlay(hdc, off as *mut DCISURFACEINFO, &mut ovl), DCI_OK);
            assert!(!ovl.is_null());

            DCIDestroy(ovl as *mut DCISURFACEINFO);
            DCIDestroy(off as *mut DCISURFACEINFO);
            DCIDestroy(primary);
            assert_eq!(DCIBeginAccess(primary, 0, 0, 1, 1), DCI_FAIL_INVALIDSURFACE);

            DCICloseProvider(hdc);
        }
    }

    #[test]
    fn region_data_and_winwatch() {
        unsafe {
            // Invalid handles fail cleanly
            assert_eq!(GetDCRegionData(0, 0, std::ptr::null_mut()), 0);
            assert_eq!(GetWindowRegionData(std::ptr::null_mut(), 0, std::ptr::null_mut()), 0);
            assert_eq!(WinWatchOpen(std::ptr::null_mut()), 0);

            // DC with explicit clip region
            let hdc = DCIOpenProvider();
            let hrgn = gdi32::CreateRectRgn(5, 10, 55, 60);
            gdi32::SelectClipRgn(hdc, hrgn);
            let need = GetDCRegionData(hdc, 0, std::ptr::null_mut());
            assert_eq!(need, 48);
            let mut buf = [0u8; 48];
            assert_eq!(GetDCRegionData(hdc, 16, buf.as_mut_ptr()), 0); // too small
            assert_eq!(GetDCRegionData(hdc, 48, buf.as_mut_ptr()), 48);
            assert_eq!(i32::from_le_bytes(buf[32..36].try_into().unwrap()), 5);
            assert_eq!(i32::from_le_bytes(buf[36..40].try_into().unwrap()), 10);
            assert_eq!(i32::from_le_bytes(buf[40..44].try_into().unwrap()), 55);
            assert_eq!(i32::from_le_bytes(buf[44..48].try_into().unwrap()), 60);
            gdi32::DeleteObject(hrgn);
            DCICloseProvider(hdc);

            // WinWatch with desktop window handle
            let desk = window::GetDesktopWindow();
            let ww = WinWatchOpen(desk);
            assert_ne!(ww, 0);
            assert_eq!(WinWatchDidStatusChange(ww), TRUE);
            let clip = RECT { left: 0, top: 0, right: 100, bottom: 80 };
            let mut out = [0u8; 48];
            assert_eq!(WinWatchGetClipList(ww, &clip, 48, out.as_mut_ptr()), 48);
            assert_eq!(WinWatchDidStatusChange(ww), FALSE);
            assert_eq!(WinWatchNotify(ww, std::ptr::null_mut(), 42), TRUE);
            WinWatchClose(ww);
            assert_eq!(WinWatchDidStatusChange(ww), FALSE);
        }
    }
}
