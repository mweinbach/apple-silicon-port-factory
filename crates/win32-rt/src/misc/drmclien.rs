// Ported from Wine 11.23 dlls/drmclien/ (LGPL-2.1-or-later)

//! `drmclien.dll`: Windows Media DRM Client library.
//!
//! Exports all 31 entry points from `drmclien.spec`, including the C API
//! (`CanDecrypt`, `CanDecryptEx`, `Decrypt`, `Encrypt`, `Bind`, `BindEx`,
//! `RequestLicense`, `ProcessResponse`, `KeyExchange`, `GetVersion`,
//! `SetAppSec`, `SetLicenseStore`, `GetPMLicenseFileName`, `GetPMLicenseSize`,
//! `CreatePMLicense`, `GenerateNewLicense`, `InitAppCerts`, `QueryXferToPM`)
//! and the 10 MSVC-mangled `CDRMLiteCrypto` methods via `EXTRA_EXPORTS`.

use crate::strings::{from_ansi_opt, write_ansi_z};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HINSTANCE, HRESULT, LPCSTR, LPSTR,
    LPVOID, S_OK, TRUE,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "??0CDRMLiteCrypto@@QAE@XZ",
        ptr: crate::Ptr(drm_lite_crypto_ctor as *const ()),
    },
    crate::Export {
        name: "??1CDRMLiteCrypto@@QAE@XZ",
        ptr: crate::Ptr(drm_lite_crypto_dtor as *const ()),
    },
    crate::Export {
        name: "?BackupLicenses@CDRMLiteCrypto@@QAEJKPAGPAUIUnknown@@PAHPAX@Z",
        ptr: crate::Ptr(drm_lite_crypto_backup_licenses as *const ()),
    },
    crate::Export {
        name: "?EncryptFast@CDRMLiteCrypto@@QAEJPBDKPAE1@Z",
        ptr: crate::Ptr(drm_lite_crypto_encrypt_fast as *const ()),
    },
    crate::Export {
        name: "?EncryptIndirectFast@CDRMLiteCrypto@@QAEJPBDKPAE1@Z",
        ptr: crate::Ptr(drm_lite_crypto_encrypt_indirect_fast as *const ()),
    },
    crate::Export {
        name: "?GenerateNewLicenseEx@CDRMLiteCrypto@@QAEJKPAE00PAPAD10@Z",
        ptr: crate::Ptr(drm_lite_crypto_generate_new_license_ex as *const ()),
    },
    crate::Export {
        name: "?GetLicenses@CDRMLiteCrypto@@QAEJPBDPAUPMLICENSE@@PAKKPAX2PAE@Z",
        ptr: crate::Ptr(drm_lite_crypto_get_licenses as *const ()),
    },
    crate::Export {
        name: "?GetPublicKey@CDRMLiteCrypto@@QAEJPAUPKCERT@@@Z",
        ptr: crate::Ptr(drm_lite_crypto_get_public_key as *const ()),
    },
    crate::Export {
        name: "?QueryXferToPMEx@CDRMLiteCrypto@@QAEJPBDKPAKPAEK2K12@Z",
        ptr: crate::Ptr(drm_lite_crypto_query_xfer_to_pm_ex as *const ()),
    },
    crate::Export {
        name: "?RestoreLicenses@CDRMLiteCrypto@@QAEJKPAEPAGPAUIUnknown@@PAHPAX@Z",
        ptr: crate::Ptr(drm_lite_crypto_restore_licenses as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[];

/// Windows Media DRM Client version 9.0 (packed major << 16 | minor).
const DRMCLIEN_VERSION: u32 = 0x0009_0000;

static APP_SECURITY_LEVEL: AtomicU32 = AtomicU32::new(150);

fn license_store_path() -> &'static Mutex<String> {
    static STORE: OnceLock<Mutex<String>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(String::from("C:\\ProgramData\\Microsoft\\DRM\\drmstore.hds")))
}

// ============================================================================
// C exports (drmclien.spec)
// ============================================================================

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn GetVersion(pdw_version: *mut u32) -> HRESULT {
    if pdw_version.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_version, DRMCLIEN_VERSION);
    S_OK
}

pub unsafe extern "win64" fn SetAppSec(dw_app_sec: u32) -> HRESULT {
    APP_SECURITY_LEVEL.store(dw_app_sec, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn SetLicenseStore(psz_store_path: LPCSTR) -> HRESULT {
    let Some(path) = from_ansi_opt(psz_store_path) else {
        return E_INVALIDARG;
    };
    *license_store_path()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = path;
    S_OK
}

pub unsafe extern "win64" fn GetPMLicenseFileName(
    psz_file_name: LPSTR,
    pdw_len: *mut u32,
) -> HRESULT {
    const NAME: &str = "pmlicense.dat";
    if pdw_len.is_null() {
        return E_POINTER;
    }
    let needed = (NAME.len() + 1) as u32;
    let cap = std::ptr::read_unaligned(pdw_len);
    std::ptr::write_unaligned(pdw_len, needed);
    if psz_file_name.is_null() {
        return S_OK;
    }
    if cap < needed {
        return 0x8007_007Au32 as i32; // HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)
    }
    write_ansi_z(psz_file_name, cap as usize, NAME);
    S_OK
}

pub unsafe extern "win64" fn GetPMLicenseSize(
    _psz_kid: LPCSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if pdw_size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_size, 0);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CanDecrypt(
    _p_content_header: LPCSTR,
    pf_can_decrypt: *mut BOOL,
) -> HRESULT {
    if pf_can_decrypt.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_can_decrypt, FALSE);
    S_OK
}

pub unsafe extern "win64" fn CanDecryptEx(
    _p_content_header: LPCSTR,
    _dw_rights: u32,
    pf_can_decrypt: *mut BOOL,
) -> HRESULT {
    if pf_can_decrypt.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pf_can_decrypt, FALSE);
    S_OK
}

pub unsafe extern "win64" fn Decrypt(
    _p_data: *mut u8,
    _cb_data: u32,
    _p_ctx: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn Encrypt(
    _p_data: *mut u8,
    _cb_data: u32,
    _p_ctx: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn Bind(
    _p_content_header: LPCSTR,
    _dw_rights: u32,
    _pp_ctx: *mut LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn BindEx(
    _p_content_header: LPCSTR,
    _dw_rights: u32,
    _dw_flags: u32,
    _pp_ctx: *mut LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn RequestLicense(
    _p_content_header: LPCSTR,
    _pp_challenge: *mut LPSTR,
    _pcb_challenge: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn ProcessResponse(
    _pb_response: *const u8,
    _cb_response: u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn KeyExchange(
    _pb_in: *const u8,
    _cb_in: u32,
    _pb_out: *mut u8,
    _pcb_out: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreatePMLicense(
    _psz_kid: LPCSTR,
    _pb_buf: *mut u8,
    _pcb_buf: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GenerateNewLicense(
    _psz_kid: LPCSTR,
    _dw_flags: u32,
    _pp_license: *mut LPSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InitAppCerts(
    _pb_cert: *const u8,
    _cb_cert: u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn QueryXferToPM(
    _psz_kid: LPCSTR,
    pf_can_xfer: *mut BOOL,
) -> HRESULT {
    if !pf_can_xfer.is_null() {
        std::ptr::write_unaligned(pf_can_xfer, FALSE);
    }
    E_NOTIMPL
}

// ============================================================================
// C++ CDRMLiteCrypto methods (exported via EXTRA_EXPORTS)
// ============================================================================

unsafe extern "win64" fn drm_lite_crypto_ctor(this: *mut c_void) -> *mut c_void {
    this
}

unsafe extern "win64" fn drm_lite_crypto_dtor(_this: *mut c_void) {}

unsafe extern "win64" fn drm_lite_crypto_backup_licenses(
    _this: *mut c_void,
    _dw_flags: u32,
    _pwsz_path: *mut u16,
    _p_callback: *mut c_void,
    _pf_cancel: *mut BOOL,
    _pv_ctx: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_encrypt_fast(
    _this: *mut c_void,
    _psz_kid: LPCSTR,
    _cb_data: u32,
    _pb_in: *mut u8,
    _pb_out: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_encrypt_indirect_fast(
    _this: *mut c_void,
    _psz_kid: LPCSTR,
    _cb_data: u32,
    _pb_in: *mut u8,
    _pb_out: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_generate_new_license_ex(
    _this: *mut c_void,
    _dw_flags: u32,
    _pb_1: *mut u8,
    _pb_2: *mut u8,
    _pb_3: *mut u8,
    _pp_out: *mut *mut u8,
    _pb_4: *mut u8,
    _pb_5: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_get_licenses(
    _this: *mut c_void,
    _psz_kid: LPCSTR,
    _p_lic: *mut c_void,
    pc_lic: *mut u32,
    _dw_flags: u32,
    _p1: *mut c_void,
    _p2: *mut c_void,
    _p3: *mut u8,
) -> HRESULT {
    if !pc_lic.is_null() {
        std::ptr::write_unaligned(pc_lic, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_get_public_key(
    _this: *mut c_void,
    _p_cert: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_query_xfer_to_pm_ex(
    _this: *mut c_void,
    _psz_kid: LPCSTR,
    _dw_1: u32,
    _pdw_1: *mut u32,
    _pb_1: *mut u8,
    _dw_2: u32,
    _pb_2: *mut u8,
    _dw_3: u32,
    _pdw_2: *mut u32,
    _pb_3: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn drm_lite_crypto_restore_licenses(
    _this: *mut c_void,
    _dw_flags: u32,
    _pb_data: *mut u8,
    _pwsz_path: *mut u16,
    _p_callback: *mut c_void,
    _pf_cancel: *mut BOOL,
    _pv_ctx: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_ansi;

    #[test]
    fn exports_present_in_drmclien_table() {
        let required = [
            "DllMain",
            "CanDecrypt",
            "Decrypt",
            "RequestLicense",
            "ProcessResponse",
            "Bind",
            "KeyExchange",
            "GetVersion",
            "CanDecryptEx",
            "BindEx",
            "??0CDRMLiteCrypto@@QAE@XZ",
            "??1CDRMLiteCrypto@@QAE@XZ",
            "SetAppSec",
            "SetLicenseStore",
            "GetPMLicenseFileName",
            "GetPMLicenseSize",
            "CreatePMLicense",
            "GenerateNewLicense",
            "Encrypt",
            "InitAppCerts",
            "QueryXferToPM",
            "?BackupLicenses@CDRMLiteCrypto@@QAEJKPAGPAUIUnknown@@PAHPAX@Z",
            "?EncryptFast@CDRMLiteCrypto@@QAEJPBDKPAE1@Z",
            "?EncryptIndirectFast@CDRMLiteCrypto@@QAEJPBDKPAE1@Z",
            "?GenerateNewLicenseEx@CDRMLiteCrypto@@QAEJKPAE00PAPAD10@Z",
            "?GetLicenses@CDRMLiteCrypto@@QAEJPBDPAUPMLICENSE@@PAKKPAX2PAE@Z",
            "?GetPublicKey@CDRMLiteCrypto@@QAEJPAUPKCERT@@@Z",
            "?QueryXferToPMEx@CDRMLiteCrypto@@QAEJPBDKPAKPAEK2K12@Z",
            "?RestoreLicenses@CDRMLiteCrypto@@QAEJKPAEPAGPAUIUnknown@@PAHPAX@Z",
            "DllRegisterServer",
            "DllUnregisterServer",
        ];
        assert_eq!(required.len(), 31);
        for sym in required {
            assert!(
                crate::lookup("drmclien.dll", sym).is_some(),
                "missing drmclien.dll!{sym}"
            );
        }
    }

    #[test]
    fn drmclien_basic_operations() {
        unsafe {
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut ver = 0u32;
            assert_eq!(GetVersion(&mut ver), S_OK);
            assert_eq!(ver, DRMCLIEN_VERSION);
            assert_eq!(GetVersion(std::ptr::null_mut()), E_POINTER);

            assert_eq!(SetAppSec(2000), S_OK);
            assert_eq!(APP_SECURITY_LEVEL.load(Ordering::Acquire), 2000);

            assert_eq!(SetLicenseStore(b"C:\\DRM\\store.hds\0".as_ptr()), S_OK);
            assert_eq!(SetLicenseStore(std::ptr::null()), E_INVALIDARG);

            let mut len = 0u32;
            assert_eq!(GetPMLicenseFileName(std::ptr::null_mut(), &mut len), S_OK);
            let mut buf = vec![0u8; len as usize];
            assert_eq!(GetPMLicenseFileName(buf.as_mut_ptr(), &mut len), S_OK);
            assert_eq!(from_ansi(buf.as_ptr()), "pmlicense.dat");

            let mut can = TRUE;
            assert_eq!(CanDecrypt(b"<WRMHEADER/>".as_ptr(), &mut can), S_OK);
            assert_eq!(can, FALSE);
            assert_eq!(CanDecryptEx(b"<WRMHEADER/>".as_ptr(), 1, &mut can), S_OK);
            assert_eq!(can, FALSE);

            let mut obj = [0u8; 16];
            assert_eq!(
                drm_lite_crypto_ctor(obj.as_mut_ptr() as *mut c_void),
                obj.as_mut_ptr() as *mut c_void
            );
            drm_lite_crypto_dtor(obj.as_mut_ptr() as *mut c_void);
        }
    }
}
