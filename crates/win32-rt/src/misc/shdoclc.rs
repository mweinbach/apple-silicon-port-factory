// Ported from Wine 11.23 dlls/shdoclc/ (LGPL-2.1-or-later)
//! `shdoclc.dll`: Shell Document Object & Control Library localized resources.
//!
//! Resource-only DLL supplying localized IE/Shell string table entries, context menu IDs,
//! and the canonical `ERROR.HTM` error page. Exposes `DllCanUnloadNow`, `DllGetClassObject`,
//! and `DllGetVersion` for callers loading `shdoclc.dll` dynamically.

use crate::com::{write_null_out, Guid};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// Resource IDs matching Wine 11.23 dlls/shdoclc/shdoclc.h
pub const IDS_MESSAGE_BOX_TITLE: u32 = 2213;
pub const IDS_PRINT_HEADER_TEMPLATE: u32 = 8403;
pub const IDS_PRINT_FOOTER_TEMPLATE: u32 = 8404;
pub const IDR_BROWSE_CONTEXT_MENU: u32 = 24641;

pub const IDM_TRACETAGS: u32 = 6004;
pub const IDM_RESOURCEFAILURES: u32 = 6005;
pub const IDM_DUMPTRACKINGINFO: u32 = 6006;
pub const IDM_DEBUGBREAK: u32 = 6007;
pub const IDM_DEBUGVIEW: u32 = 6008;
pub const IDM_DUMPTREE: u32 = 6009;
pub const IDM_DUMPLINES: u32 = 6010;
pub const IDM_SAVEHTML: u32 = 6012;
pub const IDM_MEMORYMONITOR: u32 = 6013;
pub const IDM_PERFORMANCEMETERS: u32 = 6014;
pub const IDM_DUMPDISPLAYTREE: u32 = 6015;
pub const IDM_DUMPFORMATCACHES: u32 = 6016;
pub const IDM_DUMPLAYOUTRECTS: u32 = 6017;
pub const IDM_REFRESH: u32 = 6042;

/// Canonical `ERROR.HTM` resource payload.
pub const ERROR_HTM: &str = "<html><head><title>Navigation Canceled</title></head><body><h1>The page cannot be displayed</h1></body></html>";

/// String table resources carried by `shdoclc.dll`.
pub static STRING_TABLE: &[(u32, &str)] = &[
    (IDS_MESSAGE_BOX_TITLE, "Internet Explorer"),
    (IDS_PRINT_HEADER_TEMPLATE, "&w&bPage &p of &P"),
    (IDS_PRINT_FOOTER_TEMPLATE, "&u&b&d"),
];

/// Look up a string resource ID in `shdoclc.dll`.
pub fn load_resource_string(id: u32) -> Option<&'static str> {
    STRING_TABLE.iter().find(|&&(k, _)| k == id).map(|&(_, s)| s)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DLLVERSIONINFO {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

const _: () = assert!(std::mem::size_of::<DLLVERSIONINFO>() == 20);

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    let info = DLLVERSIONINFO {
        cb_size: cb,
        dw_major_version: 6,
        dw_minor_version: 0,
        dw_build_number: 2900,
        dw_platform_id: 2,
    };
    std::ptr::write_unaligned(pdvi as *mut DLLVERSIONINFO, info);
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    #[test]
    fn shdoclc_resources_and_dll_exports() {
        assert_eq!(load_resource_string(IDS_MESSAGE_BOX_TITLE), Some("Internet Explorer"));
        assert_eq!(load_resource_string(IDS_PRINT_HEADER_TEMPLATE), Some("&w&bPage &p of &P"));
        assert_eq!(load_resource_string(IDS_PRINT_FOOTER_TEMPLATE), Some("&u&b&d"));
        assert_eq!(load_resource_string(99999), None);
        assert!(ERROR_HTM.contains("<html>"));

        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, std::ptr::null_mut()),
                E_POINTER
            );

            let mut dvi = DLLVERSIONINFO {
                cb_size: 20,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi as *mut DLLVERSIONINFO as *mut u8), S_OK);
            assert_eq!(dvi.dw_major_version, 6);
        }
    }
}
