// Ported from Wine 11.23 dlls/icmui/ (LGPL-2.1-or-later)
//! `icmui.dll`: Microsoft Image Color Management (ICM) User Interface
//! (`SetupColorMatchingA`, `SetupColorMatchingW`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::teb::set_last_error;
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::types::{BOOL, DWORD, FALSE, HWND};
use crate::user32::LPARAM;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const COLOR_MATCH_VERSION: DWORD = 0x0200;

pub const CMS_DISABLEICM: DWORD = 0x0000_0001;
pub const CMS_ENABLEPROOFING: DWORD = 0x0000_0002;
pub const CMS_SETRENDERINTENT: DWORD = 0x0000_0004;
pub const CMS_SETPROOFINTENT: DWORD = 0x0000_0008;
pub const CMS_SETMONITORPROFILE: DWORD = 0x0000_0010;
pub const CMS_SETPRINTERPROFILE: DWORD = 0x0000_0020;
pub const CMS_SETTARGETPROFILE: DWORD = 0x0000_0040;
pub const CMS_USEHOOK: DWORD = 0x0000_0080;
pub const CMS_USEAPPLYCALLBACK: DWORD = 0x0000_0100;
pub const CMS_USEDESCRIPTION: DWORD = 0x0000_0200;
pub const CMS_DISABLEINTENT: DWORD = 0x0000_0400;
pub const CMS_DISABLERENDERINTENT: DWORD = 0x0000_0800;
pub const CMS_TARGETOVERFLOW: DWORD = 0x2000_0000;
pub const CMS_PRINTERROVERFLOW: DWORD = 0x4000_0000;
pub const CMS_MONITOROVERFLOW: DWORD = 0x8000_0000;

/// Exact x64 layout of `COLORMATCHSETUPA` / `COLORMATCHSETUPW` (`<icm.h>`): 136 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct COLORMATCHSETUPA {
    pub dwSize: DWORD,
    pub dwVersion: DWORD,
    pub dwFlags: DWORD,
    pub _pad0: DWORD,
    pub hwndOwner: HWND,
    pub pSourceName: usize,
    pub pDisplayName: usize,
    pub pPrinterName: usize,
    pub dwRenderIntent: DWORD,
    pub dwProofingIntent: DWORD,
    pub pMonitorProfile: usize,
    pub ccMonitorProfile: DWORD,
    pub _pad1: DWORD,
    pub pPrinterProfile: usize,
    pub ccPrinterProfile: DWORD,
    pub _pad2: DWORD,
    pub pTargetProfile: usize,
    pub ccTargetProfile: DWORD,
    pub _pad3: DWORD,
    pub lpfnHook: usize,
    pub lParam: LPARAM,
    pub lpfnApplyCallback: usize,
    pub lParamApplyCallback: LPARAM,
}
const _: () = assert!(std::mem::size_of::<COLORMATCHSETUPA>() == 136);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct COLORMATCHSETUPW {
    pub dwSize: DWORD,
    pub dwVersion: DWORD,
    pub dwFlags: DWORD,
    pub _pad0: DWORD,
    pub hwndOwner: HWND,
    pub pSourceName: usize,
    pub pDisplayName: usize,
    pub pPrinterName: usize,
    pub dwRenderIntent: DWORD,
    pub dwProofingIntent: DWORD,
    pub pMonitorProfile: usize,
    pub ccMonitorProfile: DWORD,
    pub _pad1: DWORD,
    pub pPrinterProfile: usize,
    pub ccPrinterProfile: DWORD,
    pub _pad2: DWORD,
    pub pTargetProfile: usize,
    pub ccTargetProfile: DWORD,
    pub _pad3: DWORD,
    pub lpfnHook: usize,
    pub lParam: LPARAM,
    pub lpfnApplyCallback: usize,
    pub lParamApplyCallback: LPARAM,
}
const _: () = assert!(std::mem::size_of::<COLORMATCHSETUPW>() == 136);

fn validate_setup(
    dw_size: DWORD,
    dw_version: DWORD,
    dw_flags: DWORD,
    p_monitor: usize,
    cc_monitor: DWORD,
    p_printer: usize,
    cc_printer: DWORD,
    p_target: usize,
    cc_target: DWORD,
    lpfn_hook: usize,
    lpfn_apply: usize,
) -> bool {
    if dw_size as usize != std::mem::size_of::<COLORMATCHSETUPW>() {
        return false;
    }
    if dw_version != COLOR_MATCH_VERSION {
        return false;
    }
    if (dw_flags & CMS_USEHOOK) != 0 && lpfn_hook == 0 {
        return false;
    }
    if (dw_flags & CMS_USEAPPLYCALLBACK) != 0 && lpfn_apply == 0 {
        return false;
    }
    if cc_monitor > 0 && p_monitor == 0 {
        return false;
    }
    if cc_printer > 0 && p_printer == 0 {
        return false;
    }
    if cc_target > 0 && p_target == 0 {
        return false;
    }
    true
}

pub unsafe extern "win64" fn SetupColorMatchingA(cms: *mut COLORMATCHSETUPA) -> BOOL {
    if cms.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = cms.read_unaligned();
    if !validate_setup(
        s.dwSize,
        s.dwVersion,
        s.dwFlags,
        s.pMonitorProfile,
        s.ccMonitorProfile,
        s.pPrinterProfile,
        s.ccPrinterProfile,
        s.pTargetProfile,
        s.ccTargetProfile,
        s.lpfnHook,
        s.lpfnApplyCallback,
    ) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Interactive color matching property sheet UI is not supported in headless/native runtime.
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SetupColorMatchingW(cms: *mut COLORMATCHSETUPW) -> BOOL {
    if cms.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = cms.read_unaligned();
    if !validate_setup(
        s.dwSize,
        s.dwVersion,
        s.dwFlags,
        s.pMonitorProfile,
        s.ccMonitorProfile,
        s.pPrinterProfile,
        s.ccPrinterProfile,
        s.pTargetProfile,
        s.ccTargetProfile,
        s.lpfnHook,
        s.lpfnApplyCallback,
    ) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn exports_present_in_icmui_table() {
        for sym in ["SetupColorMatchingA", "SetupColorMatchingW"] {
            assert!(
                crate::lookup("icmui.dll", sym).is_some(),
                "missing icmui.dll!{sym}"
            );
        }
    }

    #[test]
    fn wine_conformance_zeroed_and_valid_struct() {
        unsafe {
            // Null pointer -> ERROR_INVALID_PARAMETER
            set_last_error(0xDEAD_BEEF);
            assert_eq!(SetupColorMatchingW(std::ptr::null_mut()), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            // Wine icmui test: zeroed COLORMATCHSETUPW -> FALSE + ERROR_INVALID_PARAMETER
            let mut cms_w: COLORMATCHSETUPW = std::mem::zeroed();
            set_last_error(0xDEAD_BEEF);
            assert_eq!(SetupColorMatchingW(&mut cms_w), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            let mut cms_a: COLORMATCHSETUPA = std::mem::zeroed();
            set_last_error(0xDEAD_BEEF);
            assert_eq!(SetupColorMatchingA(&mut cms_a), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            // Valid header + CMS_USEHOOK without hook fn -> ERROR_INVALID_PARAMETER
            cms_w.dwSize = std::mem::size_of::<COLORMATCHSETUPW>() as DWORD;
            cms_w.dwVersion = COLOR_MATCH_VERSION;
            cms_w.dwFlags = CMS_USEHOOK;
            assert_eq!(SetupColorMatchingW(&mut cms_w), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            // Valid header without dialog support -> FALSE + ERROR_NOT_SUPPORTED
            cms_w.dwFlags = 0;
            assert_eq!(SetupColorMatchingW(&mut cms_w), FALSE);
            assert_eq!(get_last_error(), ERROR_NOT_SUPPORTED);

            cms_a.dwSize = std::mem::size_of::<COLORMATCHSETUPA>() as DWORD;
            cms_a.dwVersion = COLOR_MATCH_VERSION;
            assert_eq!(SetupColorMatchingA(&mut cms_a), FALSE);
            assert_eq!(get_last_error(), ERROR_NOT_SUPPORTED);
        }
    }
}
