// Ported from Wine 11.23 dlls/mssign32/ and include/wine/mssign.h (LGPL-2.1-or-later)

//! `mssign32.dll`: Windows Authenticode Signer & PVK Private Key API.
//!
//! Exports all 29 functions from `mssign32.spec`, including real PVK binary
//! format parsing/saving (`0xB0B5F11E` header) backed by `crate::advapi32`
//! CryptoAPI contexts (`PvkPrivateKeyLoadFromMemory`, `PvkPrivateKeySaveToMemory`,
//! `PvkPrivateKeyAcquireContextFromMemory`, `PvkGetCryptProv`, `PvkFreeCryptProv`),
//! `SignerFreeSignerContext`, `SignerSign`, and `SignerSignEx`.

use crate::advapi32;
use crate::types::{err, BOOL, E_INVALIDARG, E_NOTIMPL, FALSE, HRESULT, HWND, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const PVK_MAGIC: u32 = 0xB0B5_F11E;
const PVK_NO_ENCRYPT: u32 = 0;
const PROV_RSA_FULL: u32 = 1;
const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
const PRIVATEKEYBLOB: u32 = 0x07;

/// Win64 `SIGNER_CONTEXT` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SignerContext {
    pub cb_size: u32,
    pub cb_blob: u32,
    pub pb_blob: *mut u8,
}
const _: () = assert!(std::mem::size_of::<SignerContext>() == 16);

unsafe fn set_err(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

/// Parse an unencrypted Microsoft PVK buffer (`24`-byte header + CAPI `PRIVATEKEYBLOB`).
/// Returns `(key_spec, key_blob_slice)`.
fn parse_pvk(data: &[u8]) -> Result<(u32, &[u8]), u32> {
    if data.len() < 24 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let magic = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let _reserved = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let key_spec = u32::from_le_bytes(data[8..12].try_into().unwrap());
    let enc_type = u32::from_le_bytes(data[12..16].try_into().unwrap());
    let cb_enc = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
    let cb_pvk = u32::from_le_bytes(data[20..24].try_into().unwrap()) as usize;
    if magic != PVK_MAGIC {
        return Err(err::ERROR_INVALID_DATA);
    }
    if enc_type != PVK_NO_ENCRYPT {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let blob_off = 24usize.checked_add(cb_enc).ok_or(err::ERROR_INVALID_DATA)?;
    let blob_end = blob_off.checked_add(cb_pvk).ok_or(err::ERROR_INVALID_DATA)?;
    if blob_end > data.len() || cb_pvk < 8 {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok((key_spec, &data[blob_off..blob_end]))
}

unsafe fn pvk_load_from_mem_impl(
    h_prov: usize,
    pb_data: *const u8,
    cb_data: u32,
    pdw_key_spec: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if pb_data.is_null() || cb_data == 0 {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let slice = std::slice::from_raw_parts(pb_data, cb_data as usize);
    let (key_spec, blob) = match parse_pvk(slice) {
        Ok(v) => v,
        Err(e) => return set_err(e),
    };
    let mut h_key = 0usize;
    if advapi32::CryptImportKey(h_prov, blob.as_ptr(), blob.len() as u32, 0, dw_flags, &mut h_key) == FALSE {
        return FALSE;
    }
    advapi32::CryptDestroyKey(h_key);
    if !pdw_key_spec.is_null() {
        std::ptr::write_unaligned(pdw_key_spec, key_spec);
    }
    TRUE
}

unsafe fn pvk_save_to_mem_impl(
    h_prov: usize,
    dw_key_spec: u32,
    pb_data: *mut u8,
    pcb_data: *mut u32,
) -> BOOL {
    if pcb_data.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let mut h_key = 0usize;
    if advapi32::CryptGetUserKey(h_prov, dw_key_spec, &mut h_key) == FALSE {
        return FALSE;
    }
    let mut blob_len = 0u32;
    let ok = advapi32::CryptExportKey(h_key, 0, PRIVATEKEYBLOB, 0, std::ptr::null_mut(), &mut blob_len);
    if ok == FALSE {
        advapi32::CryptDestroyKey(h_key);
        return FALSE;
    }
    let mut blob = vec![0u8; blob_len as usize];
    let ok2 = advapi32::CryptExportKey(h_key, 0, PRIVATEKEYBLOB, 0, blob.as_mut_ptr(), &mut blob_len);
    advapi32::CryptDestroyKey(h_key);
    if ok2 == FALSE {
        return FALSE;
    }
    let total = 24u32 + blob_len;
    if pb_data.is_null() {
        std::ptr::write_unaligned(pcb_data, total);
        return TRUE;
    }
    let cap = std::ptr::read_unaligned(pcb_data);
    std::ptr::write_unaligned(pcb_data, total);
    if cap < total {
        return set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let mut hdr = [0u8; 24];
    hdr[0..4].copy_from_slice(&PVK_MAGIC.to_le_bytes());
    hdr[8..12].copy_from_slice(&dw_key_spec.to_le_bytes());
    hdr[12..16].copy_from_slice(&PVK_NO_ENCRYPT.to_le_bytes());
    hdr[20..24].copy_from_slice(&blob_len.to_le_bytes());
    std::ptr::copy_nonoverlapping(hdr.as_ptr(), pb_data, 24);
    std::ptr::copy_nonoverlapping(blob.as_ptr(), pb_data.add(24), blob_len as usize);
    TRUE
}

// ============================================================================
// Exported Win64 APIs (mssign32.spec)
// ============================================================================

pub unsafe extern "win64" fn PvkPrivateKeyLoadFromMemory(
    h_prov: usize,
    pb_data: *const u8,
    cb_data: u32,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    dw_flags: u32,
    pdw_key_spec: *mut u32,
) -> BOOL {
    pvk_load_from_mem_impl(h_prov, pb_data, cb_data, pdw_key_spec, dw_flags)
}

pub unsafe extern "win64" fn PvkPrivateKeyLoadFromMemoryA(
    h_prov: usize,
    pb_data: *const u8,
    cb_data: u32,
    _hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    dw_flags: u32,
    pdw_key_spec: *mut u32,
) -> BOOL {
    pvk_load_from_mem_impl(h_prov, pb_data, cb_data, pdw_key_spec, dw_flags)
}

pub unsafe extern "win64" fn PvkPrivateKeyLoad(
    h_prov: usize,
    _h_file: *mut c_void,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    _dw_flags: u32,
    _pdw_key_spec: *mut u32,
) -> BOOL {
    let _ = h_prov;
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn PvkPrivateKeyLoadA(
    h_prov: usize,
    h_file: *mut c_void,
    hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    dw_flags: u32,
    pdw_key_spec: *mut u32,
) -> BOOL {
    PvkPrivateKeyLoad(h_prov, h_file, hwnd_owner, std::ptr::null(), dw_flags, pdw_key_spec)
}

pub unsafe extern "win64" fn PvkPrivateKeySaveToMemory(
    h_prov: usize,
    dw_key_spec: u32,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    _dw_flags: u32,
    pb_data: *mut u8,
    pcb_data: *mut u32,
) -> BOOL {
    pvk_save_to_mem_impl(h_prov, dw_key_spec, pb_data, pcb_data)
}

pub unsafe extern "win64" fn PvkPrivateKeySaveToMemoryA(
    h_prov: usize,
    dw_key_spec: u32,
    _hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    _dw_flags: u32,
    pb_data: *mut u8,
    pcb_data: *mut u32,
) -> BOOL {
    pvk_save_to_mem_impl(h_prov, dw_key_spec, pb_data, pcb_data)
}

pub unsafe extern "win64" fn PvkPrivateKeySave(
    _h_prov: usize,
    _h_file: *mut c_void,
    _dw_key_spec: u32,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    _dw_flags: u32,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn PvkPrivateKeySaveA(
    _h_prov: usize,
    _h_file: *mut c_void,
    _dw_key_spec: u32,
    _hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    _dw_flags: u32,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn PvkPrivateKeyAcquireContextFromMemory(
    pwsz_prov_name: LPCWSTR,
    dw_prov_type: u32,
    pb_data: *const u8,
    cb_data: u32,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    pdw_key_spec: *mut u32,
    ph_crypt_prov: *mut usize,
    ppwsz_tmp_container: *mut LPWSTR,
) -> BOOL {
    if ph_crypt_prov.is_null() || pb_data.is_null() || cb_data == 0 {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let pt = if dw_prov_type == 0 { PROV_RSA_FULL } else { dw_prov_type };
    let mut h_prov = 0usize;
    if advapi32::CryptAcquireContextW(
        &mut h_prov,
        std::ptr::null(),
        pwsz_prov_name,
        pt,
        CRYPT_VERIFYCONTEXT,
    ) == FALSE
    {
        return FALSE;
    }
    if pvk_load_from_mem_impl(h_prov, pb_data, cb_data, pdw_key_spec, 0) == FALSE {
        advapi32::CryptReleaseContext(h_prov, 0);
        return FALSE;
    }
    std::ptr::write_unaligned(ph_crypt_prov, h_prov);
    if !ppwsz_tmp_container.is_null() {
        std::ptr::write_unaligned(ppwsz_tmp_container, std::ptr::null_mut());
    }
    TRUE
}

pub unsafe extern "win64" fn PvkPrivateKeyAcquireContextFromMemoryA(
    psz_prov_name: LPCSTR,
    dw_prov_type: u32,
    pb_data: *const u8,
    cb_data: u32,
    _hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    pdw_key_spec: *mut u32,
    ph_crypt_prov: *mut usize,
    ppsz_tmp_container: *mut LPSTR,
) -> BOOL {
    if ph_crypt_prov.is_null() || pb_data.is_null() || cb_data == 0 {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    let pt = if dw_prov_type == 0 { PROV_RSA_FULL } else { dw_prov_type };
    let mut h_prov = 0usize;
    if advapi32::CryptAcquireContextA(
        &mut h_prov,
        std::ptr::null(),
        psz_prov_name,
        pt,
        CRYPT_VERIFYCONTEXT,
    ) == FALSE
    {
        return FALSE;
    }
    if pvk_load_from_mem_impl(h_prov, pb_data, cb_data, pdw_key_spec, 0) == FALSE {
        advapi32::CryptReleaseContext(h_prov, 0);
        return FALSE;
    }
    std::ptr::write_unaligned(ph_crypt_prov, h_prov);
    if !ppsz_tmp_container.is_null() {
        std::ptr::write_unaligned(ppsz_tmp_container, std::ptr::null_mut());
    }
    TRUE
}

pub unsafe extern "win64" fn PvkPrivateKeyAcquireContext(
    pwsz_prov_name: LPCWSTR,
    dw_prov_type: u32,
    _h_file: *mut c_void,
    _hwnd_owner: HWND,
    _pwsz_key_name: LPCWSTR,
    _pdw_key_spec: *mut u32,
    _ph_crypt_prov: *mut usize,
    _ppwsz_tmp_container: *mut LPWSTR,
) -> BOOL {
    let _ = (pwsz_prov_name, dw_prov_type);
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn PvkPrivateKeyAcquireContextA(
    _psz_prov_name: LPCSTR,
    _dw_prov_type: u32,
    _h_file: *mut c_void,
    _hwnd_owner: HWND,
    _psz_key_name: LPCSTR,
    _pdw_key_spec: *mut u32,
    _ph_crypt_prov: *mut usize,
    _ppsz_tmp_container: *mut LPSTR,
) -> BOOL {
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn PvkPrivateKeyReleaseContext(
    h_prov: usize,
    _pwsz_prov_name: LPCWSTR,
    _dw_prov_type: u32,
    pwsz_tmp_container: LPWSTR,
) -> BOOL {
    if !pwsz_tmp_container.is_null() && crate::heap::is_ours(pwsz_tmp_container as *mut c_void) {
        crate::heap::free(pwsz_tmp_container as *mut c_void);
    }
    if h_prov != 0 {
        advapi32::CryptReleaseContext(h_prov, 0)
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn PvkPrivateKeyReleaseContextA(
    h_prov: usize,
    _psz_prov_name: LPCSTR,
    _dw_prov_type: u32,
    psz_tmp_container: LPSTR,
) -> BOOL {
    if !psz_tmp_container.is_null() && crate::heap::is_ours(psz_tmp_container as *mut c_void) {
        crate::heap::free(psz_tmp_container as *mut c_void);
    }
    if h_prov != 0 {
        advapi32::CryptReleaseContext(h_prov, 0)
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn PvkGetCryptProv(
    _hwnd: HWND,
    _pwsz_caption: LPCWSTR,
    pwsz_capi_provider: LPCWSTR,
    dw_provider_type: u32,
    pwsz_pvk_file: LPCWSTR,
    pwsz_key_container_name: LPCWSTR,
    pdw_key_spec: *mut u32,
    ppwsz_tmp_container: *mut LPWSTR,
    ph_crypt_prov: *mut usize,
) -> HRESULT {
    if ph_crypt_prov.is_null() {
        return E_INVALIDARG;
    }
    let pt = if dw_provider_type == 0 { PROV_RSA_FULL } else { dw_provider_type };
    if !pwsz_pvk_file.is_null() {
        let win_path = crate::strings::from_wide(pwsz_pvk_file);
        let Some(host) = crate::path::to_host(&win_path) else {
            return 0x8007_0002u32 as HRESULT;
        };
        let Ok(bytes) = std::fs::read(&host) else {
            return 0x8007_0002u32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
        };
        if PvkPrivateKeyAcquireContextFromMemory(
            pwsz_capi_provider,
            pt,
            bytes.as_ptr(),
            bytes.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null(),
            pdw_key_spec,
            ph_crypt_prov,
            ppwsz_tmp_container,
        ) == TRUE
        {
            return S_OK;
        }
        return crate::types::E_FAIL;
    }
    let mut h_prov = 0usize;
    if advapi32::CryptAcquireContextW(
        &mut h_prov,
        pwsz_key_container_name,
        pwsz_capi_provider,
        pt,
        if pwsz_key_container_name.is_null() { CRYPT_VERIFYCONTEXT } else { 0 },
    ) == TRUE
    {
        std::ptr::write_unaligned(ph_crypt_prov, h_prov);
        if !ppwsz_tmp_container.is_null() {
            std::ptr::write_unaligned(ppwsz_tmp_container, std::ptr::null_mut());
        }
        S_OK
    } else {
        crate::types::E_FAIL
    }
}

pub unsafe extern "win64" fn PvkFreeCryptProv(
    h_prov: usize,
    pwsz_capi_provider: LPCWSTR,
    dw_provider_type: u32,
    pwsz_tmp_container: LPWSTR,
) {
    PvkPrivateKeyReleaseContext(h_prov, pwsz_capi_provider, dw_provider_type, pwsz_tmp_container);
}

pub unsafe extern "win64" fn GetCryptProvFromCert(
    _hwnd: HWND,
    p_cert: *const c_void,
    ph_crypt_prov: *mut usize,
    pdw_key_spec: *mut u32,
    pf_did_crypt_acquire: *mut BOOL,
    _ppwsz_tmp_container: *mut LPWSTR,
    _ppwsz_provider_name: *mut LPWSTR,
    _pdw_provider_type: *mut u32,
) -> BOOL {
    if p_cert.is_null() || ph_crypt_prov.is_null() {
        return set_err(err::ERROR_INVALID_PARAMETER);
    }
    if !pf_did_crypt_acquire.is_null() {
        std::ptr::write_unaligned(pf_did_crypt_acquire, FALSE);
    }
    if !pdw_key_spec.is_null() {
        std::ptr::write_unaligned(pdw_key_spec, 0);
    }
    set_err(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn FreeCryptProvFromCert(
    f_acquired: BOOL,
    h_prov: usize,
    pwsz_capi_provider: LPCWSTR,
    dw_provider_type: u32,
    pwsz_tmp_container: LPWSTR,
) {
    if f_acquired != FALSE && h_prov != 0 {
        PvkFreeCryptProv(h_prov, pwsz_capi_provider, dw_provider_type, pwsz_tmp_container);
    }
}

pub unsafe extern "win64" fn SignerFreeSignerContext(p_signer_context: *mut SignerContext) -> HRESULT {
    if !p_signer_context.is_null() && crate::heap::is_ours(p_signer_context as *mut c_void) {
        let sc = std::ptr::read_unaligned(p_signer_context);
        if !sc.pb_blob.is_null() && crate::heap::is_ours(sc.pb_blob as *mut c_void) {
            crate::heap::free(sc.pb_blob as *mut c_void);
        }
        crate::heap::free(p_signer_context as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn SignerSign(
    p_subject_info: *const c_void,
    p_signer_cert: *const c_void,
    p_signature_info: *const c_void,
    _p_provider_info: *const c_void,
    _pwsz_http_time_stamp: LPCWSTR,
    _ps_request: *const c_void,
    _p_sip_data: *mut c_void,
) -> HRESULT {
    if p_subject_info.is_null() || p_signer_cert.is_null() || p_signature_info.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerSignEx(
    _dw_flags: u32,
    p_subject_info: *const c_void,
    p_signer_cert: *const c_void,
    p_signature_info: *const c_void,
    _p_provider_info: *const c_void,
    _pwsz_http_time_stamp: LPCWSTR,
    _ps_request: *const c_void,
    _p_sip_data: *mut c_void,
    pp_signer_context: *mut *mut SignerContext,
) -> HRESULT {
    if !pp_signer_context.is_null() {
        std::ptr::write_unaligned(pp_signer_context, std::ptr::null_mut());
    }
    if p_subject_info.is_null() || p_signer_cert.is_null() || p_signature_info.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerTimeStamp(
    p_subject_info: *const c_void,
    pwsz_http_time_stamp: LPCWSTR,
    _ps_request: *const c_void,
    _p_sip_data: *mut c_void,
) -> HRESULT {
    if p_subject_info.is_null() || pwsz_http_time_stamp.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerTimeStampEx(
    _dw_flags: u32,
    p_subject_info: *const c_void,
    pwsz_http_time_stamp: LPCWSTR,
    _ps_request: *const c_void,
    _p_sip_data: *mut c_void,
    pp_signer_context: *mut *mut SignerContext,
) -> HRESULT {
    if !pp_signer_context.is_null() {
        std::ptr::write_unaligned(pp_signer_context, std::ptr::null_mut());
    }
    if p_subject_info.is_null() || pwsz_http_time_stamp.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerCreateTimeStampRequest(
    _dw_flags: u32,
    _p_subject_info: *const c_void,
    _p_sip_data: *mut c_void,
    _pb_req: *mut u8,
    _pcb_req: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerAddTimeStampResponse(
    _p_subject_info: *const c_void,
    _pb_resp: *const u8,
    _cb_resp: u32,
    _p_sip_data: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SignerAddTimeStampResponseEx(
    _dw_flags: u32,
    _p_subject_info: *const c_void,
    _pb_resp: *const u8,
    _cb_resp: u32,
    _p_sip_data: *mut c_void,
    pp_signer_context: *mut *mut SignerContext,
) -> HRESULT {
    if !pp_signer_context.is_null() {
        std::ptr::write_unaligned(pp_signer_context, std::ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn SpcGetCertFromKey(
    _dw_cert_encoding_type: u32,
    _h_store: *mut c_void,
    _h_prov: usize,
    _dw_key_spec: u32,
) -> *mut c_void {
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn SignError() -> HRESULT {
    crate::teb::last_error() as HRESULT
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT_SIGNATURE: u32 = 2;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;

    #[test]
    fn pvk_save_and_reload_roundtrip_and_signer_contracts() {
        unsafe {
            let mut h_prov = 0usize;
            assert_eq!(
                advapi32::CryptAcquireContextW(
                    &mut h_prov,
                    std::ptr::null(),
                    std::ptr::null(),
                    PROV_RSA_FULL,
                    CRYPT_VERIFYCONTEXT,
                ),
                TRUE
            );
            let mut h_key = 0usize;
            assert_eq!(
                advapi32::CryptGenKey(h_prov, AT_SIGNATURE, (1024u32 << 16) | CRYPT_EXPORTABLE, &mut h_key),
                TRUE
            );
            advapi32::CryptDestroyKey(h_key);

            // Save user signature key to PVK memory format
            let mut cb = 0u32;
            assert_eq!(
                PvkPrivateKeySaveToMemory(h_prov, AT_SIGNATURE, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut(), &mut cb),
                TRUE
            );
            assert!(cb > 24);
            let mut pvk = vec![0u8; cb as usize];
            assert_eq!(
                PvkPrivateKeySaveToMemory(h_prov, AT_SIGNATURE, std::ptr::null_mut(), std::ptr::null(), 0, pvk.as_mut_ptr(), &mut cb),
                TRUE
            );
            assert_eq!(u32::from_le_bytes(pvk[0..4].try_into().unwrap()), PVK_MAGIC);

            // Acquire a fresh context directly from the PVK memory blob
            let mut h_prov2 = 0usize;
            let mut ks = 0u32;
            assert_eq!(
                PvkPrivateKeyAcquireContextFromMemory(
                    std::ptr::null(),
                    PROV_RSA_FULL,
                    pvk.as_ptr(),
                    cb,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &mut ks,
                    &mut h_prov2,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(ks, AT_SIGNATURE);
            assert_ne!(h_prov2, 0);

            PvkFreeCryptProv(h_prov2, std::ptr::null(), PROV_RSA_FULL, std::ptr::null_mut());
            advapi32::CryptReleaseContext(h_prov, 0);

            // SignerSign validates args and returns honest E_NOTIMPL
            assert_eq!(
                SignerSign(std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(SignerFreeSignerContext(std::ptr::null_mut()), S_OK);
        }
    }
}
