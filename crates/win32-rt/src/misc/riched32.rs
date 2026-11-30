//! riched32.dll: Rich Edit 1.0 wrapper delegating to `riched20`.
//!
//! Ported from Wine 11.23 dlls/riched32/ (LGPL-2.1-or-later).

use crate::misc::riched20;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[(2, "DllGetVersion")];

const DLLVER_PLATFORM_NT: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct DllVersionInfo {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DllVersionInfo2 {
    info1: DllVersionInfo,
    dw_flags: u32,
    ull_version: u64,
}

/// Register the RichEdit 1.0 ANSI `"RICHEDIT"` window class backed by `riched20`.
pub(crate) unsafe fn ensure_richedit10_class() {
    let _ = riched20::register_richedit_class("RICHEDIT", false);
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    ensure_richedit10_class();
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb != std::mem::size_of::<DllVersionInfo>() as u32
        && cb != std::mem::size_of::<DllVersionInfo2>() as u32
    {
        return E_INVALIDARG;
    }
    let info1 = DllVersionInfo {
        cb_size: cb,
        dw_major_version: 5,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: DLLVER_PLATFORM_NT,
    };
    if cb == std::mem::size_of::<DllVersionInfo2>() as u32 {
        let info2 = DllVersionInfo2 {
            info1,
            dw_flags: 0,
            ull_version: 5u64 << 48,
        };
        std::ptr::write_unaligned(pdvi as *mut DllVersionInfo2, info2);
    } else {
        std::ptr::write_unaligned(pdvi as *mut DllVersionInfo, info1);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riched32_dll_get_version() {
        unsafe {
            assert_eq!(DllGetVersion(std::ptr::null_mut()), E_INVALIDARG);
            let mut dvi = DllVersionInfo {
                cb_size: std::mem::size_of::<DllVersionInfo>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi as *mut DllVersionInfo as *mut u8), S_OK);
            assert_eq!(dvi.dw_major_version, 5);
            assert_eq!(dvi.dw_platform_id, DLLVER_PLATFORM_NT);
        }
    }
}
