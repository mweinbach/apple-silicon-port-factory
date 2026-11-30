// Ported from Wine 11.23 dlls/sccbase/ (LGPL-2.1-or-later)

//! `sccbase.dll`: Infineon SICRYPT Base Smart Card Cryptographic Service Provider.
//!
//! Exports all 26 entry points from `sccbase.spec` (24 CAPI CSP SPI functions
//! including `CPAcquireContextW`, plus `DllRegisterServer` and `DllUnregisterServer`),
//! backed by `crate::misc::rsaenh` with SICRYPT provider identity parameters.

use crate::misc::rsaenh::{self, VTableProvStruc};
use crate::strings::from_wide_opt;
use crate::types::{err, BOOL, FALSE, HRESULT, LPCSTR, LPCWSTR, S_OK, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const PP_IMPTYPE: u32 = 3;
const PP_NAME: u32 = 4;
const PP_VERSION: u32 = 5;
const CRYPT_IMPL_MIXED: u32 = 3;
const SCCBASE_VERSION: u32 = 0x0000_0200;
const PROVIDER_NAME: &str = "Infineon SICRYPT Base Smart Card CSP";

/// Wide-string variant of `VTableProvStruc` passed to `CPAcquireContextW`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VTableProvStrucW {
    pub version: u32,
    pub _pad0: u32,
    pub func_verify_image: usize,
    pub func_return_hwnd: usize,
    pub dw_prov_type: u32,
    pub _pad1: u32,
    pub pb_context_info: *mut u8,
    pub cb_context_info: u32,
    pub _pad2: u32,
    pub psz_prov_name: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<VTableProvStrucW>() == 56);

// ============================================================================
// DLL registration exports
// ============================================================================

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ============================================================================
// CSP SPI exports (sccbase.spec)
// ============================================================================

pub unsafe extern "win64" fn CPAcquireContext(
    ph_prov: *mut usize,
    psz_container: LPCSTR,
    dw_flags: u32,
    p_vtable: *const VTableProvStruc,
) -> BOOL {
    rsaenh::CPAcquireContext(ph_prov, psz_container, dw_flags, p_vtable)
}

pub unsafe extern "win64" fn CPAcquireContextW(
    ph_prov: *mut usize,
    psz_container: LPCWSTR,
    dw_flags: u32,
    p_vtable: *const VTableProvStrucW,
) -> BOOL {
    let container_cstr = from_wide_opt(psz_container).map(|s| {
        let mut b = s.into_bytes();
        b.push(0);
        b
    });
    let container_ptr = container_cstr
        .as_ref()
        .map_or(std::ptr::null(), |b| b.as_ptr());

    let (vt_ansi, _prov_name_cstr) = if !p_vtable.is_null() {
        // Read `version` first and gate v1/v2/v3 fields via `addr_of!` so smaller
        // caller-allocated v1 (24-byte) or v2 (48-byte) structs are never read OOB.
        let version = std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).version));
        let (func_verify_image, func_return_hwnd) = if version >= 1 {
            (
                std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).func_verify_image)),
                std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).func_return_hwnd)),
            )
        } else {
            (0, 0)
        };
        let (dw_prov_type, pb_context_info, cb_context_info) = if version >= 2 {
            (
                std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).dw_prov_type)),
                std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).pb_context_info)),
                std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).cb_context_info)),
            )
        } else {
            (0, std::ptr::null_mut(), 0)
        };
        let pn_buf = if version >= 3 {
            let pn_w = std::ptr::read_unaligned(std::ptr::addr_of!((*p_vtable).psz_prov_name));
            if !pn_w.is_null() {
                let mut b = crate::strings::from_wide(pn_w).into_bytes();
                b.push(0);
                Some(b)
            } else {
                None
            }
        } else {
            None
        };
        let pn_ptr = pn_buf.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
        let vt = VTableProvStruc {
            version,
            _pad0: 0,
            func_verify_image,
            func_return_hwnd,
            dw_prov_type,
            _pad1: 0,
            pb_context_info,
            cb_context_info,
            _pad2: 0,
            psz_prov_name: pn_ptr,
        };
        (Some(vt), pn_buf)
    } else {
        (None, None)
    };

    let vt_ptr = vt_ansi
        .as_ref()
        .map_or(std::ptr::null(), |v| v as *const VTableProvStruc);
    rsaenh::CPAcquireContext(ph_prov, container_ptr, dw_flags, vt_ptr)
}

pub unsafe extern "win64" fn CPReleaseContext(h_prov: usize, dw_flags: u32) -> BOOL {
    rsaenh::CPReleaseContext(h_prov, dw_flags)
}

pub unsafe extern "win64" fn CPGenRandom(h_prov: usize, dw_len: u32, pb_buffer: *mut u8) -> BOOL {
    rsaenh::CPGenRandom(h_prov, dw_len, pb_buffer)
}

pub unsafe extern "win64" fn CPCreateHash(
    h_prov: usize,
    alg_id: u32,
    h_key: usize,
    dw_flags: u32,
    ph_hash: *mut usize,
) -> BOOL {
    rsaenh::CPCreateHash(h_prov, alg_id, h_key, dw_flags, ph_hash)
}

pub unsafe extern "win64" fn CPHashData(
    h_prov: usize,
    h_hash: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPHashData(h_prov, h_hash, pb_data, dw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPHashSessionKey(
    h_prov: usize,
    h_hash: usize,
    h_key: usize,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPHashSessionKey(h_prov, h_hash, h_key, dw_flags)
}

pub unsafe extern "win64" fn CPGetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPGetHashParam(h_prov, h_hash, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetHashParam(
    h_prov: usize,
    h_hash: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetHashParam(h_prov, h_hash, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPDestroyHash(h_prov: usize, h_hash: usize) -> BOOL {
    rsaenh::CPDestroyHash(h_prov, h_hash)
}

pub unsafe extern "win64" fn CPGenKey(
    h_prov: usize,
    alg_id: u32,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPGenKey(h_prov, alg_id, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPDeriveKey(
    h_prov: usize,
    alg_id: u32,
    h_base_data: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPDeriveKey(h_prov, alg_id, h_base_data, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPImportKey(
    h_prov: usize,
    pb_data: *const u8,
    dw_data_len: u32,
    h_pub_key: usize,
    dw_flags: u32,
    ph_key: *mut usize,
) -> BOOL {
    rsaenh::CPImportKey(h_prov, pb_data, dw_data_len, h_pub_key, dw_flags, ph_key)
}

pub unsafe extern "win64" fn CPExportKey(
    h_prov: usize,
    h_key: usize,
    h_pub_key: usize,
    dw_blob_type: u32,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    rsaenh::CPExportKey(h_prov, h_key, h_pub_key, dw_blob_type, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CPDestroyKey(h_prov: usize, h_key: usize) -> BOOL {
    rsaenh::CPDestroyKey(h_prov, h_key)
}

pub unsafe extern "win64" fn CPEncrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_buf_len: u32,
) -> BOOL {
    rsaenh::CPEncrypt(
        h_prov,
        h_key,
        h_hash,
        final_block,
        dw_flags,
        pb_data,
        pdw_data_len,
        dw_buf_len,
    )
}

pub unsafe extern "win64" fn CPDecrypt(
    h_prov: usize,
    h_key: usize,
    h_hash: usize,
    final_block: BOOL,
    dw_flags: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
) -> BOOL {
    rsaenh::CPDecrypt(h_prov, h_key, h_hash, final_block, dw_flags, pb_data, pdw_data_len)
}

pub unsafe extern "win64" fn CPSignHash(
    h_prov: usize,
    h_hash: usize,
    dw_key_spec: u32,
    sz_description: LPCWSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    rsaenh::CPSignHash(h_prov, h_hash, dw_key_spec, sz_description, dw_flags, pb_signature, pdw_sig_len)
}

pub unsafe extern "win64" fn CPVerifySignature(
    h_prov: usize,
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    sz_description: LPCWSTR,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPVerifySignature(
        h_prov,
        h_hash,
        pb_signature,
        dw_sig_len,
        h_pub_key,
        sz_description,
        dw_flags,
    )
}

pub unsafe extern "win64" fn CPGetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    if pdw_data_len.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match dw_param {
        PP_NAME => {
            let mut probe = 0u32;
            if rsaenh::CPGetProvParam(h_prov, PP_VERSION, std::ptr::null_mut(), &mut probe, 0) == FALSE {
                return FALSE;
            }
            let bytes = PROVIDER_NAME.as_bytes();
            let need = (bytes.len() + 1) as u32;
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, need);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, need);
            if cap < need {
                crate::teb::set_last_error(err::ERROR_MORE_DATA);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pb_data, bytes.len());
            std::ptr::write_unaligned(pb_data.add(bytes.len()), 0u8);
            TRUE
        }
        PP_IMPTYPE | PP_VERSION => {
            let mut probe = 0u32;
            if rsaenh::CPGetProvParam(h_prov, PP_VERSION, std::ptr::null_mut(), &mut probe, 0) == FALSE {
                return FALSE;
            }
            let val = if dw_param == PP_IMPTYPE { CRYPT_IMPL_MIXED } else { SCCBASE_VERSION };
            if pb_data.is_null() {
                std::ptr::write_unaligned(pdw_data_len, 4);
                return TRUE;
            }
            let cap = std::ptr::read_unaligned(pdw_data_len);
            std::ptr::write_unaligned(pdw_data_len, 4);
            if cap < 4 {
                crate::teb::set_last_error(err::ERROR_MORE_DATA);
                return FALSE;
            }
            std::ptr::write_unaligned(pb_data as *mut u32, val);
            TRUE
        }
        _ => rsaenh::CPGetProvParam(h_prov, dw_param, pb_data, pdw_data_len, dw_flags),
    }
}

pub unsafe extern "win64" fn CPSetProvParam(
    h_prov: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetProvParam(h_prov, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *mut u8,
    pdw_data_len: *mut u32,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPGetKeyParam(h_prov, h_key, dw_param, pb_data, pdw_data_len, dw_flags)
}

pub unsafe extern "win64" fn CPSetKeyParam(
    h_prov: usize,
    h_key: usize,
    dw_param: u32,
    pb_data: *const u8,
    dw_flags: u32,
) -> BOOL {
    rsaenh::CPSetKeyParam(h_prov, h_key, dw_param, pb_data, dw_flags)
}

pub unsafe extern "win64" fn CPGetUserKey(
    h_prov: usize,
    dw_key_spec: u32,
    ph_user_key: *mut usize,
) -> BOOL {
    rsaenh::CPGetUserKey(h_prov, dw_key_spec, ph_user_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, to_wide_z};

    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;

    #[test]
    fn exports_present_in_sccbase_table() {
        let required = [
            "CPAcquireContext",
            "CPAcquireContextW",
            "CPCreateHash",
            "CPDecrypt",
            "CPDeriveKey",
            "CPDestroyHash",
            "CPDestroyKey",
            "CPEncrypt",
            "CPExportKey",
            "CPGenKey",
            "CPGenRandom",
            "CPGetHashParam",
            "CPGetKeyParam",
            "CPGetProvParam",
            "CPGetUserKey",
            "CPHashData",
            "CPHashSessionKey",
            "CPImportKey",
            "CPReleaseContext",
            "CPSetHashParam",
            "CPSetKeyParam",
            "CPSetProvParam",
            "CPSignHash",
            "CPVerifySignature",
            "DllRegisterServer",
            "DllUnregisterServer",
        ];
        assert_eq!(required.len(), 26);
        for sym in required {
            assert!(
                crate::lookup("sccbase.dll", sym).is_some(),
                "missing sccbase.dll!{sym}"
            );
        }
    }

    #[test]
    fn sccbase_wide_acquire_and_provider_name() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let prov_w = to_wide_z(PROVIDER_NAME);
            let vt = VTableProvStrucW {
                version: 3,
                _pad0: 0,
                func_verify_image: 0,
                func_return_hwnd: 0,
                dw_prov_type: 1,
                _pad1: 0,
                pb_context_info: std::ptr::null_mut(),
                cb_context_info: 0,
                _pad2: 0,
                psz_prov_name: prov_w.as_ptr(),
            };
            let mut h_prov = 0usize;
            assert_eq!(
                CPAcquireContextW(&mut h_prov, std::ptr::null(), CRYPT_VERIFYCONTEXT, &vt),
                TRUE
            );

            let mut len = 0u32;
            assert_eq!(CPGetProvParam(h_prov, PP_NAME, std::ptr::null_mut(), &mut len, 0), TRUE);
            let mut buf = vec![0u8; len as usize];
            assert_eq!(CPGetProvParam(h_prov, PP_NAME, buf.as_mut_ptr(), &mut len, 0), TRUE);
            assert_eq!(from_ansi(buf.as_ptr()), PROVIDER_NAME);

            let mut ver = 0u32;
            let mut vlen = 4u32;
            assert_eq!(
                CPGetProvParam(h_prov, PP_VERSION, &mut ver as *mut u32 as *mut u8, &mut vlen, 0),
                TRUE
            );
            assert_eq!(ver, SCCBASE_VERSION);
            assert_eq!(CPReleaseContext(h_prov, 0), TRUE);

            // Tightly-sized v1 (24-byte) and v2 (48-byte) structs must not be read past bounds.
            #[repr(C)]
            struct VTableV1 {
                version: u32,
                _pad0: u32,
                func_verify_image: usize,
                func_return_hwnd: usize,
            }
            assert_eq!(std::mem::size_of::<VTableV1>(), 24);
            let vt1 = Box::new(VTableV1 {
                version: 1,
                _pad0: 0,
                func_verify_image: 0,
                func_return_hwnd: 0,
            });
            let mut h1 = 0usize;
            assert_eq!(
                CPAcquireContextW(
                    &mut h1,
                    std::ptr::null(),
                    CRYPT_VERIFYCONTEXT,
                    (&*vt1 as *const VTableV1).cast::<VTableProvStrucW>(),
                ),
                TRUE
            );
            assert_eq!(CPReleaseContext(h1, 0), TRUE);

            #[repr(C)]
            struct VTableV2 {
                version: u32,
                _pad0: u32,
                func_verify_image: usize,
                func_return_hwnd: usize,
                dw_prov_type: u32,
                _pad1: u32,
                pb_context_info: *mut u8,
                cb_context_info: u32,
                _pad2: u32,
            }
            assert_eq!(std::mem::size_of::<VTableV2>(), 48);
            let vt2 = Box::new(VTableV2 {
                version: 2,
                _pad0: 0,
                func_verify_image: 0,
                func_return_hwnd: 0,
                dw_prov_type: 1,
                _pad1: 0,
                pb_context_info: std::ptr::null_mut(),
                cb_context_info: 0,
                _pad2: 0,
            });
            let mut h2 = 0usize;
            assert_eq!(
                CPAcquireContextW(
                    &mut h2,
                    std::ptr::null(),
                    CRYPT_VERIFYCONTEXT,
                    (&*vt2 as *const VTableV2).cast::<VTableProvStrucW>(),
                ),
                TRUE
            );
            assert_eq!(CPReleaseContext(h2, 0), TRUE);
        }
    }
}
