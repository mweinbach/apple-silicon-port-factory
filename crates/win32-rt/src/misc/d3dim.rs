// Ported from Wine 11.23 dlls/d3dim/ (LGPL-2.1-or-later)
//! `d3dim.dll`: Direct3D 1-6 Immediate Mode utility exports (`D3DMalloc`,
//! `D3DRealloc`, `D3DFree`, `Direct3DCreate`, `Direct3DCreateDevice`,
//! `Direct3DCreateTexture`, `Direct3DGetSWRastZPixFmts`, `FlushD3DDevices*`,
//! palette & flip notification hooks).

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{write_null_out, Guid};
use crate::misc::ddraw::{DDPIXELFORMAT, DDERR_INVALIDPARAMS, DD_OK};
use crate::types::{DWORD, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, LPVOID};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const DDPF_ZBUFFER: u32 = 0x0000_0400;
const DDPF_STENCILBUFFER: u32 = 0x0000_4000;

/// Standard software rasterizer Z-buffer pixel formats (16-bit Z and 24-bit Z + 8-bit Stencil).
static SW_RAST_Z_FMTS: [DDPIXELFORMAT; 2] = [
    DDPIXELFORMAT {
        size: std::mem::size_of::<DDPIXELFORMAT>() as u32,
        flags: DDPF_ZBUFFER,
        four_cc: 0,
        rgb_bit_count: 16,
        r_bit_mask: 0,
        g_bit_mask: 0x0000_FFFF,
        b_bit_mask: 0,
        rgb_alpha_bit_mask: 0,
    },
    DDPIXELFORMAT {
        size: std::mem::size_of::<DDPIXELFORMAT>() as u32,
        flags: DDPF_ZBUFFER | DDPF_STENCILBUFFER,
        four_cc: 0,
        rgb_bit_count: 32,
        r_bit_mask: 8,
        g_bit_mask: 0x00FF_FFFF,
        b_bit_mask: 0xFF00_0000,
        rgb_alpha_bit_mask: 0,
    },
];

pub unsafe extern "win64" fn D3DMalloc(p_return: *mut *mut c_void, size: usize) -> HRESULT {
    if p_return.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    p_return.write_unaligned(std::ptr::null_mut());
    if size == 0 {
        return DD_OK;
    }
    let ptr = crate::heap::alloc(size, true);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    p_return.write_unaligned(ptr);
    DD_OK
}

pub unsafe extern "win64" fn D3DRealloc(p_return: *mut *mut c_void, size: usize) -> HRESULT {
    if p_return.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    let old = p_return.read_unaligned();
    if size == 0 {
        if !old.is_null() {
            crate::heap::free(old);
            p_return.write_unaligned(std::ptr::null_mut());
        }
        return DD_OK;
    }
    let new_ptr = if old.is_null() {
        crate::heap::alloc(size, true)
    } else {
        crate::heap::realloc(old, size, true, false)
    };
    if new_ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    p_return.write_unaligned(new_ptr);
    DD_OK
}

pub unsafe extern "win64" fn D3DFree(p: *mut c_void) {
    if !p.is_null() {
        crate::heap::free(p);
    }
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

pub unsafe extern "win64" fn Direct3DCreateTexture(
    lp_d3d: LPVOID,
    lp_dds: LPVOID,
    lplp_tex: *mut *mut c_void,
    p_unk_outer: LPVOID,
) -> HRESULT {
    write_null_out(lplp_tex);
    if lp_d3d.is_null() || lp_dds.is_null() || lplp_tex.is_null() {
        return DDERR_INVALIDPARAMS;
    }
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn Direct3DGetSWRastZPixFmts(
    _lp_dd: LPVOID,
    pp_fmts: *mut *const DDPIXELFORMAT,
) -> DWORD {
    if !pp_fmts.is_null() {
        pp_fmts.write_unaligned(SW_RAST_Z_FMTS.as_ptr());
    }
    SW_RAST_Z_FMTS.len() as DWORD
}

pub unsafe extern "win64" fn Direct3D_HALCleanUp(_lp_dd: LPVOID, _pid: DWORD) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn FlushD3DDevices(_lp_dds: LPVOID) -> HRESULT {
    DD_OK
}

pub unsafe extern "win64" fn FlushD3DDevices2(_lp_dds: LPVOID) -> HRESULT {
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
    fn exports_present_in_d3dim_table() {
        for sym in [
            "D3DFree",
            "D3DMalloc",
            "D3DRealloc",
            "Direct3DCreate",
            "Direct3DCreateDevice",
            "Direct3DCreateTexture",
            "Direct3DGetSWRastZPixFmts",
            "Direct3D_HALCleanUp",
            "FlushD3DDevices",
            "FlushD3DDevices2",
            "PaletteAssociateNotify",
            "PaletteUpdateNotify",
            "SurfaceFlipNotify",
        ] {
            assert!(
                crate::lookup("d3dim.dll", sym).is_some(),
                "missing d3dim.dll!{sym}"
            );
        }
    }

    #[test]
    fn alloc_realloc_free_and_zpixfmts() {
        unsafe {
            assert_eq!(D3DMalloc(std::ptr::null_mut(), 16), DDERR_INVALIDPARAMS);
            let mut p: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DMalloc(&mut p, 32), DD_OK);
            assert!(!p.is_null());
            (p as *mut u8).write_unaligned(0xAB);

            assert_eq!(D3DRealloc(&mut p, 128), DD_OK);
            assert!(!p.is_null());
            assert_eq!((p as *const u8).read_unaligned(), 0xAB);
            D3DFree(p);

            let mut fmts: *const DDPIXELFORMAT = std::ptr::null();
            let count = Direct3DGetSWRastZPixFmts(std::ptr::null_mut(), &mut fmts);
            assert_eq!(count, 2);
            assert!(!fmts.is_null());
            assert_eq!(fmts.read_unaligned().rgb_bit_count, 16);

            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(Direct3DCreate(std::ptr::null_mut(), &mut out, std::ptr::null_mut()), DDERR_INVALIDPARAMS);
            assert_eq!(Direct3DCreate(0x1000 as LPVOID, &mut out, std::ptr::null_mut()), E_NOTIMPL);
            assert_eq!(FlushD3DDevices(std::ptr::null_mut()), DD_OK);
            assert_eq!(SurfaceFlipNotify(std::ptr::null_mut()), DD_OK);
        }
    }
}
