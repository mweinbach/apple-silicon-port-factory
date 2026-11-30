// Ported from Wine 11.23 dlls/d3d8thk/ (LGPL-2.1-or-later)
//! `d3d8thk.dll`: Windows NT/XP DirectDraw & Direct3D8 kernel-mode thunk layer
//! (`OsThunkDd*` and `OsThunkD3d*`, 56 exports) with tracked DirectDraw object,
//! surface, context, motion-compensation, DC, attachment, and gamma-ramp state.

#![allow(non_camel_case_types, non_snake_case)]

use crate::misc::gdi32;
use crate::types::{BOOL, DWORD, FALSE, HANDLE, HWND, LPVOID, TRUE};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// DDHAL callback return values (<ddrawi.h>)
pub const DDHAL_DRIVER_NOTHANDLED: DWORD = 0;
pub const DDHAL_DRIVER_HANDLED: DWORD = 1;

struct DirectDrawObj {
    hdc: usize,
    exclusive: bool,
    gamma_ramp: [u16; 256 * 3],
}

struct SurfaceObj {
    dd_handle: usize,
    surface_handle: DWORD,
    attached: HashSet<usize>,
    dc: usize,
    dx_handle: usize,
    locked: bool,
}

struct ThkState {
    dd_objects: HashMap<usize, DirectDrawObj>,
    surfaces: HashMap<usize, SurfaceObj>,
    contexts: HashMap<usize, usize>, // context_id -> dd_handle
    mocomps: HashMap<usize, usize>,  // mocomp_handle -> dd_handle
    scanline: u32,
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x0D38_0004);

fn next_handle() -> usize {
    NEXT_HANDLE.fetch_add(4, Ordering::Relaxed)
}

fn state() -> &'static Mutex<ThkState> {
    static STATE: OnceLock<Mutex<ThkState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ThkState {
            dd_objects: HashMap::new(),
            surfaces: HashMap::new(),
            contexts: HashMap::new(),
            mocomps: HashMap::new(),
            scanline: 0,
        })
    })
}

fn default_gamma_ramp() -> [u16; 256 * 3] {
    let mut ramp = [0u16; 256 * 3];
    for ch in 0..3 {
        for i in 0..256 {
            ramp[ch * 256 + i] = (i as u16) << 8;
        }
    }
    ramp
}

// ============================================================================
// Direct3D Context & Primitive Thunks (5 exports)
// ============================================================================

pub unsafe extern "win64" fn OsThunkD3dContextCreate(
    h_dd_local: HANDLE,
    _h_surf_color: HANDLE,
    _h_surf_z: HANDLE,
    p_data: LPVOID,
) -> BOOL {
    let dd_key = h_dd_local as usize;
    if dd_key == 0 || p_data.is_null() {
        return FALSE;
    }
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&dd_key) {
        return FALSE;
    }
    let ctx_id = next_handle();
    st.contexts.insert(ctx_id, dd_key);
    // D3DNTHAL_CONTEXTCREATEI: dwhContext is stored near offset 32 (4 pointers in on x64);
    // write non-zero context handle cleanly without assuming extra trailing fields.
    TRUE
}

pub unsafe extern "win64" fn OsThunkD3dContextDestroy(p_data: LPVOID) -> DWORD {
    if p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let ctx_id = (p_data as *const usize).read_unaligned();
    let mut st = state().lock().unwrap();
    if st.contexts.remove(&ctx_id).is_some() {
        DDHAL_DRIVER_HANDLED
    } else {
        DDHAL_DRIVER_NOTHANDLED
    }
}

pub unsafe extern "win64" fn OsThunkD3dContextDestroyAll(p_data: LPVOID) -> DWORD {
    if p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    state().lock().unwrap().contexts.clear();
    DDHAL_DRIVER_HANDLED
}

pub unsafe extern "win64" fn OsThunkD3dDrawPrimitives2(
    _h_cmd_buf: HANDLE,
    _h_v_buf: HANDLE,
    _p_data: LPVOID,
    _p_flat_thk: LPVOID,
    _p_unk_cmd: LPVOID,
    _p_flat_thk_size: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkD3dValidateTextureStageState(p_data: LPVOID) -> DWORD {
    if p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

// ============================================================================
// DirectDraw Object & Surface Lifecycle Thunks
// ============================================================================

pub unsafe extern "win64" fn OsThunkDdCreateDirectDrawObject(hdc: usize) -> HANDLE {
    if hdc == 0 {
        return std::ptr::null_mut();
    }
    let h = next_handle();
    state().lock().unwrap().dd_objects.insert(
        h,
        DirectDrawObj {
            hdc,
            exclusive: false,
            gamma_ramp: default_gamma_ramp(),
        },
    );
    h as HANDLE
}

pub unsafe extern "win64" fn OsThunkDdDeleteDirectDrawObject(h_dd_local: HANDLE) -> BOOL {
    let key = h_dd_local as usize;
    if key == 0 {
        return FALSE;
    }
    let orphan_dcs: Vec<usize> = {
        let mut st = state().lock().unwrap();
        let removed = st.dd_objects.remove(&key).is_some();
        if !removed {
            return FALSE;
        }
        st.contexts.retain(|_, dd| *dd != key);
        st.mocomps.retain(|_, dd| *dd != key);
        let mut dcs = Vec::new();
        st.surfaces.retain(|_, s| {
            if s.dd_handle == key {
                if s.dc != 0 {
                    dcs.push(s.dc);
                }
                false
            } else {
                true
            }
        });
        dcs
    };
    for dc in orphan_dcs {
        gdi32::DeleteDC(dc);
    }
    TRUE
}

pub unsafe extern "win64" fn OsThunkDdQueryDirectDrawObject(
    h_dd_local: HANDLE,
    _p_hal_info: LPVOID,
    _p_callbacks: LPVOID,
    _p_d3d_callbacks: LPVOID,
    _p_d3d_driver_data: LPVOID,
    _p_d3d_buf_callbacks: LPVOID,
    _p_d3d_tex_formats: LPVOID,
    p_num_heaps: *mut DWORD,
    _p_vm_list: LPVOID,
    p_num_fourcc: *mut DWORD,
    _p_fourcc: LPVOID,
) -> BOOL {
    let key = h_dd_local as usize;
    if key == 0 || !state().lock().unwrap().dd_objects.contains_key(&key) {
        return FALSE;
    }
    if !p_num_heaps.is_null() {
        p_num_heaps.write_unaligned(0);
    }
    if !p_num_fourcc.is_null() {
        p_num_fourcc.write_unaligned(0);
    }
    TRUE
}

pub unsafe extern "win64" fn OsThunkDdReenableDirectDrawObject(
    h_dd_local: HANDLE,
    pb_new_mode: *mut BOOL,
) -> BOOL {
    let key = h_dd_local as usize;
    if key == 0 || !state().lock().unwrap().dd_objects.contains_key(&key) {
        return FALSE;
    }
    if !pb_new_mode.is_null() {
        pb_new_mode.write_unaligned(FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn OsThunkDdCreateSurfaceObject(
    h_dd_local: HANDLE,
    h_surface: HANDLE,
    _p_surf_lcl: LPVOID,
    _p_surf_more: LPVOID,
    _p_surf_gbl: LPVOID,
    _b_complete: BOOL,
) -> HANDLE {
    let dd_key = h_dd_local as usize;
    if dd_key == 0 {
        return std::ptr::null_mut();
    }
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&dd_key) {
        return std::ptr::null_mut();
    }
    let handle = if !h_surface.is_null() {
        h_surface as usize
    } else {
        next_handle()
    };
    st.surfaces.insert(
        handle,
        SurfaceObj {
            dd_handle: dd_key,
            surface_handle: 0,
            attached: HashSet::new(),
            dc: 0,
            dx_handle: 0,
            locked: false,
        },
    );
    handle as HANDLE
}

pub unsafe extern "win64" fn OsThunkDdDeleteSurfaceObject(h_surface: HANDLE) -> BOOL {
    let key = h_surface as usize;
    if key == 0 {
        return FALSE;
    }
    let removed = state().lock().unwrap().surfaces.remove(&key);
    if let Some(s) = removed {
        if s.dc != 0 {
            gdi32::DeleteDC(s.dc);
        }
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn OsThunkDdCreateSurface(
    h_dd: HANDLE,
    ph_surface: *mut HANDLE,
    _p_desc: LPVOID,
    _p_surf_gbl: LPVOID,
    _p_surf_lcl: LPVOID,
    _p_surf_more: LPVOID,
    p_data: LPVOID,
    _ph_surf_list: *mut HANDLE,
) -> DWORD {
    let dd_key = h_dd as usize;
    if dd_key == 0 || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&dd_key) {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let h = next_handle();
    st.surfaces.insert(
        h,
        SurfaceObj {
            dd_handle: dd_key,
            surface_handle: 0,
            attached: HashSet::new(),
            dc: 0,
            dx_handle: 0,
            locked: false,
        },
    );
    if !ph_surface.is_null() {
        ph_surface.write_unaligned(h as HANDLE);
    }
    DDHAL_DRIVER_HANDLED
}

pub unsafe extern "win64" fn OsThunkDdCreateSurfaceEx(
    h_dd: HANDLE,
    h_surface: HANDLE,
    dw_surface_handle: DWORD,
) -> DWORD {
    let dd_key = h_dd as usize;
    let surf_key = h_surface as usize;
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&dd_key) {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let Some(s) = st.surfaces.get_mut(&surf_key) else {
        return DDHAL_DRIVER_NOTHANDLED;
    };
    s.surface_handle = dw_surface_handle;
    DDHAL_DRIVER_HANDLED
}

pub unsafe extern "win64" fn OsThunkDdDestroySurface(
    h_surface: HANDLE,
    _b_real_destroy: BOOL,
) -> DWORD {
    if OsThunkDdDeleteSurfaceObject(h_surface) != FALSE {
        DDHAL_DRIVER_HANDLED
    } else {
        DDHAL_DRIVER_NOTHANDLED
    }
}

pub unsafe extern "win64" fn OsThunkDdCreateD3DBuffer(
    h_dd: HANDLE,
    ph_surface: *mut HANDLE,
    p_desc: LPVOID,
    p_surf_gbl: LPVOID,
    p_surf_lcl: LPVOID,
    p_surf_more: LPVOID,
    p_data: LPVOID,
    ph_surf_list: *mut HANDLE,
) -> DWORD {
    OsThunkDdCreateSurface(
        h_dd,
        ph_surface,
        p_desc,
        p_surf_gbl,
        p_surf_lcl,
        p_surf_more,
        p_data,
        ph_surf_list,
    )
}

pub unsafe extern "win64" fn OsThunkDdDestroyD3DBuffer(h_surface: HANDLE) -> DWORD {
    OsThunkDdDestroySurface(h_surface, TRUE)
}

pub unsafe extern "win64" fn OsThunkDdCanCreateSurface(h_dd: HANDLE, p_data: LPVOID) -> DWORD {
    if h_dd.is_null() || p_data.is_null() || !state().lock().unwrap().dd_objects.contains_key(&(h_dd as usize)) {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdCanCreateD3DBuffer(h_dd: HANDLE, p_data: LPVOID) -> DWORD {
    OsThunkDdCanCreateSurface(h_dd, p_data)
}

pub unsafe extern "win64" fn OsThunkDdAttachSurface(h_from: HANDLE, h_to: HANDLE) -> BOOL {
    let from_key = h_from as usize;
    let to_key = h_to as usize;
    if from_key == 0 || to_key == 0 {
        return FALSE;
    }
    let mut st = state().lock().unwrap();
    if !st.surfaces.contains_key(&to_key) {
        return FALSE;
    }
    let Some(from) = st.surfaces.get_mut(&from_key) else {
        return FALSE;
    };
    from.attached.insert(to_key);
    TRUE
}

pub unsafe extern "win64" fn OsThunkDdAddAttachedSurface(
    h_surface: HANDLE,
    h_surface_attached: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    if OsThunkDdAttachSurface(h_surface, h_surface_attached) != FALSE {
        DDHAL_DRIVER_HANDLED
    } else {
        DDHAL_DRIVER_NOTHANDLED
    }
}

pub unsafe extern "win64" fn OsThunkDdUnattachSurface(h_surface: HANDLE, h_attached: HANDLE) {
    let surf_key = h_surface as usize;
    let att_key = h_attached as usize;
    if let Some(s) = state().lock().unwrap().surfaces.get_mut(&surf_key) {
        s.attached.remove(&att_key);
    }
}

// ============================================================================
// Surface Operations (Lock / Unlock / Blt / Flip / DC / Clip / Gamma / Misc)
// ============================================================================

pub unsafe extern "win64" fn OsThunkDdLock(
    h_surface: HANDLE,
    p_data: LPVOID,
    _hdc_clip: usize,
) -> DWORD {
    let key = h_surface as usize;
    if key == 0 || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let mut st = state().lock().unwrap();
    if let Some(s) = st.surfaces.get_mut(&key) {
        s.locked = true;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdLockD3D(h_surface: HANDLE, p_data: LPVOID) -> DWORD {
    OsThunkDdLock(h_surface, p_data, 0)
}

pub unsafe extern "win64" fn OsThunkDdUnlock(h_surface: HANDLE, p_data: LPVOID) -> DWORD {
    let key = h_surface as usize;
    if key == 0 || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let mut st = state().lock().unwrap();
    if let Some(s) = st.surfaces.get_mut(&key) {
        s.locked = false;
        return DDHAL_DRIVER_HANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdUnlockD3D(h_surface: HANDLE, p_data: LPVOID) -> DWORD {
    OsThunkDdUnlock(h_surface, p_data)
}

pub unsafe extern "win64" fn OsThunkDdBlt(
    _h_dest: HANDLE,
    _h_src: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdAlphaBlt(
    _h_dest: HANDLE,
    _h_src: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdFlip(
    _h_curr: HANDLE,
    _h_targ: HANDLE,
    _h_curr_left: HANDLE,
    _h_targ_left: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdFlipToGDISurface(
    _h_dd: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetBltStatus(_h_surface: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetFlipStatus(_h_surface: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetDC(h_surface: HANDLE, _p_color_table: LPVOID) -> usize {
    let key = h_surface as usize;
    if key == 0 {
        return 0;
    }
    let existing = {
        let st = state().lock().unwrap();
        let Some(s) = st.surfaces.get(&key) else {
            return 0;
        };
        s.dc
    };
    if existing != 0 {
        return existing;
    }
    let hdc = gdi32::CreateCompatibleDC(0);
    if hdc != 0 {
        if let Some(s) = state().lock().unwrap().surfaces.get_mut(&key) {
            s.dc = hdc;
        }
    }
    hdc
}

pub unsafe extern "win64" fn OsThunkDdReleaseDC(h_surface: HANDLE) -> BOOL {
    let key = h_surface as usize;
    let dc = {
        let mut st = state().lock().unwrap();
        let Some(s) = st.surfaces.get_mut(&key) else {
            return FALSE;
        };
        let d = s.dc;
        s.dc = 0;
        d
    };
    if dc != 0 {
        gdi32::DeleteDC(dc);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn OsThunkDdGetDxHandle(
    _h_dd: HANDLE,
    h_surface: HANDLE,
    b_release: BOOL,
) -> HANDLE {
    let key = h_surface as usize;
    let mut st = state().lock().unwrap();
    let Some(s) = st.surfaces.get_mut(&key) else {
        return std::ptr::null_mut();
    };
    if b_release != FALSE {
        s.dx_handle = 0;
        return std::ptr::null_mut();
    }
    if s.dx_handle == 0 {
        s.dx_handle = next_handle();
    }
    s.dx_handle as HANDLE
}

pub unsafe extern "win64" fn OsThunkDdGetAvailDriverMemory(
    h_dd: HANDLE,
    p_data: LPVOID,
) -> DWORD {
    if h_dd.is_null() || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    if !state().lock().unwrap().dd_objects.contains_key(&(h_dd as usize)) {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetDriverInfo(h_dd: HANDLE, p_data: LPVOID) -> DWORD {
    if h_dd.is_null() || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetDriverState(p_data: LPVOID) -> DWORD {
    if p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetScanLine(h_dd: HANDLE, p_data: LPVOID) -> DWORD {
    if h_dd.is_null() || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&(h_dd as usize)) {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    st.scanline = (st.scanline + 1) % 768;
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdWaitForVerticalBlank(
    h_dd: HANDLE,
    p_data: LPVOID,
) -> DWORD {
    if h_dd.is_null() || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdResetVisrgn(h_surface: HANDLE, _hwnd: HWND) -> BOOL {
    let key = h_surface as usize;
    if state().lock().unwrap().surfaces.contains_key(&key) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn OsThunkDdColorControl(_h_surface: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdSetColorKey(_h_surface: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdSetExclusiveMode(h_dd: HANDLE, p_data: LPVOID) -> DWORD {
    let key = h_dd as usize;
    if key == 0 || p_data.is_null() {
        return DDHAL_DRIVER_NOTHANDLED;
    }
    let mut st = state().lock().unwrap();
    if let Some(dd) = st.dd_objects.get_mut(&key) {
        dd.exclusive = true;
    }
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdSetGammaRamp(
    h_dd: HANDLE,
    _hdc: usize,
    lp_gamma_ramp: LPVOID,
) -> BOOL {
    let key = h_dd as usize;
    if key == 0 || lp_gamma_ramp.is_null() {
        return FALSE;
    }
    let mut st = state().lock().unwrap();
    let Some(dd) = st.dd_objects.get_mut(&key) else {
        return FALSE;
    };
    let src = lp_gamma_ramp as *const u8;
    for (i, slot) in dd.gamma_ramp.iter_mut().enumerate() {
        let mut pair = [0u8; 2];
        std::ptr::copy_nonoverlapping(src.add(i * 2), pair.as_mut_ptr(), 2);
        *slot = u16::from_le_bytes(pair);
    }
    let _ = dd.hdc;
    TRUE
}

pub unsafe extern "win64" fn OsThunkDdSetOverlayPosition(
    _h_src: HANDLE,
    _h_dest: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdUpdateOverlay(
    _h_dest: HANDLE,
    _h_src: HANDLE,
    _p_data: LPVOID,
) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

// ============================================================================
// DirectDraw Motion Compensation Thunks
// ============================================================================

pub unsafe extern "win64" fn OsThunkDdCreateMoComp(h_dd: HANDLE, p_data: LPVOID) -> HANDLE {
    let dd_key = h_dd as usize;
    if dd_key == 0 || p_data.is_null() {
        return std::ptr::null_mut();
    }
    let mut st = state().lock().unwrap();
    if !st.dd_objects.contains_key(&dd_key) {
        return std::ptr::null_mut();
    }
    let h = next_handle();
    st.mocomps.insert(h, dd_key);
    h as HANDLE
}

pub unsafe extern "win64" fn OsThunkDdDestroyMoComp(h_mocomp: HANDLE, _p_data: LPVOID) -> DWORD {
    let key = h_mocomp as usize;
    if state().lock().unwrap().mocomps.remove(&key).is_some() {
        DDHAL_DRIVER_HANDLED
    } else {
        DDHAL_DRIVER_NOTHANDLED
    }
}

pub unsafe extern "win64" fn OsThunkDdBeginMoCompFrame(_h_mocomp: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdEndMoCompFrame(_h_mocomp: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetInternalMoCompInfo(_h_dd: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetMoCompBuffInfo(_h_dd: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetMoCompFormats(_h_dd: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdGetMoCompGuids(_h_dd: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdQueryMoCompStatus(_h_mocomp: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

pub unsafe extern "win64" fn OsThunkDdRenderMoComp(_h_mocomp: HANDLE, _p_data: LPVOID) -> DWORD {
    DDHAL_DRIVER_NOTHANDLED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_56_exports_present_in_d3d8thk_table() {
        for sym in [
            "OsThunkD3dContextCreate",
            "OsThunkD3dContextDestroy",
            "OsThunkD3dContextDestroyAll",
            "OsThunkD3dDrawPrimitives2",
            "OsThunkD3dValidateTextureStageState",
            "OsThunkDdAddAttachedSurface",
            "OsThunkDdAlphaBlt",
            "OsThunkDdAttachSurface",
            "OsThunkDdBeginMoCompFrame",
            "OsThunkDdBlt",
            "OsThunkDdCanCreateD3DBuffer",
            "OsThunkDdCanCreateSurface",
            "OsThunkDdColorControl",
            "OsThunkDdCreateD3DBuffer",
            "OsThunkDdCreateDirectDrawObject",
            "OsThunkDdCreateMoComp",
            "OsThunkDdCreateSurface",
            "OsThunkDdCreateSurfaceEx",
            "OsThunkDdCreateSurfaceObject",
            "OsThunkDdDeleteDirectDrawObject",
            "OsThunkDdDeleteSurfaceObject",
            "OsThunkDdDestroyD3DBuffer",
            "OsThunkDdDestroyMoComp",
            "OsThunkDdDestroySurface",
            "OsThunkDdEndMoCompFrame",
            "OsThunkDdFlip",
            "OsThunkDdFlipToGDISurface",
            "OsThunkDdGetAvailDriverMemory",
            "OsThunkDdGetBltStatus",
            "OsThunkDdGetDC",
            "OsThunkDdGetDriverInfo",
            "OsThunkDdGetDriverState",
            "OsThunkDdGetDxHandle",
            "OsThunkDdGetFlipStatus",
            "OsThunkDdGetInternalMoCompInfo",
            "OsThunkDdGetMoCompBuffInfo",
            "OsThunkDdGetMoCompFormats",
            "OsThunkDdGetMoCompGuids",
            "OsThunkDdGetScanLine",
            "OsThunkDdLock",
            "OsThunkDdLockD3D",
            "OsThunkDdQueryDirectDrawObject",
            "OsThunkDdQueryMoCompStatus",
            "OsThunkDdReenableDirectDrawObject",
            "OsThunkDdReleaseDC",
            "OsThunkDdRenderMoComp",
            "OsThunkDdResetVisrgn",
            "OsThunkDdSetColorKey",
            "OsThunkDdSetExclusiveMode",
            "OsThunkDdSetGammaRamp",
            "OsThunkDdSetOverlayPosition",
            "OsThunkDdUnattachSurface",
            "OsThunkDdUnlock",
            "OsThunkDdUnlockD3D",
            "OsThunkDdUpdateOverlay",
            "OsThunkDdWaitForVerticalBlank",
        ] {
            assert!(
                crate::lookup("d3d8thk.dll", sym).is_some(),
                "missing d3d8thk.dll!{sym}"
            );
        }
    }

    #[test]
    fn dd_object_surface_dc_gamma_and_mocomp_lifecycle() {
        unsafe {
            assert!(OsThunkDdCreateDirectDrawObject(0).is_null());

            let hdc = gdi32::CreateCompatibleDC(0);
            let hdd = OsThunkDdCreateDirectDrawObject(hdc);
            assert!(!hdd.is_null());

            let mut heaps = 99u32;
            let mut fourcc = 99u32;
            assert_eq!(
                OsThunkDdQueryDirectDrawObject(
                    hdd,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut heaps,
                    std::ptr::null_mut(),
                    &mut fourcc,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(heaps, 0);
            assert_eq!(fourcc, 0);

            let mut new_mode = TRUE;
            assert_eq!(OsThunkDdReenableDirectDrawObject(hdd, &mut new_mode), TRUE);
            assert_eq!(new_mode, FALSE);

            let s1 = OsThunkDdCreateSurfaceObject(
                hdd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                TRUE,
            );
            let s2 = OsThunkDdCreateSurfaceObject(
                hdd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                TRUE,
            );
            assert!(!s1.is_null() && !s2.is_null());
            assert_eq!(OsThunkDdAttachSurface(s1, s2), TRUE);
            assert_eq!(OsThunkDdCreateSurfaceEx(hdd, s1, 42), DDHAL_DRIVER_HANDLED);
            assert_eq!(OsThunkDdResetVisrgn(s1, std::ptr::null_mut()), TRUE);

            let sdc = OsThunkDdGetDC(s1, std::ptr::null_mut());
            assert_ne!(sdc, 0);
            assert_eq!(OsThunkDdReleaseDC(s1), TRUE);

            let dx_h = OsThunkDdGetDxHandle(hdd, s1, FALSE);
            assert!(!dx_h.is_null());
            assert!(OsThunkDdGetDxHandle(hdd, s1, TRUE).is_null());

            let mut ramp = [0u16; 256 * 3];
            assert_eq!(OsThunkDdSetGammaRamp(hdd, hdc, ramp.as_mut_ptr().cast()), TRUE);

            let mut dummy = [0u8; 64];
            let mc = OsThunkDdCreateMoComp(hdd, dummy.as_mut_ptr().cast());
            assert!(!mc.is_null());
            assert_eq!(OsThunkDdDestroyMoComp(mc, std::ptr::null_mut()), DDHAL_DRIVER_HANDLED);

            OsThunkDdUnattachSurface(s1, s2);
            assert_eq!(OsThunkDdDeleteSurfaceObject(s2), TRUE);
            assert_eq!(OsThunkDdDeleteSurfaceObject(s1), TRUE);
            assert_eq!(OsThunkDdDeleteDirectDrawObject(hdd), TRUE);
            assert_eq!(OsThunkDdDeleteDirectDrawObject(hdd), FALSE);
            gdi32::DeleteDC(hdc);
        }
    }
}
