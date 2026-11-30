// Ported from Wine 11.23 dlls/crypt32/protectdata.c and Windows DPAPI (LGPL-2.1-or-later)
//! dpapi.dll: Windows Data Protection API (`CryptProtectData`, `CryptUnprotectData`,
//! `CryptProtectDataNoUI`, `CryptUnprotectDataNoUI`, `CryptProtectMemory`,
//! `CryptUnprotectMemory`, `CryptUpdateProtectedState`).
//!
//! Data protection reuses `crate::misc::crypt32`'s authenticated AES-256-CTR + HMAC-SHA256
//! DPAPI envelope so blobs protected through `dpapi.dll` and `crypt32.dll` interoperate
//! seamlessly. In-place memory protection uses real AES-256-CBC via CommonCrypto (available
//! identically on macOS and iOS) with distinct process/cross-process/logon keys.

use crate::misc::bcrypt::Digest;
use crate::misc::crypt32;
use crate::misc::wintrust::CryptDataBlob;
use crate::types::{err, BOOL, FALSE, LPCWSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::sync::LazyLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CRYPTPROTECT_LOCAL_MACHINE: u32 = 0x0000_0004;
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x0000_0001;

const CRYPTPROTECTMEMORY_BLOCK_SIZE: u32 = 16;
const CRYPTPROTECTMEMORY_SAME_PROCESS: u32 = 0x0000_0000;
const CRYPTPROTECTMEMORY_CROSS_PROCESS: u32 = 0x0000_0001;
const CRYPTPROTECTMEMORY_SAME_LOGON: u32 = 0x0000_0002;

extern "C" {
    fn CCCrypt(
        op: u32,
        alg: u32,
        options: u32,
        key: *const c_void,
        key_length: usize,
        iv: *const c_void,
        data_in: *const c_void,
        data_in_length: usize,
        data_out: *mut c_void,
        data_out_available: usize,
        data_out_moved: *mut usize,
    ) -> i32;
}

const KCC_ENCRYPT: u32 = 0;
const KCC_DECRYPT: u32 = 1;
const KCC_ALGORITHM_AES: u32 = 0;

static PROCESS_MEM_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut k = [0u8; 32];
    unsafe {
        libc::arc4random_buf(k.as_mut_ptr() as *mut c_void, k.len());
    }
    k
});

static CROSS_PROCESS_MEM_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let uid = unsafe { libc::geteuid() };
    let mut seed = b"port-factory-dpapi-mem-cross-process-v1:".to_vec();
    seed.extend_from_slice(&uid.to_le_bytes());
    let h = Digest::Sha256.hash(&seed);
    let mut k = [0u8; 32];
    k.copy_from_slice(&h[..32]);
    k
});

static SAME_LOGON_MEM_KEY: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let uid = unsafe { libc::geteuid() };
    let mut seed = b"port-factory-dpapi-mem-same-logon-v1:".to_vec();
    seed.extend_from_slice(&uid.to_le_bytes());
    let h = Digest::Sha256.hash(&seed);
    let mut k = [0u8; 32];
    k.copy_from_slice(&h[..32]);
    k
});

fn memory_key_for_flags(dw_flags: u32) -> Option<&'static [u8; 32]> {
    match dw_flags {
        CRYPTPROTECTMEMORY_SAME_PROCESS => Some(&*PROCESS_MEM_KEY),
        CRYPTPROTECTMEMORY_CROSS_PROCESS => Some(&*CROSS_PROCESS_MEM_KEY),
        CRYPTPROTECTMEMORY_SAME_LOGON => Some(&*SAME_LOGON_MEM_KEY),
        _ => None,
    }
}

unsafe fn read_blob_slice<'a>(p: *const c_void) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    let b = std::ptr::read_unaligned(p as *const CryptDataBlob);
    if b.cb_data == 0 {
        return Some(&[]);
    }
    if b.pb_data.is_null() {
        return None;
    }
    Some(std::slice::from_raw_parts(b.pb_data, b.cb_data as usize))
}

unsafe fn build_noui_entropy(
    p_optional_entropy: *const c_void,
    pb_optional_password: *const u8,
    cb_optional_password: u32,
) -> Result<Vec<u8>, u32> {
    if cb_optional_password > 0 && pb_optional_password.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let base = read_blob_slice(p_optional_entropy).unwrap_or(&[]);
    if pb_optional_password.is_null() || cb_optional_password == 0 {
        return Ok(base.to_vec());
    }
    let pwd = std::slice::from_raw_parts(pb_optional_password, cb_optional_password as usize);
    let mut combined = Vec::with_capacity(base.len() + 20 + pwd.len());
    combined.extend_from_slice(&(base.len() as u32).to_le_bytes());
    combined.extend_from_slice(base);
    combined.extend_from_slice(b"DPAPI-NoUI-Pwd:");
    combined.extend_from_slice(&(pwd.len() as u32).to_le_bytes());
    combined.extend_from_slice(pwd);
    Ok(combined)
}

unsafe fn protect_or_unprotect_memory(
    encrypt: bool,
    p_data: *mut c_void,
    cb_data: u32,
    dw_flags: u32,
) -> BOOL {
    if p_data.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if cb_data == 0 || (cb_data % CRYPTPROTECTMEMORY_BLOCK_SIZE) != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(key) = memory_key_for_flags(dw_flags) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    let len = cb_data as usize;
    let iv = [0u8; 16];
    let mut out = vec![0u8; len];
    let mut moved = 0usize;
    let op = if encrypt { KCC_ENCRYPT } else { KCC_DECRYPT };
    let st = CCCrypt(
        op,
        KCC_ALGORITHM_AES,
        0, // CBC, no padding (exact multiple of 16 bytes)
        key.as_ptr() as *const c_void,
        key.len(),
        iv.as_ptr() as *const c_void,
        p_data as *const c_void,
        len,
        out.as_mut_ptr() as *mut c_void,
        out.len(),
        &mut moved,
    );
    if st != 0 || moved != len {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), p_data as *mut u8, len);
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

// ---------------------------------------------------------------------------
// Exported Win64 DPAPI functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CryptProtectData(
    p_data_in: *const c_void,
    sz_data_descr: LPCWSTR,
    p_optional_entropy: *const c_void,
    pv_reserved: *mut c_void,
    p_prompt_struct: *const c_void,
    dw_flags: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    crypt32::CryptProtectData(
        p_data_in,
        sz_data_descr,
        p_optional_entropy,
        pv_reserved,
        p_prompt_struct,
        dw_flags,
        p_data_out,
    )
}

pub unsafe extern "win64" fn CryptUnprotectData(
    p_data_in: *const c_void,
    ppsz_data_descr: *mut LPWSTR,
    p_optional_entropy: *const c_void,
    pv_reserved: *mut c_void,
    p_prompt_struct: *const c_void,
    dw_flags: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    crypt32::CryptUnprotectData(
        p_data_in,
        ppsz_data_descr,
        p_optional_entropy,
        pv_reserved,
        p_prompt_struct,
        dw_flags,
        p_data_out,
    )
}

pub unsafe extern "win64" fn CryptProtectDataNoUI(
    p_data_in: *const c_void,
    sz_data_descr: LPCWSTR,
    p_optional_entropy: *const c_void,
    _pv_reserved: *mut c_void,
    _p_prompt_struct: *const c_void,
    dw_flags: u32,
    pb_optional_password: *const u8,
    cb_optional_password: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    let Some(plain) = read_blob_slice(p_data_in) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if p_data_out.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let entropy = match build_noui_entropy(
        p_optional_entropy,
        pb_optional_password,
        cb_optional_password,
    ) {
        Ok(e) => e,
        Err(code) => {
            crate::teb::set_last_error(code);
            return FALSE;
        }
    };
    let descr = crate::strings::from_wide_opt(sz_data_descr).unwrap_or_default();
    let effective_flags = dw_flags | CRYPTPROTECT_UI_FORBIDDEN;
    let local_machine = (effective_flags & CRYPTPROTECT_LOCAL_MACHINE) != 0;
    let Some(env) = crypt32::dpapi_protect_bytes(local_machine, &descr, &entropy, plain) else {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    };
    let buf = crate::heap::alloc(env.len(), false) as *mut u8;
    if buf.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(env.as_ptr(), buf, env.len());
    std::ptr::write_unaligned(
        p_data_out as *mut CryptDataBlob,
        CryptDataBlob {
            cb_data: env.len() as u32,
            pb_data: buf,
        },
    );
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CryptUnprotectDataNoUI(
    p_data_in: *const c_void,
    ppsz_data_descr: *mut LPWSTR,
    p_optional_entropy: *const c_void,
    _pv_reserved: *mut c_void,
    _p_prompt_struct: *const c_void,
    _dw_flags: u32,
    pb_optional_password: *const u8,
    cb_optional_password: u32,
    p_data_out: *mut c_void,
) -> BOOL {
    let Some(env) = read_blob_slice(p_data_in) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if p_data_out.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let entropy = match build_noui_entropy(
        p_optional_entropy,
        pb_optional_password,
        cb_optional_password,
    ) {
        Ok(e) => e,
        Err(code) => {
            crate::teb::set_last_error(code);
            return FALSE;
        }
    };
    let Some((descr, plain)) = crypt32::dpapi_unprotect_bytes(&entropy, env) else {
        crate::teb::set_last_error(err::ERROR_INVALID_DATA);
        return FALSE;
    };
    let out_buf = if plain.is_empty() {
        crate::heap::alloc(1, true) as *mut u8
    } else {
        let p = crate::heap::alloc(plain.len(), false) as *mut u8;
        if p.is_null() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(plain.as_ptr(), p, plain.len());
        p
    };
    if !ppsz_data_descr.is_null() {
        let wide = crate::strings::to_wide_z(&descr);
        let dbuf = crate::heap::alloc(wide.len() * 2, false) as *mut u16;
        if !dbuf.is_null() {
            for (i, &u) in wide.iter().enumerate() {
                std::ptr::write_unaligned(dbuf.add(i), u);
            }
        }
        std::ptr::write_unaligned(ppsz_data_descr, dbuf);
    }
    std::ptr::write_unaligned(
        p_data_out as *mut CryptDataBlob,
        CryptDataBlob {
            cb_data: plain.len() as u32,
            pb_data: out_buf,
        },
    );
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CryptProtectMemory(
    p_data: *mut c_void,
    cb_data: u32,
    dw_flags: u32,
) -> BOOL {
    protect_or_unprotect_memory(true, p_data, cb_data, dw_flags)
}

pub unsafe extern "win64" fn CryptUnprotectMemory(
    p_data: *mut c_void,
    cb_data: u32,
    dw_flags: u32,
) -> BOOL {
    protect_or_unprotect_memory(false, p_data, cb_data, dw_flags)
}

pub unsafe extern "win64" fn CryptUpdateProtectedState(
    _p_old_sid: *const c_void,
    _pwsz_old_password: LPCWSTR,
    dw_flags: u32,
    pdw_success_count: *mut u32,
    pdw_failure_count: *mut u32,
) -> BOOL {
    if dw_flags != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !pdw_success_count.is_null() {
        std::ptr::write_unaligned(pdw_success_count, 0);
    }
    if !pdw_failure_count.is_null() {
        std::ptr::write_unaligned(pdw_failure_count, 0);
    }
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protect_and_unprotect_data_interops_with_crypt32() {
        unsafe {
            let msg = b"secret token payload for dpapi";
            let ent = b"extra-entropy";
            let descr = crate::strings::to_wide_z("My DPAPI Secret");
            let blob_in = CryptDataBlob { cb_data: msg.len() as u32, pb_data: msg.as_ptr() };
            let blob_ent = CryptDataBlob { cb_data: ent.len() as u32, pb_data: ent.as_ptr() };
            let mut blob_enc = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() };

            assert_eq!(
                CryptProtectData(
                    &blob_in as *const _ as *const c_void,
                    descr.as_ptr(),
                    &blob_ent as *const _ as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &mut blob_enc as *mut _ as *mut c_void,
                ),
                TRUE
            );
            assert!(blob_enc.cb_data > msg.len() as u32);

            // Decrypt via crypt32::CryptUnprotectData to prove interoperability
            let mut blob_dec = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() };
            let mut out_descr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                crypt32::CryptUnprotectData(
                    &blob_enc as *const _ as *const c_void,
                    &mut out_descr,
                    &blob_ent as *const _ as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &mut blob_dec as *mut _ as *mut c_void,
                ),
                TRUE
            );
            let dec_slice = std::slice::from_raw_parts(blob_dec.pb_data, blob_dec.cb_data as usize);
            assert_eq!(dec_slice, msg);
            assert_eq!(crate::strings::from_wide(out_descr), "My DPAPI Secret");

            // Wrong entropy must fail
            let wrong_ent = b"wrong-entropy";
            let blob_wrong = CryptDataBlob { cb_data: wrong_ent.len() as u32, pb_data: wrong_ent.as_ptr() };
            let mut blob_fail = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() };
            assert_eq!(
                CryptUnprotectData(
                    &blob_enc as *const _ as *const c_void,
                    std::ptr::null_mut(),
                    &blob_wrong as *const _ as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    &mut blob_fail as *mut _ as *mut c_void,
                ),
                FALSE
            );

            crate::kernel32::memory::LocalFree(blob_enc.pb_data as *mut c_void);
            crate::kernel32::memory::LocalFree(blob_dec.pb_data as *mut c_void);
            crate::kernel32::memory::LocalFree(out_descr as *mut c_void);
        }
    }

    #[test]
    fn protect_and_unprotect_data_no_ui_with_password() {
        unsafe {
            let msg = b"headless dpapi secret";
            let pwd = b"passphrase-123";
            let descr = crate::strings::to_wide_z("NoUI Secret");
            let blob_in = CryptDataBlob { cb_data: msg.len() as u32, pb_data: msg.as_ptr() };
            let mut blob_enc = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() };

            assert_eq!(
                CryptProtectDataNoUI(
                    &blob_in as *const _ as *const c_void,
                    descr.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    pwd.as_ptr(),
                    pwd.len() as u32,
                    &mut blob_enc as *mut _ as *mut c_void,
                ),
                TRUE
            );

            // Wrong password must fail
            let bad_pwd = b"wrong-pass";
            let mut blob_out = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() };
            assert_eq!(
                CryptUnprotectDataNoUI(
                    &blob_enc as *const _ as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    bad_pwd.as_ptr(),
                    bad_pwd.len() as u32,
                    &mut blob_out as *mut _ as *mut c_void,
                ),
                FALSE
            );

            // Correct password succeeds
            let mut out_descr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                CryptUnprotectDataNoUI(
                    &blob_enc as *const _ as *const c_void,
                    &mut out_descr,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    pwd.as_ptr(),
                    pwd.len() as u32,
                    &mut blob_out as *mut _ as *mut c_void,
                ),
                TRUE
            );
            assert_eq!(
                std::slice::from_raw_parts(blob_out.pb_data, blob_out.cb_data as usize),
                msg
            );
            assert_eq!(crate::strings::from_wide(out_descr), "NoUI Secret");

            crate::kernel32::memory::LocalFree(blob_enc.pb_data as *mut c_void);
            crate::kernel32::memory::LocalFree(blob_out.pb_data as *mut c_void);
            crate::kernel32::memory::LocalFree(out_descr as *mut c_void);
        }
    }

    #[test]
    fn protect_and_unprotect_memory_roundtrip_and_errors() {
        unsafe {
            // Invalid length (not multiple of 16) and null ptr fail
            let mut bad_buf = [0u8; 15];
            assert_eq!(
                CryptProtectMemory(bad_buf.as_mut_ptr() as *mut c_void, 15, CRYPTPROTECTMEMORY_SAME_PROCESS),
                FALSE
            );
            assert_eq!(CryptProtectMemory(std::ptr::null_mut(), 16, 0), FALSE);
            assert_eq!(CryptProtectMemory(bad_buf.as_mut_ptr() as *mut c_void, 16, 0x99), FALSE);

            for flag in [
                CRYPTPROTECTMEMORY_SAME_PROCESS,
                CRYPTPROTECTMEMORY_CROSS_PROCESS,
                CRYPTPROTECTMEMORY_SAME_LOGON,
            ] {
                let original = *b"0123456789abcdefFEDCBA9876543210";
                let mut buf = original;
                assert_eq!(
                    CryptProtectMemory(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, flag),
                    TRUE
                );
                assert_ne!(buf, original);
                assert_eq!(
                    CryptUnprotectMemory(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, flag),
                    TRUE
                );
                assert_eq!(buf, original);
            }

            // CryptUpdateProtectedState
            let mut ok_cnt = 99u32;
            let mut fail_cnt = 99u32;
            assert_eq!(
                CryptUpdateProtectedState(std::ptr::null(), std::ptr::null(), 1, &mut ok_cnt, &mut fail_cnt),
                FALSE
            );
            assert_eq!(
                CryptUpdateProtectedState(std::ptr::null(), std::ptr::null(), 0, &mut ok_cnt, &mut fail_cnt),
                TRUE
            );
            assert_eq!(ok_cnt, 0);
            assert_eq!(fail_cnt, 0);
        }
    }
}
