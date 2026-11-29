//! msftedit.dll: Rich Edit 4.1 (`RICHEDIT50W`) forwarding core text services
//! and IID data exports to `riched20` plus `RichEditWndProc`, `RichListBoxWndProc`,
//! `RichComboBoxWndProc`, `SetCustomTextOutHandlerEx`, and `DllGetVersion`.
//!
//! Ported from Wine 11.23 dlls/msftedit/ (LGPL-2.1-or-later).

use crate::com::Guid;
use crate::misc::riched20;
use crate::types::*;
use crate::user32::{defproc, LPARAM, LRESULT, WPARAM};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "IID_IRichEditOle",
        ptr: crate::Ptr(&riched20::IID_IRICHEDITOLE_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_IRichEditOleCallback",
        ptr: crate::Ptr(&riched20::IID_IRICHEDITOLECALLBACK_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextServices",
        ptr: crate::Ptr(&riched20::IID_ITEXTSERVICES_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextHost",
        ptr: crate::Ptr(&riched20::IID_ITEXTHOST_DATA as *const Guid as *const ()),
    },
    crate::Export {
        name: "IID_ITextHost2",
        ptr: crate::Ptr(&riched20::IID_ITEXTHOST2_DATA as *const Guid as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (2, "IID_IRichEditOle"),
    (3, "IID_IRichEditOleCallback"),
    (4, "CreateTextServices"),
    (5, "IID_ITextServices"),
    (6, "IID_ITextHost"),
    (7, "IID_ITextHost2"),
    (8, "REExtendedRegisterClass"),
    (9, "RichEdit10ANSIWndProc"),
    (10, "RichEditANSIWndProc"),
    (11, "SetCustomTextOutHandlerEx"),
    (12, "DllGetVersion"),
    (13, "RichEditWndProc"),
    (14, "RichListBoxWndProc"),
    (15, "RichComboBoxWndProc"),
];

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

static CUSTOM_TEXTOUT_HANDLER: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn CreateTextServices(
    punk_outer: *mut c_void,
    p_itexthost: *mut c_void,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    riched20::CreateTextServices(punk_outer, p_itexthost, pp_unk)
}

pub unsafe extern "win64" fn REExtendedRegisterClass() -> LRESULT {
    riched20::REExtendedRegisterClass()
}

pub unsafe extern "win64" fn RichEdit10ANSIWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    riched20::RichEdit10ANSIWndProc(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn RichEditANSIWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    riched20::RichEditANSIWndProc(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn RichEditWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    riched20::richedit_wndproc_impl(hwnd, msg, wparam, lparam, true)
}

pub unsafe extern "win64" fn RichListBoxWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn RichComboBoxWndProc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn SetCustomTextOutHandlerEx(handler: usize, _flags: u32) -> HRESULT {
    CUSTOM_TEXTOUT_HANDLER.store(handler, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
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
        dw_major_version: 4,
        dw_minor_version: 1,
        dw_build_number: 7600,
        dw_platform_id: DLLVER_PLATFORM_NT,
    };
    if cb == std::mem::size_of::<DllVersionInfo2>() as u32 {
        let ull = (4u64 << 48) | (1u64 << 32) | (7600u64 << 16);
        let info2 = DllVersionInfo2 {
            info1,
            dw_flags: 0,
            ull_version: ull,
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
    fn msftedit_exports_version_and_unicode_wndproc() {
        unsafe {
            let mut dvi = DllVersionInfo {
                cb_size: std::mem::size_of::<DllVersionInfo>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi as *mut DllVersionInfo as *mut u8), S_OK);
            assert_eq!((dvi.dw_major_version, dvi.dw_minor_version), (4, 1));

            let fake_hwnd = 0x7710usize as HWND;
            let text = crate::strings::to_wide_z("MSFTEDIT41");
            assert_eq!(RichEditWndProc(fake_hwnd, 0x000C, 0, text.as_ptr() as isize), TRUE as LRESULT);
            let mut out = [0u16; 32];
            assert_eq!(RichEditWndProc(fake_hwnd, 0x000D, 32, out.as_mut_ptr() as isize), 10);
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "MSFTEDIT41");
            let _ = RichEditWndProc(fake_hwnd, 0x0082, 0, 0);

            assert_eq!(SetCustomTextOutHandlerEx(0x1234, 0), S_OK);
            assert_eq!(CUSTOM_TEXTOUT_HANDLER.load(Ordering::Acquire), 0x1234);
            assert_eq!(SetCustomTextOutHandlerEx(0, 0), S_OK);

            // CreateTextServices forwarding
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateTextServices(std::ptr::null_mut(), 0x2000usize as *mut c_void, &mut unk), S_OK);
            assert_eq!(crate::com::com_call_release(unk), 0);
        }
    }
}
