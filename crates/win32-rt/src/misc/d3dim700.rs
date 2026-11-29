// Ported from Wine 11.23 dlls/d3dim700/ (LGPL-2.1-or-later)
//! `d3dim700.dll`: Direct3D 7 Immediate Mode utility exports (`D3DMalloc`,
//! `D3DRealloc`, `D3DFree`, `CreateTexture`, `DestroyTexture`, `GetLOD`/`SetLOD`,
//! `GetPriority`/`SetPriority`, `D3DBreakVBLock`, `D3DTextureUpdate`,
//! `Direct3DCreate`, `Direct3DCreateDevice`, `Direct3D_HALCleanUp`,
//! `FlushD3DDevices`, palette & flip notification hooks).

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{write_null_out, Guid};
use crate::misc::d3dim;
use crate::misc::ddraw::{DDERR_INVALIDPARAMS, DD_OK};
use crate::types::{DWORD, E_NOTIMPL, HRESULT, LPVOID};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

#[derive(Clone, Copy, Default)]
struct TextureMeta {
    lod: DWORD,
    priority: DWORD,
}

fn tex_state() -> &'static Mutex<HashMap<usize, TextureMeta>> {
    static STATE: OnceLock<Mutex<HashMap<usize, TextureMeta>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn D3DMalloc(p_return: *mut *mut c_void, size: usize) -> HRESULT {
    d3dim::D3DMalloc(p_return, size)
}

pub unsafe extern "win64" fn D3DRealloc(p_return: *mut *mut c_void, size: usize) -> HRESULT {
    d3dim::D3DRealloc(p_return, size)
}

pub unsafe extern "win64" fn D3DFree(p: *mut c_void) {
    d3dim::D3DFree(p);
}

pub unsafe extern "win64" fn Direct3DCreate(
    lp_dd_unk: LPVOID,
    lplp_d3d: *mut *mut c_void,
    p_unk_outer: LPVOID,
) -> HRESULT {
    write_null_out(lplp_d3d);
    if lp_dd_unk.is_null() || lplp_d3d.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn Direct3DCreateDevice(
    rclsid: *const Guid,
    lp_d3d: LPVOID,
    lp_dds: LPVOID,
    lplp_dev: *mut *mut c_void,
    p_unk_outer: LPVOID,
) -> HRESULT {
    write_null_out(lplp_dev);
    if rclsid.is_null() || lp_d3d.is_null() || lp_dds.is_null() || lplp_dev.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateTexture(lp_dds: LPVOID, _flags: DWORD) -> HRESULT {
    if lp_dds.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    tex_state()
        .lock()
        .unwrap()
        .entry(lp_dds as usize)
        .or_default();
    DD_OK
}

pub unsafe extern "win64" fn DestroyTexture(lp_dds: LPVOID) -> HRESULT {
    if lp_dds.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    tex_state().lock().unwrap().remove(&(lp_dds as usize));
    DD_OK
}

pub unsafe extern "win64" fn D3DBreakVBLock(_lp_dd: LPVOID) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn D3DTextureUpdate(_lp_dds: LPVOID) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn Direct3D_HALCleanUp(_lp_dd: LPVOID, _pid: DWORD) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn FlushD3DDevices(_lp_dds: LPVOID) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn GetLOD(lp_dds: LPVOID, lpdw_lod: *mut DWORD) -> HRESULT {
    if lp_dds.is_null() || lpdw_lod.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let lod = tex_state()
        .lock()
        .unwrap()
        .get(&(lp_dds as usize))
        .map(|m| m.lod)
        .unwrap_or(0);
    lpdw_lod.write_unaligned(lod);
    DD_OK
}

pub unsafe extern "win64" fn SetLOD(lp_dds: LPVOID, dw_lod: DWORD) -> HRESULT {
    if lp_dds.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    tex_state()
        .lock()
        .unwrap()
        .entry(lp_dds as usize)
        .or_default()
        .lod = dw_lod;
    DD_OK
}

pub unsafe extern "win64" fn GetPriority(lp_dds: LPVOID, lpdw_priority: *mut DWORD) -> HRESULT {
    if lp_dds.is_null() || lpdw_priority.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let prio = tex_state()
        .lock()
        .unwrap()
        .get(&(lp_dds as usize))
        .map(|m| m.priority)
        .unwrap_or(0);
    lpdw_priority.write_unaligned(prio);
    DD_OK
}

pub unsafe extern "win64" fn SetPriority(lp_dds: LPVOID, dw_priority: DWORD) -> HRESULT {
    if lp_dds.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    tex_state()
        .lock()
        .unwrap()
        .entry(lp_dds as usize)
        .or_default()
        .priority = dw_priority;
    DD_OK
}

pub unsafe extern "win64" fn PaletteAssociateNotify(
    _lp_dd: LPVOID,
    _h_pal: usize,
    _flags: DWORD,
    _lp_dds: LPVOID,
) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn PaletteUpdateNotify(
    _lp_dd: LPVOID,
    _h_pal: usize,
    _start: DWORD,
    _count: DWORD,
    _lp_pe: LPVOID,
) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn SurfaceFlipNotify(_lp_dd: LPVOID) -> HRESULT {
    DD_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_18_exports_present_in_d3dim700_table() {
        for sym in [
            "CreateTexture",
            "D3DBreakVBLock",
            "D3DFree",
            "D3DMalloc",
            "D3DRealloc",
            "D3DTextureUpdate",
            "DestroyTexture",
            "Direct3DCreate",
            "Direct3DCreateDevice",
            "Direct3D_HALCleanUp",
            "FlushD3DDevices",
            "GetLOD",
            "GetPriority",
            "PaletteAssociateNotify",
            "PaletteUpdateNotify",
            "SetLOD",
            "SetPriority",
            "SurfaceFlipNotify",
        ] {
            assert!(
                crate::lookup("d3dim700.dll", sym).is_some(),
                "missing d3dim700.dll!{sym}"
            );
        }
    }

    #[test]
    fn texture_lod_priority_and_alloc_lifecycle() {
        unsafe {
            let mut p: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DMalloc(&mut p, 64), DD_OK);
            assert!(!p.is_null());
            assert_eq!(D3DRealloc(&mut p, 128), DD_OK);
            D3DFree(p);

            let fake_surf = 0xDEAD_0000usize as LPVOID;
            assert_eq!(CreateTexture(fake_surf, 0), DD_OK);
            assert_eq!(SetLOD(fake_surf, 3), DD_OK);
            assert_eq!(SetPriority(fake_surf, 77), DD_OK);

            let mut lod = 0u32;
            let mut prio = 0u32;
            assert_eq!(GetLOD(fake_surf, &mut lod), DD_OK);
            assert_eq!(GetPriority(fake_surf, &mut prio), DD_OK);
            assert_eq!(lod, 3);
            assert_eq!(prio, 77);

            assert_eq!(D3DTextureUpdate(fake_surf), DD_OK);
            assert_eq!(D3DBreakVBLock(std::ptr::null_mut()), DD_OK);
            assert_eq!(DestroyTexture(fake_surf), DD_OK);
            assert_eq!(GetLOD(fake_surf, &mut lod), DD_OK);
            assert_eq!(lod, 0);
        }
    }
}
