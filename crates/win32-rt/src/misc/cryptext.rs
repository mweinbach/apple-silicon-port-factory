// Ported from Wine 11.23 dlls/cryptext/ (LGPL-2.1-or-later)

//! `cryptext.dll`: Windows Crypto Shell Extensions (`CryptExtOpenCER`,
//! `CryptExtOpenCERW`, `CryptExtAddPFX`, `CryptExtAddPFXW`, and certificate/CRL/
//! CTL/PKCS#7 shell handlers).

use crate::misc::{crypt32, cryptui};
use crate::types::{E_NOTIMPL, FALSE, HRESULT, HWND, LPCSTR, LPCWSTR, S_FALSE, S_OK};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const CERT_QUERY_OBJECT_FILE: u32 = 1;
const CERT_QUERY_CONTENT_FLAG_CERT: u32 = 1 << 1;
const CERT_QUERY_FORMAT_FLAG_ALL: u32 = 0x0E;

#[repr(C)]
struct CryptUiViewCertW {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    sz_title: LPCWSTR,
    p_cert_context: *const c_void,
    rgsz_purposes: *const LPCSTR,
    c_purposes: u32,
    _pad2: u32,
    p_crypt_provider_data: *mut c_void,
    fp_trusted_usage: i32,
    idx_signer: u32,
    idx_cert: u32,
    f_counter_signer: i32,
    idx_counter_signer: u32,
    c_stores: u32,
    _pad3: u32,
    rgh_stores: *mut *mut c_void,
    c_prop_sheet_pages: u32,
    _pad4: u32,
    rg_prop_sheet_pages: *mut c_void,
    n_start_page: u32,
    _pad5: u32,
}

// ============================================================================
// Exported Win64 APIs (cryptext.spec)
// ============================================================================

pub unsafe extern "win64" fn CryptExtOpenCERW(
    hwnd: HWND,
    _hinst: *mut c_void,
    filename: LPCWSTR,
    _show_cmd: u32,
) -> HRESULT {
    if filename.is_null() {
        return S_OK;
    }
    let mut ctx: *mut c_void = std::ptr::null_mut();
    let ok = crypt32::CryptQueryObject(
        CERT_QUERY_OBJECT_FILE,
        filename as *const c_void,
        CERT_QUERY_CONTENT_FLAG_CERT,
        CERT_QUERY_FORMAT_FLAG_ALL,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        &mut ctx,
    );
    if ok == FALSE || ctx.is_null() {
        return S_OK;
    }
    let mut info: CryptUiViewCertW = std::mem::zeroed();
    info.dw_size = std::mem::size_of::<CryptUiViewCertW>() as u32;
    info.hwnd_parent = hwnd;
    info.p_cert_context = ctx as *const c_void;
    cryptui::CryptUIDlgViewCertificateW(&info as *const _ as *const c_void, std::ptr::null_mut());
    crypt32::CertFreeCertificateContext(ctx);
    S_OK
}

pub unsafe extern "win64" fn CryptExtOpenCER(
    hwnd: HWND,
    hinst: *mut c_void,
    filename: LPCSTR,
    show_cmd: u32,
) -> HRESULT {
    let w = crate::strings::from_ansi_opt(filename).map(|s| crate::strings::to_wide_z(&s));
    let ptr = w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    CryptExtOpenCERW(hwnd, hinst, ptr, show_cmd)
}

pub unsafe extern "win64" fn CryptExtAddPFX(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddPFXW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCER(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCERW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCRL(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCRLW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCTL(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddCTLW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddP7R(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddP7RW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddSPC(_filename: LPCSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtAddSPCW(_filename: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCAT(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCATW(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCRL(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCRLW(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCTL(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenCTLW(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenP7R(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenP7RW(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenPKCS7(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenPKCS7W(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenSTR(_hwnd: HWND, _hinst: *mut c_void, _file: LPCSTR, _show: u32) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn CryptExtOpenSTRW(_hwnd: HWND, _hinst: *mut c_void, _file: LPCWSTR, _show: u32) -> HRESULT { E_NOTIMPL }

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT { S_FALSE }

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const c_void,
    _riid: *const c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cryptext_open_cer_and_com_entry_points() {
        unsafe {
            assert_eq!(CryptExtOpenCER(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), 0), S_OK);
            assert_eq!(CryptExtOpenCERW(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), 0), S_OK);
            assert_eq!(CryptExtAddPFX(b"test.pfx\0".as_ptr()), E_NOTIMPL);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            let mut out: *mut c_void = 1 as *mut c_void;
            assert_eq!(DllGetClassObject(std::ptr::null(), std::ptr::null(), &mut out), CLASS_E_CLASSNOTAVAILABLE);
            assert!(out.is_null());
        }
    }
}
