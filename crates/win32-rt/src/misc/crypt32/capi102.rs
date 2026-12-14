//! Verified legacy Unicode (`*U`) CryptoAPI and Registry helper exports for
//! `crypt32.dll` (Wine 12 exception reduction batch `capi102`):
//! - `CryptEnumProvidersU`
//! - `CryptSetProviderU`
//! - `CryptSignHashU`
//! - `CryptVerifySignatureU`
//! - `RegCreateKeyExU`
//! - `RegOpenKeyExU`
//! - `RegQueryValueExU`
//! - `RegSetValueExU`
//! - `RegDeleteValueU`
//! - `RegEnumValueU`
//! - `RegQueryInfoKeyU`
//! - `RegCreateHKCUKeyExU`
//! - `RegOpenHKCUKeyExU`
//!
//! # Retail ABI and behavioral verification
//! Verified via read-only static PE/PDB inspection and disassembly against
//! SHA-256-verified historical Microsoft retail `crypt32.dll` images and their
//! matching CodeView RSDS PDBs (`OMAP_FROM_SRC` verified) from Microsoft Symbol
//! Server (the legacy `*U` exports were shipped on 32-bit Windows through
//! Windows 8 and mirrored in Wine's `crypt32.spec` for Win64):
//! - Windows 7 SP1 RTM x86 `crypt32.dll` `6.1.7601.17514` (`4CE7B84111d000`,
//!   ImageBase `0x719b0000`, SHA-256
//!   `9179657aa2928627d73608d7eba5a9a8d7507f9f67dd8ec1011c76aee4914043`),
//!   `crypt32.pdb` (`3D273410EA6D46768097F52C36CF1C9D2`, SHA-256
//!   `67c4270a94ef43dd65e1bbc494e0b608de342c2339aab470db440e27328355ba`):
//!   - `CryptEnumProvidersU` (ord 1013, RVA `0x51d31` -> `0xaf963`, PDB
//!     `?CryptEnumProvidersU@@YGHKPAKK0PAG0@Z`): tail-jumps to
//!     `CRYPTSP.dll!CryptEnumProvidersW`.
//!   - `CryptSetProviderU` (ord 1014, RVA `0x51d61` -> `0xaf9a2`, PDB
//!     `?CryptSetProviderU@@YGHPBGK@Z`): tail-jumps to
//!     `CRYPTSP.dll!CryptSetProviderW`.
//!   - `CryptSignHashU` (ord 1015, RVA `0x51d41` -> `0xaf978`, PDB
//!     `?CryptSignHashU@@YGHKKPBGKPAEPAK@Z`): tail-jumps to
//!     `CRYPTSP.dll!CryptSignHashW`.
//!   - `CryptVerifySignatureU` (ord 1016, RVA `0x51d51` -> `0xaf98d`, PDB
//!     `?CryptVerifySignatureU@@YGHKPBEKKPBGK@Z`): tail-jumps to
//!     `CRYPTSP.dll!CryptVerifySignatureW`.
//!   - `RegCreateKeyExU` (ord 1017, RVA `0x51d99` -> `0x3b8d7`, PDB
//!     `?RegCreateKeyExU@@YGJPAUHKEY__@@PBGKPAGKKQAU_SECURITY_ATTRIBUTES@@PAPAU1@PAK@Z`):
//!     tail-jumps to `RegCreateKeyExW`.
//!   - `RegDeleteValueU` (ord 1018, RVA `0x51cf1` -> `0x38364`, PDB
//!     `?RegDeleteValueU@@YGJPAUHKEY__@@PBG@Z`): tail-jumps to `RegDeleteValueW`.
//!   - `RegEnumValueU` (ord 1019, RVA `0x51cd1` -> `0xb224`, PDB
//!     `?RegEnumValueU@@YGJPAUHKEY__@@KPAGPAK22PAE2@Z`): tail-jumps to
//!     `RegEnumValueW`.
//!   - `RegOpenKeyExU` (ord 1020, RVA `0x51dcc` -> `0xa387`, PDB
//!     `?RegOpenKeyExU@@YGJPAUHKEY__@@PBGKKPAPAU1@@Z`): tail-jumps to
//!     `RegOpenKeyExW`.
//!   - `RegQueryInfoKeyU` (ord 1021, RVA `0x51d01` -> `0xa28f`, PDB
//!     `?RegQueryInfoKeyU@@YGJPAUHKEY__@@PAGPAK22222222PAU_FILETIME@@@Z`):
//!     tail-jumps to `RegQueryInfoKeyW`.
//!   - `RegQueryValueExU` (ord 1022, RVA `0x51d11` -> `0xa25f`, PDB
//!     `?RegQueryValueExU@@YGJPAUHKEY__@@PBGPAK2PAE2@Z`): tail-jumps to
//!     `RegQueryValueExW`.
//!   - `RegSetValueExU` (ord 1023, RVA `0x51ce1` -> `0xe8a2`, PDB
//!     `?RegSetValueExU@@YGJPAUHKEY__@@PBGKKPBEK@Z`): tail-jumps to
//!     `RegSetValueExW`.
//!   - `RegCreateHKCUKeyExU` (ord 1301, RVA `0xf456`, PDB `_RegCreateHKCUKeyExU@36`):
//!     passes non-`HKEY_CURRENT_USER` keys directly to `RegCreateKeyExW`; for
//!     `HKEY_CURRENT_USER` (`0x80000001`), opens the active user's HKCU hive
//!     (helpers `0xab0c` / `0xa989` / `0xa643`) with `MAXIMUM_ALLOWED`, calls
//!     `RegCreateKeyExW`, and closes the temporary root handle while returning
//!     its `LSTATUS`.
//!   - `RegOpenHKCUKeyExU` (ord 1302, RVA `0xa22f`, slow path `0xacab`, PDB
//!     `_RegOpenHKCUKeyExU@20`): identical HKCU-root resolution before calling
//!     `RegOpenKeyExW` and closing the temporary root handle.
//! - Corroborated identically in Windows 8 RTM x86 `crypt32.dll` `6.2.9200.16384`
//!   (`50108AAE188000`, ImageBase `0x5cf00000`, SHA-256
//!   `c919dad8338a0ff78e0386735e81c4a9408d740475e0f286d8724bf86df2b72d`),
//!   `crypt32.pdb` (`659256E8229E43CD9B14AF3915FDFCC22`, SHA-256
//!   `3462a967676e4b451343ec6352be258c7e08efca1018059bba1a31d755af1987`):
//!   - `CryptEnumProvidersU` (ord 1013, `0x6959e`), `CryptSetProviderU` (ord 1021,
//!     `0x6956b`), `CryptSignHashU` (ord 1022, `0x6958d`), `CryptVerifySignatureU`
//!     (ord 1023, `0x6957c`), `RegCreateKeyExU` (ord 1024, `0x69531`),
//!     `RegDeleteValueU` (ord 1025, `0x695e2`), `RegEnumValueU` (ord 1026,
//!     `0x69604`), `RegOpenKeyExU` (ord 1027, `0x69615`), `RegQueryInfoKeyU`
//!     (ord 1028, `0x695d1`), `RegQueryValueExU` (ord 1029, `0x695c0`),
//!     `RegSetValueExU` (ord 1030, `0x695f3`), `RegCreateHKCUKeyExU` (ord 1310,
//!     `0x696e8`), `RegOpenHKCUKeyExU` (ord 1311, `0x5a897`).
//! - Note on `I_CryptUninstallOssGlobal`: left unwired. In Win7 SP1 x86 (ord
//!   1292, `0x7648a`), Win7 SP1 x64 (ord 1279, `0x83f00`), Win8 RTM x86 (ord
//!   1301, `0x93781`), Win8 RTM x64 (ord 1288, `0xad558`), and Win10/11 x64
//!   (ord 1296, `0xe8fb0`, SHA-256
//!   `c756a6326da30558c103d191fccb41ff0d976624d31c36d045e34e9fe47c9bf2`), it is
//!   a failure-only body (`SetLastError(ERROR_INVALID_FUNCTION); return 0;`)
//!   with no eligible positive path because legacy OSS ASN.1 is absent.

use crate::advapi32;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::cryptsp;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const HKEY_CURRENT_USER_LO: u32 = 0x8000_0001;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const SECURITY_ATTRIBUTES_SIZE: usize = 24;
const MAX_WIDE_UNITS: usize = 32_768;
const MAX_REG_VALUE_NAME_UNITS: usize = 16_384;

fn set_crypt_error(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn guest_readable_bytes(ptr: *const u8, len: usize) -> bool {
    len == 0
        || (!ptr.is_null()
            && len <= isize::MAX as usize
            && inaccessible(ptr as usize, len, false).is_none())
}

fn guest_writable_bytes(ptr: *mut u8, len: usize) -> bool {
    len == 0
        || (!ptr.is_null()
            && len <= isize::MAX as usize
            && inaccessible(ptr as usize, len, true).is_none())
}

fn guest_readable_val<T>(ptr: *const T) -> bool {
    guest_readable_bytes(ptr.cast::<u8>(), size_of::<T>())
}

fn guest_writable_val<T>(ptr: *mut T) -> bool {
    guest_writable_bytes(ptr.cast::<u8>(), size_of::<T>())
}

fn read_wide_z_checked(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|e| {
        if e == err::ERROR_INSUFFICIENT_BUFFER {
            err::ERROR_INVALID_PARAMETER
        } else {
            e
        }
    })?;
    let mut wide = Vec::with_capacity(raw.len() / 2 + 1);
    for chunk in raw.chunks_exact(2) {
        wide.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    wide.push(0);
    Ok(wide)
}

fn read_opt_wide_z_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, u32> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_wide_z_checked(ptr, max_units).map(Some)
    }
}

fn is_hkey_current_user(key: HANDLE) -> bool {
    let v = key as usize;
    let hi = v >> 32;
    (hi == 0 || hi == 0xFFFF_FFFF) && (v as u32) == HKEY_CURRENT_USER_LO
}

unsafe fn with_hkcu_root(h_key: HANDLE, op: impl FnOnce(HANDLE) -> u32) -> u32 {
    if !is_hkey_current_user(h_key) {
        return op(h_key);
    }
    let mut hkcu: HANDLE = null_mut();
    let open_rc = advapi32::RegOpenCurrentUser(MAXIMUM_ALLOWED, &mut hkcu);
    if open_rc != err::ERROR_SUCCESS {
        return open_rc;
    }
    let rc = op(hkcu);
    if !hkcu.is_null() && !is_hkey_current_user(hkcu) {
        let _ = advapi32::RegCloseKey(hkcu);
    }
    rc
}

unsafe fn reg_create_key_ex_u_inner(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    reserved: u32,
    lp_class: LPWSTR,
    dw_options: u32,
    sam_desired: u32,
    lp_security_attributes: *mut c_void,
    phk_result: *mut HANDLE,
    lpdw_disposition: *mut u32,
    resolve_hkcu: bool,
) -> u32 {
    if phk_result.is_null() || reserved != 0 {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !guest_writable_val(phk_result) {
        return err::ERROR_NOACCESS;
    }
    if !lpdw_disposition.is_null() && !guest_writable_val(lpdw_disposition) {
        return err::ERROR_NOACCESS;
    }
    if !lp_security_attributes.is_null()
        && !guest_readable_bytes(lp_security_attributes.cast::<u8>(), SECURITY_ATTRIBUTES_SIZE)
    {
        return err::ERROR_NOACCESS;
    }
    let sub = match read_opt_wide_z_checked(lp_sub_key, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut class = match read_opt_wide_z_checked(lp_class as LPCWSTR, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let mut out_handle: HANDLE = null_mut();
    let mut out_disp: u32 = 0;
    let disp_ptr = if lpdw_disposition.is_null() {
        null_mut()
    } else {
        &mut out_disp as *mut u32
    };
    let sub_ptr = sub.as_ref().map_or(null(), |v| v.as_ptr());
    let class_ptr = class.as_mut().map_or(null_mut(), |v| v.as_mut_ptr());

    let mut run = |root: HANDLE| {
        advapi32::RegCreateKeyExW(
            root,
            sub_ptr,
            0,
            class_ptr,
            dw_options,
            sam_desired,
            lp_security_attributes,
            &mut out_handle,
            disp_ptr,
        )
    };
    let rc = if resolve_hkcu {
        with_hkcu_root(h_key, run)
    } else {
        run(h_key)
    };
    phk_result.write_unaligned(out_handle);
    if !lpdw_disposition.is_null() {
        lpdw_disposition.write_unaligned(out_disp);
    }
    rc
}

unsafe fn reg_open_key_ex_u_inner(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    ul_options: u32,
    sam_desired: u32,
    phk_result: *mut HANDLE,
    resolve_hkcu: bool,
) -> u32 {
    if phk_result.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !guest_writable_val(phk_result) {
        return err::ERROR_NOACCESS;
    }
    let sub = match read_opt_wide_z_checked(lp_sub_key, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut out_handle: HANDLE = null_mut();
    let sub_ptr = sub.as_ref().map_or(null(), |v| v.as_ptr());
    let mut run = |root: HANDLE| {
        advapi32::RegOpenKeyExW(root, sub_ptr, ul_options, sam_desired, &mut out_handle)
    };
    let rc = if resolve_hkcu {
        with_hkcu_root(h_key, run)
    } else {
        run(h_key)
    };
    phk_result.write_unaligned(out_handle);
    rc
}

// ============================================================================
// CAPI 1.0 Unicode (`*U`) Exports
// ============================================================================

pub unsafe extern "win64" fn CryptEnumProvidersU(
    dw_index: u32,
    pdw_reserved: *const u32,
    dw_flags: u32,
    pdw_prov_type: *mut u32,
    psz_prov_name: LPWSTR,
    pcb_prov_name: *mut u32,
) -> BOOL {
    if !pdw_reserved.is_null() || pdw_prov_type.is_null() || pcb_prov_name.is_null() {
        return set_crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if !guest_writable_val(pdw_prov_type) || !guest_writable_val(pcb_prov_name) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    if !psz_prov_name.is_null() && !guest_readable_val(pcb_prov_name) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }

    let mut prov_type = 0u32;
    let mut need_bytes = 0u32;
    if cryptsp::CryptEnumProvidersW(
        dw_index,
        null(),
        dw_flags,
        &mut prov_type,
        null_mut(),
        &mut need_bytes,
    ) == FALSE
    {
        return FALSE;
    }

    if psz_prov_name.is_null() {
        pdw_prov_type.write_unaligned(prov_type);
        pcb_prov_name.write_unaligned(need_bytes);
        return TRUE;
    }

    let cap = pcb_prov_name.read_unaligned();
    if cap < need_bytes {
        if cap > 0 && !guest_writable_bytes(psz_prov_name.cast::<u8>(), cap as usize) {
            return set_crypt_error(err::ERROR_NOACCESS);
        }
        pdw_prov_type.write_unaligned(prov_type);
        pcb_prov_name.write_unaligned(need_bytes);
        return set_crypt_error(err::ERROR_MORE_DATA);
    }

    let need_usize = need_bytes as usize;
    if !guest_writable_bytes(psz_prov_name.cast::<u8>(), need_usize) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    let units = need_usize.div_ceil(2);
    let mut local = vec![0u16; units.max(1)];
    let mut local_cb = (local.len() * 2) as u32;
    if cryptsp::CryptEnumProvidersW(
        dw_index,
        null(),
        dw_flags,
        &mut prov_type,
        local.as_mut_ptr(),
        &mut local_cb,
    ) == FALSE
    {
        return FALSE;
    }
    let copy_len = local_cb as usize;
    if copy_len > cap as usize {
        pdw_prov_type.write_unaligned(prov_type);
        pcb_prov_name.write_unaligned(local_cb);
        return set_crypt_error(err::ERROR_MORE_DATA);
    }
    if !guest_writable_bytes(psz_prov_name.cast::<u8>(), copy_len) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(
            local.as_ptr().cast::<u8>(),
            psz_prov_name.cast::<u8>(),
            copy_len,
        );
    }
    pdw_prov_type.write_unaligned(prov_type);
    pcb_prov_name.write_unaligned(local_cb);
    TRUE
}

pub unsafe extern "win64" fn CryptSetProviderU(
    psz_prov_name: LPCWSTR,
    dw_prov_type: u32,
) -> BOOL {
    if psz_prov_name.is_null() {
        return set_crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let wide = match read_wide_z_checked(psz_prov_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return set_crypt_error(e),
    };
    cryptsp::CryptSetProviderW(wide.as_ptr(), dw_prov_type)
}

pub unsafe extern "win64" fn CryptSignHashU(
    h_hash: usize,
    dw_key_spec: u32,
    s_description: LPCWSTR,
    dw_flags: u32,
    pb_signature: *mut u8,
    pdw_sig_len: *mut u32,
) -> BOOL {
    if pdw_sig_len.is_null() {
        return set_crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if !guest_writable_val(pdw_sig_len) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    if !pb_signature.is_null() && !guest_readable_val(pdw_sig_len) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    let desc = match read_opt_wide_z_checked(s_description, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return set_crypt_error(e),
    };
    let desc_ptr = desc.as_ref().map_or(null(), |v| v.as_ptr());

    let mut need = 0u32;
    if advapi32::CryptSignHashW(h_hash, dw_key_spec, desc_ptr, dw_flags, null_mut(), &mut need)
        == FALSE
    {
        return FALSE;
    }
    if pb_signature.is_null() {
        pdw_sig_len.write_unaligned(need);
        return TRUE;
    }

    let cap = pdw_sig_len.read_unaligned();
    if cap < need {
        if cap > 0 && !guest_writable_bytes(pb_signature, cap as usize) {
            return set_crypt_error(err::ERROR_NOACCESS);
        }
        pdw_sig_len.write_unaligned(need);
        return set_crypt_error(err::ERROR_MORE_DATA);
    }
    if !guest_writable_bytes(pb_signature, need as usize) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }

    let mut sig = vec![0u8; need as usize];
    let mut sig_len = need;
    if advapi32::CryptSignHashW(
        h_hash,
        dw_key_spec,
        desc_ptr,
        dw_flags,
        sig.as_mut_ptr(),
        &mut sig_len,
    ) == FALSE
    {
        return FALSE;
    }
    if sig_len > cap {
        pdw_sig_len.write_unaligned(sig_len);
        return set_crypt_error(err::ERROR_MORE_DATA);
    }
    if !guest_writable_bytes(pb_signature, sig_len as usize) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    if sig_len > 0 {
        std::ptr::copy_nonoverlapping(sig.as_ptr(), pb_signature, sig_len as usize);
    }
    pdw_sig_len.write_unaligned(sig_len);
    TRUE
}

pub unsafe extern "win64" fn CryptVerifySignatureU(
    h_hash: usize,
    pb_signature: *const u8,
    dw_sig_len: u32,
    h_pub_key: usize,
    s_description: LPCWSTR,
    dw_flags: u32,
) -> BOOL {
    if pb_signature.is_null() || dw_sig_len == 0 {
        return set_crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if !guest_readable_bytes(pb_signature, dw_sig_len as usize) {
        return set_crypt_error(err::ERROR_NOACCESS);
    }
    let desc = match read_opt_wide_z_checked(s_description, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return set_crypt_error(e),
    };
    let desc_ptr = desc.as_ref().map_or(null(), |v| v.as_ptr());

    let mut sig = vec![0u8; dw_sig_len as usize];
    std::ptr::copy_nonoverlapping(pb_signature, sig.as_mut_ptr(), dw_sig_len as usize);
    advapi32::CryptVerifySignatureW(h_hash, sig.as_ptr(), dw_sig_len, h_pub_key, desc_ptr, dw_flags)
}

// ============================================================================
// Registry Unicode (`*U`) Exports
// ============================================================================

pub unsafe extern "win64" fn RegCreateKeyExU(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    reserved: u32,
    lp_class: LPWSTR,
    dw_options: u32,
    sam_desired: u32,
    lp_security_attributes: *mut c_void,
    phk_result: *mut HANDLE,
    lpdw_disposition: *mut u32,
) -> u32 {
    reg_create_key_ex_u_inner(
        h_key,
        lp_sub_key,
        reserved,
        lp_class,
        dw_options,
        sam_desired,
        lp_security_attributes,
        phk_result,
        lpdw_disposition,
        false,
    )
}

pub unsafe extern "win64" fn RegCreateHKCUKeyExU(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    reserved: u32,
    lp_class: LPWSTR,
    dw_options: u32,
    sam_desired: u32,
    lp_security_attributes: *mut c_void,
    phk_result: *mut HANDLE,
    lpdw_disposition: *mut u32,
) -> u32 {
    reg_create_key_ex_u_inner(
        h_key,
        lp_sub_key,
        reserved,
        lp_class,
        dw_options,
        sam_desired,
        lp_security_attributes,
        phk_result,
        lpdw_disposition,
        true,
    )
}

pub unsafe extern "win64" fn RegOpenKeyExU(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    ul_options: u32,
    sam_desired: u32,
    phk_result: *mut HANDLE,
) -> u32 {
    reg_open_key_ex_u_inner(h_key, lp_sub_key, ul_options, sam_desired, phk_result, false)
}

pub unsafe extern "win64" fn RegOpenHKCUKeyExU(
    h_key: HANDLE,
    lp_sub_key: LPCWSTR,
    ul_options: u32,
    sam_desired: u32,
    phk_result: *mut HANDLE,
) -> u32 {
    reg_open_key_ex_u_inner(h_key, lp_sub_key, ul_options, sam_desired, phk_result, true)
}

pub unsafe extern "win64" fn RegDeleteValueU(h_key: HANDLE, lp_value_name: LPCWSTR) -> u32 {
    let name = match read_opt_wide_z_checked(lp_value_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    advapi32::RegDeleteValueW(h_key, name.as_ref().map_or(null(), |v| v.as_ptr()))
}

pub unsafe extern "win64" fn RegQueryValueExU(
    h_key: HANDLE,
    lp_value_name: LPCWSTR,
    lp_reserved: *mut u32,
    lp_type: *mut u32,
    lp_data: *mut u8,
    lpcb_data: *mut u32,
) -> u32 {
    if !lp_reserved.is_null() || (!lp_data.is_null() && lpcb_data.is_null()) {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !lp_type.is_null() && !guest_writable_val(lp_type) {
        return err::ERROR_NOACCESS;
    }
    if !lpcb_data.is_null() && !guest_writable_val(lpcb_data) {
        return err::ERROR_NOACCESS;
    }
    if !lp_data.is_null() && !guest_readable_val(lpcb_data) {
        return err::ERROR_NOACCESS;
    }
    let name = match read_opt_wide_z_checked(lp_value_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let name_ptr = name.as_ref().map_or(null(), |v| v.as_ptr());

    let mut out_ty = 0u32;
    let mut need = 0u32;
    let rc = advapi32::RegQueryValueExW(
        h_key,
        name_ptr,
        null_mut(),
        &mut out_ty,
        null_mut(),
        &mut need,
    );
    if rc != err::ERROR_SUCCESS {
        return rc;
    }
    if lp_data.is_null() {
        if !lp_type.is_null() {
            lp_type.write_unaligned(out_ty);
        }
        if !lpcb_data.is_null() {
            lpcb_data.write_unaligned(need);
        }
        return err::ERROR_SUCCESS;
    }

    let cap = lpcb_data.read_unaligned();
    if cap < need {
        if cap > 0 && !guest_writable_bytes(lp_data, cap as usize) {
            return err::ERROR_NOACCESS;
        }
        if !lp_type.is_null() {
            lp_type.write_unaligned(out_ty);
        }
        lpcb_data.write_unaligned(need);
        return err::ERROR_MORE_DATA;
    }
    if !guest_writable_bytes(lp_data, need as usize) {
        return err::ERROR_NOACCESS;
    }

    let mut local = vec![0u8; need as usize];
    let mut got = need;
    let rc2 = advapi32::RegQueryValueExW(
        h_key,
        name_ptr,
        null_mut(),
        &mut out_ty,
        local.as_mut_ptr(),
        &mut got,
    );
    if rc2 == err::ERROR_MORE_DATA {
        if !lp_type.is_null() {
            lp_type.write_unaligned(out_ty);
        }
        lpcb_data.write_unaligned(got);
        return err::ERROR_MORE_DATA;
    }
    if rc2 != err::ERROR_SUCCESS {
        return rc2;
    }
    if got > cap {
        if !lp_type.is_null() {
            lp_type.write_unaligned(out_ty);
        }
        lpcb_data.write_unaligned(got);
        return err::ERROR_MORE_DATA;
    }
    if !guest_writable_bytes(lp_data, got as usize) {
        return err::ERROR_NOACCESS;
    }
    if got > 0 {
        std::ptr::copy_nonoverlapping(local.as_ptr(), lp_data, got as usize);
    }
    if !lp_type.is_null() {
        lp_type.write_unaligned(out_ty);
    }
    lpcb_data.write_unaligned(got);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegSetValueExU(
    h_key: HANDLE,
    lp_value_name: LPCWSTR,
    reserved: u32,
    dw_type: u32,
    lp_data: *const u8,
    cb_data: u32,
) -> u32 {
    if cb_data > 0 && !guest_readable_bytes(lp_data, cb_data as usize) {
        return err::ERROR_NOACCESS;
    }
    let name = match read_opt_wide_z_checked(lp_value_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut local = vec![0u8; cb_data as usize];
    if cb_data > 0 {
        std::ptr::copy_nonoverlapping(lp_data, local.as_mut_ptr(), cb_data as usize);
    }
    advapi32::RegSetValueExW(
        h_key,
        name.as_ref().map_or(null(), |v| v.as_ptr()),
        reserved,
        dw_type,
        if local.is_empty() { null() } else { local.as_ptr() },
        cb_data,
    )
}

pub unsafe extern "win64" fn RegEnumValueU(
    h_key: HANDLE,
    dw_index: u32,
    lp_value_name: LPWSTR,
    lpcch_value_name: *mut u32,
    lp_reserved: *mut u32,
    lp_type: *mut u32,
    lp_data: *mut u8,
    lpcb_data: *mut u32,
) -> u32 {
    if !lp_reserved.is_null()
        || lp_value_name.is_null()
        || lpcch_value_name.is_null()
        || (!lp_data.is_null() && lpcb_data.is_null())
    {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !guest_readable_val(lpcch_value_name) || !guest_writable_val(lpcch_value_name) {
        return err::ERROR_NOACCESS;
    }
    if !lp_type.is_null() && !guest_writable_val(lp_type) {
        return err::ERROR_NOACCESS;
    }
    if !lpcb_data.is_null() && !guest_writable_val(lpcb_data) {
        return err::ERROR_NOACCESS;
    }
    if !lp_data.is_null() && !guest_readable_val(lpcb_data) {
        return err::ERROR_NOACCESS;
    }

    let name_cap = lpcch_value_name.read_unaligned();
    let data_cap = if !lp_data.is_null() {
        lpcb_data.read_unaligned()
    } else {
        0
    };

    let mut local_name = vec![0u16; MAX_REG_VALUE_NAME_UNITS];
    let mut local_cch = local_name.len() as u32;
    let mut out_ty = 0u32;
    let mut need_data = 0u32;
    let rc = advapi32::RegEnumValueW(
        h_key,
        dw_index,
        local_name.as_mut_ptr(),
        &mut local_cch,
        null_mut(),
        &mut out_ty,
        null_mut(),
        &mut need_data,
    );
    if rc != err::ERROR_SUCCESS {
        return rc;
    }

    if name_cap <= local_cch {
        if name_cap > 0 && !guest_writable_bytes(lp_value_name.cast::<u8>(), 2) {
            return err::ERROR_NOACCESS;
        }
        return err::ERROR_MORE_DATA;
    }

    let name_bytes = (local_cch as usize + 1) * 2;
    if !guest_writable_bytes(lp_value_name.cast::<u8>(), name_bytes) {
        return err::ERROR_NOACCESS;
    }

    if !lp_data.is_null() {
        if data_cap < need_data {
            if data_cap > 0 && !guest_writable_bytes(lp_data, data_cap as usize) {
                return err::ERROR_NOACCESS;
            }
            std::ptr::copy_nonoverlapping(
                local_name.as_ptr().cast::<u8>(),
                lp_value_name.cast::<u8>(),
                name_bytes,
            );
            lpcch_value_name.write_unaligned(local_cch);
            if !lp_type.is_null() {
                lp_type.write_unaligned(out_ty);
            }
            lpcb_data.write_unaligned(need_data);
            return err::ERROR_MORE_DATA;
        }
        if !guest_writable_bytes(lp_data, need_data as usize) {
            return err::ERROR_NOACCESS;
        }

        let mut local_data = vec![0u8; need_data as usize];
        let mut got_data = need_data;
        if need_data > 0 {
            let mut local_cch2 = local_name.len() as u32;
            let rc2 = advapi32::RegEnumValueW(
                h_key,
                dw_index,
                local_name.as_mut_ptr(),
                &mut local_cch2,
                null_mut(),
                &mut out_ty,
                local_data.as_mut_ptr(),
                &mut got_data,
            );
            if rc2 == err::ERROR_MORE_DATA {
                if name_cap <= local_cch2 {
                    return err::ERROR_MORE_DATA;
                }
                let name_bytes2 = (local_cch2 as usize + 1) * 2;
                if !guest_writable_bytes(lp_value_name.cast::<u8>(), name_bytes2) {
                    return err::ERROR_NOACCESS;
                }
                std::ptr::copy_nonoverlapping(
                    local_name.as_ptr().cast::<u8>(),
                    lp_value_name.cast::<u8>(),
                    name_bytes2,
                );
                lpcch_value_name.write_unaligned(local_cch2);
                if !lp_type.is_null() {
                    lp_type.write_unaligned(out_ty);
                }
                lpcb_data.write_unaligned(got_data);
                return err::ERROR_MORE_DATA;
            }
            if rc2 != err::ERROR_SUCCESS {
                return rc2;
            }
            local_cch = local_cch2;
        }
        let name_bytes_final = (local_cch as usize + 1) * 2;
        if name_cap <= local_cch {
            return err::ERROR_MORE_DATA;
        }
        if !guest_writable_bytes(lp_value_name.cast::<u8>(), name_bytes_final)
            || !guest_writable_bytes(lp_data, got_data as usize)
        {
            return err::ERROR_NOACCESS;
        }
        std::ptr::copy_nonoverlapping(
            local_name.as_ptr().cast::<u8>(),
            lp_value_name.cast::<u8>(),
            name_bytes_final,
        );
        lpcch_value_name.write_unaligned(local_cch);
        if !lp_type.is_null() {
            lp_type.write_unaligned(out_ty);
        }
        if got_data > 0 {
            std::ptr::copy_nonoverlapping(local_data.as_ptr(), lp_data, got_data as usize);
        }
        lpcb_data.write_unaligned(got_data);
        return err::ERROR_SUCCESS;
    }

    std::ptr::copy_nonoverlapping(
        local_name.as_ptr().cast::<u8>(),
        lp_value_name.cast::<u8>(),
        name_bytes,
    );
    lpcch_value_name.write_unaligned(local_cch);
    if !lp_type.is_null() {
        lp_type.write_unaligned(out_ty);
    }
    if !lpcb_data.is_null() {
        lpcb_data.write_unaligned(need_data);
    }
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegQueryInfoKeyU(
    h_key: HANDLE,
    lp_class: LPWSTR,
    lpcch_class: *mut u32,
    lp_reserved: *mut u32,
    lpc_sub_keys: *mut u32,
    lpcb_max_sub_key_len: *mut u32,
    lpcb_max_class_len: *mut u32,
    lpc_values: *mut u32,
    lpcb_max_value_name_len: *mut u32,
    lpcb_max_value_len: *mut u32,
    lpcb_security_descriptor: *mut u32,
    lpft_last_write_time: *mut u64,
) -> u32 {
    if !lp_reserved.is_null() || (!lp_class.is_null() && lpcch_class.is_null()) {
        return err::ERROR_INVALID_PARAMETER;
    }
    for ptr in [
        lpcch_class,
        lpc_sub_keys,
        lpcb_max_sub_key_len,
        lpcb_max_class_len,
        lpc_values,
        lpcb_max_value_name_len,
        lpcb_max_value_len,
        lpcb_security_descriptor,
    ] {
        if !ptr.is_null() && !guest_writable_val(ptr) {
            return err::ERROR_NOACCESS;
        }
    }
    if !lp_class.is_null() && !guest_readable_val(lpcch_class) {
        return err::ERROR_NOACCESS;
    }
    if !lpft_last_write_time.is_null() && !guest_writable_val(lpft_last_write_time) {
        return err::ERROR_NOACCESS;
    }

    let mut class_len = 0u32;
    let mut sub_keys = 0u32;
    let mut max_sub_key = 0u32;
    let mut max_class = 0u32;
    let mut values = 0u32;
    let mut max_val_name = 0u32;
    let mut max_val_len = 0u32;
    let mut sec_desc = 0u32;
    let mut last_write = 0u64;

    let rc = advapi32::RegQueryInfoKeyW(
        h_key,
        null_mut(),
        &mut class_len,
        null_mut(),
        &mut sub_keys,
        &mut max_sub_key,
        &mut max_class,
        &mut values,
        &mut max_val_name,
        &mut max_val_len,
        &mut sec_desc,
        &mut last_write,
    );
    if rc != err::ERROR_SUCCESS {
        return rc;
    }

    let mut short = false;
    if !lp_class.is_null() {
        let cap = lpcch_class.read_unaligned();
        if cap <= class_len {
            if cap > 0 && !guest_writable_bytes(lp_class.cast::<u8>(), 2) {
                return err::ERROR_NOACCESS;
            }
            short = true;
        } else {
            let class_bytes = (class_len as usize + 1) * 2;
            if !guest_writable_bytes(lp_class.cast::<u8>(), class_bytes) {
                return err::ERROR_NOACCESS;
            }
            let mut local_class = vec![0u16; class_len as usize + 1];
            let mut local_cch = local_class.len() as u32;
            let rc2 = advapi32::RegQueryInfoKeyW(
                h_key,
                local_class.as_mut_ptr(),
                &mut local_cch,
                null_mut(),
                &mut sub_keys,
                &mut max_sub_key,
                &mut max_class,
                &mut values,
                &mut max_val_name,
                &mut max_val_len,
                &mut sec_desc,
                &mut last_write,
            );
            class_len = local_cch;
            if rc2 == err::ERROR_MORE_DATA {
                short = true;
            } else if rc2 != err::ERROR_SUCCESS {
                return rc2;
            } else if cap <= local_cch {
                short = true;
            } else {
                let copy_bytes = (local_cch as usize + 1) * 2;
                if !guest_writable_bytes(lp_class.cast::<u8>(), copy_bytes) {
                    return err::ERROR_NOACCESS;
                }
                std::ptr::copy_nonoverlapping(
                    local_class.as_ptr().cast::<u8>(),
                    lp_class.cast::<u8>(),
                    copy_bytes,
                );
            }
        }
    }

    for (dst, val) in [
        (lpcch_class, class_len),
        (lpc_sub_keys, sub_keys),
        (lpcb_max_sub_key_len, max_sub_key),
        (lpcb_max_class_len, max_class),
        (lpc_values, values),
        (lpcb_max_value_name_len, max_val_name),
        (lpcb_max_value_len, max_val_len),
        (lpcb_security_descriptor, sec_desc),
    ] {
        if !dst.is_null() {
            dst.write_unaligned(val);
        }
    }
    if !lpft_last_write_time.is_null() {
        lpft_last_write_time.write_unaligned(last_write);
    }
    if short {
        err::ERROR_MORE_DATA
    } else {
        err::ERROR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CryptAcquireContextW, CryptCreateHash, CryptDestroyHash, CryptDestroyKey, CryptExportKey,
        CryptGenKey, CryptGetDefaultProviderW, CryptHashData, CryptImportKey, CryptReleaseContext,
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey,
        RegQueryValueExW, RegSetValueExW,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::strings::to_wide_z;
    use crate::teb::last_error;

    const PROV_RSA_FULL: u32 = 1;
    const PROV_RSA_AES: u32 = 24;
    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CRYPT_USER_DEFAULT: u32 = 2;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    const CRYPT_NOHASHOID: u32 = 0x0000_0001;
    const AT_SIGNATURE: u32 = 2;
    const PUBLICKEYBLOB: u32 = 6;
    const CALG_SHA_256: u32 = 0x0000_800C;
    const NTE_BAD_FLAGS: u32 = 0x8009_0009;
    const NTE_BAD_PROVIDER: u32 = 0x8009_0013;
    const NTE_BAD_PROV_TYPE: u32 = 0x8009_0014;
    const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;

    const HKEY_CURRENT_USER: HANDLE = 0xFFFF_FFFF_8000_0001usize as HANDLE;
    const HKEY_CURRENT_USER_ZEXT: HANDLE = 0x0000_0000_8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_OPTION_VOLATILE: u32 = 1;
    const REG_CREATED_NEW_KEY: u32 = 1;
    const REG_OPENED_EXISTING_KEY: u32 = 2;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const REG_DWORD: u32 = 4;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const GUARD_STRIDE: usize = 0x4000;

    struct GuardWindow {
        base: *mut u8,
    }

    impl GuardWindow {
        unsafe fn new() -> Self {
            let base = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(base.add(GUARD_STRIDE).cast(), GUARD_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );
            Self { base }
        }

        unsafe fn boundary(&self) -> *mut u8 {
            self.base.add(GUARD_STRIDE)
        }
    }

    impl Drop for GuardWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.base.cast(), 0, MEM_RELEASE);
            }
        }
    }

    fn decode_wide_bytes(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn crypt_enum_and_set_provider_u_roundtrip_unaligned_and_guard_checked() {
        unsafe {
            // Enumerate all built-in providers and verify parity with CryptEnumProvidersW.
            let mut count = 0u32;
            let mut saw_rsa_aes = false;
            loop {
                let mut pt_u_raw = [0xAAu8; 6];
                let mut cb_u_raw = [0xBBu8; 6];
                let pt_u = pt_u_raw.as_mut_ptr().add(1).cast::<u32>();
                let cb_u = cb_u_raw.as_mut_ptr().add(1).cast::<u32>();
                let ok_u = CryptEnumProvidersU(count, null(), 0, pt_u, null_mut(), cb_u);

                let mut pt_w = 0u32;
                let mut cb_w = 0u32;
                let ok_w = cryptsp::CryptEnumProvidersW(count, null(), 0, &mut pt_w, null_mut(), &mut cb_w);
                assert_eq!(ok_u, ok_w);
                if ok_u == FALSE {
                    assert_eq!(last_error(), err::ERROR_NO_MORE_ITEMS);
                    break;
                }
                assert_eq!(pt_u.read_unaligned(), pt_w);
                assert_eq!(cb_u.read_unaligned(), cb_w);
                assert_eq!(pt_u_raw[0], 0xAA);
                assert_eq!(pt_u_raw[5], 0xAA);
                assert_eq!(cb_u_raw[0], 0xBB);
                assert_eq!(cb_u_raw[5], 0xBB);

                // Short buffer returns ERROR_MORE_DATA with exact required byte count.
                let mut small_cb = 2u32;
                let mut small_buf = [0x5Au8; 8];
                assert_eq!(
                    CryptEnumProvidersU(
                        count,
                        null(),
                        0,
                        pt_u,
                        small_buf.as_mut_ptr().add(1).cast(),
                        &mut small_cb
                    ),
                    FALSE
                );
                assert_eq!(last_error(), err::ERROR_MORE_DATA);
                assert_eq!(small_cb, cb_w);

                // Full unaligned buffer copy matches CryptEnumProvidersW byte-for-byte.
                let mut name_raw = vec![0xCCu8; cb_w as usize + 2];
                let mut out_cb = cb_w;
                assert_eq!(
                    CryptEnumProvidersU(
                        count,
                        null(),
                        0,
                        pt_u,
                        name_raw.as_mut_ptr().add(1).cast(),
                        &mut out_cb
                    ),
                    TRUE
                );
                assert_eq!(out_cb, cb_w);
                assert_eq!(name_raw[0], 0xCC);
                assert_eq!(name_raw[cb_w as usize + 1], 0xCC);

                let mut ref_w = vec![0u16; cb_w as usize / 2];
                let mut ref_cb = cb_w;
                assert_eq!(
                    cryptsp::CryptEnumProvidersW(count, null(), 0, &mut pt_w, ref_w.as_mut_ptr(), &mut ref_cb),
                    TRUE
                );
                let name_str = decode_wide_bytes(&name_raw[1..1 + cb_w as usize]);
                let ref_str = String::from_utf16_lossy(&ref_w[..ref_w.len() - 1]);
                assert_eq!(name_str, ref_str);
                if pt_w == PROV_RSA_AES {
                    saw_rsa_aes = true;
                }
                count += 1;
            }
            assert!(count >= 4 && saw_rsa_aes);

            // Invalid flags and reserved pointer.
            let mut pt = 0u32;
            let mut cb = 0u32;
            let reserved_dummy = 0u32;
            assert_eq!(CryptEnumProvidersU(0, &reserved_dummy, 0, &mut pt, null_mut(), &mut cb), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CryptEnumProvidersU(0, null(), 1, &mut pt, null_mut(), &mut cb), FALSE);
            assert_eq!(last_error(), NTE_BAD_FLAGS);

            // Save, mutate via CryptSetProviderU (unaligned LPCWSTR), verify, and restore default.
            let mut orig_cb = 0u32;
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_FULL, null(), CRYPT_USER_DEFAULT, null_mut(), &mut orig_cb),
                TRUE
            );
            let mut orig_w = vec![0u16; (orig_cb as usize / 2).max(1)];
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_FULL, null(), CRYPT_USER_DEFAULT, orig_w.as_mut_ptr(), &mut orig_cb),
                TRUE
            );

            let enhanced = to_wide_z("Microsoft Enhanced Cryptographic Provider v1.0");
            let mut enhanced_unaligned = vec![0x77u8; enhanced.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                enhanced.as_ptr().cast::<u8>(),
                enhanced_unaligned.as_mut_ptr().add(1),
                enhanced.len() * 2,
            );
            assert_eq!(
                CryptSetProviderU(enhanced_unaligned.as_ptr().add(1).cast(), PROV_RSA_FULL),
                TRUE
            );

            let mut cur_cb = 0u32;
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_FULL, null(), CRYPT_USER_DEFAULT, null_mut(), &mut cur_cb),
                TRUE
            );
            let mut cur_w = vec![0u16; cur_cb as usize / 2];
            assert_eq!(
                CryptGetDefaultProviderW(PROV_RSA_FULL, null(), CRYPT_USER_DEFAULT, cur_w.as_mut_ptr(), &mut cur_cb),
                TRUE
            );
            assert_eq!(
                String::from_utf16_lossy(&cur_w[..cur_w.len() - 1]),
                "Microsoft Enhanced Cryptographic Provider v1.0"
            );

            // Negative CryptSetProviderU paths.
            assert_eq!(CryptSetProviderU(null(), PROV_RSA_FULL), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let bogus = to_wide_z("Nonexistent Provider");
            assert_eq!(CryptSetProviderU(bogus.as_ptr(), PROV_RSA_FULL), FALSE);
            assert_eq!(last_error(), NTE_BAD_PROVIDER);
            assert_eq!(CryptSetProviderU(enhanced.as_ptr(), 1000), FALSE);
            assert_eq!(last_error(), NTE_BAD_PROV_TYPE);

            // Restore original user default.
            assert_eq!(CryptSetProviderU(orig_w.as_ptr(), PROV_RSA_FULL), TRUE);

            // Guard page checks (0x4000 stride).
            let gw = GuardWindow::new();
            let bnd = gw.boundary();
            let mut out_cb = 256u32;
            assert_eq!(
                CryptEnumProvidersU(0, null(), 0, bnd.sub(2).cast(), null_mut(), &mut out_cb),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                CryptEnumProvidersU(0, null(), 0, &mut pt, bnd.sub(4).cast(), &mut out_cb),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            // Unterminated wide string right before PAGE_NOACCESS.
            std::ptr::write_bytes(bnd.sub(4), b'A', 4);
            assert_eq!(CryptSetProviderU(bnd.sub(4).cast(), PROV_RSA_FULL), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn crypt_sign_hash_u_and_verify_signature_u_roundtrip_and_guard_checked() {
        unsafe {
            let mut hprov = 0usize;
            assert_eq!(
                CryptAcquireContextW(&mut hprov, null(), null(), PROV_RSA_AES, CRYPT_VERIFYCONTEXT),
                TRUE
            );
            let mut hkey = 0usize;
            assert_eq!(
                CryptGenKey(hprov, AT_SIGNATURE, (1024 << 16) | CRYPT_EXPORTABLE, &mut hkey),
                TRUE
            );

            // Export and re-import PUBLICKEYBLOB to verify with a separate public key handle.
            let mut pub_len = 0u32;
            assert_eq!(CryptExportKey(hkey, 0, PUBLICKEYBLOB, 0, null_mut(), &mut pub_len), TRUE);
            let mut pub_blob = vec![0u8; pub_len as usize];
            assert_eq!(
                CryptExportKey(hkey, 0, PUBLICKEYBLOB, 0, pub_blob.as_mut_ptr(), &mut pub_len),
                TRUE
            );
            let mut hpub = 0usize;
            assert_eq!(CryptImportKey(hprov, pub_blob.as_ptr(), pub_len, 0, 0, &mut hpub), TRUE);

            let mut hhash = 0usize;
            assert_eq!(CryptCreateHash(hprov, CALG_SHA_256, 0, 0, &mut hhash), TRUE);
            let msg = b"capi102 sign and verify roundtrip";
            assert_eq!(CryptHashData(hhash, msg.as_ptr(), msg.len() as u32, 0), TRUE);

            // Size query via unaligned pdwSigLen.
            let mut slen_raw = [0x33u8; 6];
            let slen_ptr = slen_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                CryptSignHashU(hhash, AT_SIGNATURE, null(), 0, null_mut(), slen_ptr),
                TRUE
            );
            let sig_len = slen_ptr.read_unaligned();
            assert_eq!(sig_len, 128);
            assert_eq!(slen_raw[0], 0x33);
            assert_eq!(slen_raw[5], 0x33);

            // Short buffer -> ERROR_MORE_DATA.
            let mut short_len = 16u32;
            let mut short_buf = [0x44u8; 16];
            assert_eq!(
                CryptSignHashU(hhash, AT_SIGNATURE, null(), 0, short_buf.as_mut_ptr(), &mut short_len),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_MORE_DATA);
            assert_eq!(short_len, 128);

            // Sign into unaligned buffer with a non-null wide sDescription.
            let desc = to_wide_z("capi102 test signature");
            let mut sig_raw = vec![0x55u8; sig_len as usize + 2];
            let mut out_len = sig_len;
            assert_eq!(
                CryptSignHashU(
                    hhash,
                    AT_SIGNATURE,
                    desc.as_ptr(),
                    0,
                    sig_raw.as_mut_ptr().add(1),
                    &mut out_len
                ),
                TRUE
            );
            assert_eq!(out_len, sig_len);
            assert_eq!(sig_raw[0], 0x55);
            assert_eq!(sig_raw[sig_len as usize + 1], 0x55);

            // Verify via CryptVerifySignatureU on unaligned signature buffer.
            assert_eq!(
                CryptVerifySignatureU(
                    hhash,
                    sig_raw.as_ptr().add(1),
                    out_len,
                    hpub,
                    desc.as_ptr(),
                    0
                ),
                TRUE
            );

            // Flipping one bit must fail with NTE_BAD_SIGNATURE.
            sig_raw[1] ^= 0x01;
            assert_eq!(
                CryptVerifySignatureU(hhash, sig_raw.as_ptr().add(1), out_len, hpub, null(), 0),
                FALSE
            );
            assert_eq!(last_error(), NTE_BAD_SIGNATURE);

            // CRYPT_NOHASHOID round-trip.
            let mut nooid_sig = vec![0u8; sig_len as usize];
            let mut nooid_len = sig_len;
            assert_eq!(
                CryptSignHashU(
                    hhash,
                    AT_SIGNATURE,
                    null(),
                    CRYPT_NOHASHOID,
                    nooid_sig.as_mut_ptr(),
                    &mut nooid_len
                ),
                TRUE
            );
            assert_eq!(
                CryptVerifySignatureU(hhash, nooid_sig.as_ptr(), nooid_len, hpub, null(), CRYPT_NOHASHOID),
                TRUE
            );

            // Guard page checks.
            let gw = GuardWindow::new();
            let bnd = gw.boundary();
            let mut g_len = sig_len;
            assert_eq!(
                CryptSignHashU(hhash, AT_SIGNATURE, null(), 0, bnd.sub(8), &mut g_len),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                CryptSignHashU(hhash, AT_SIGNATURE, null(), 0, null_mut(), bnd.sub(2).cast()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                CryptVerifySignatureU(hhash, bnd.sub(8), sig_len, hpub, null(), 0),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            std::ptr::write_bytes(bnd.sub(4), b'D', 4);
            assert_eq!(
                CryptVerifySignatureU(
                    hhash,
                    nooid_sig.as_ptr(),
                    nooid_len,
                    hpub,
                    bnd.sub(4).cast(),
                    CRYPT_NOHASHOID
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(CryptDestroyHash(hhash), TRUE);
            assert_eq!(CryptDestroyKey(hpub), TRUE);
            assert_eq!(CryptDestroyKey(hkey), TRUE);
            assert_eq!(CryptReleaseContext(hprov, 0), TRUE);
        }
    }

    #[test]
    fn reg_u_and_hkcu_u_full_lifecycle_override_bypass_and_guard_checked() {
        unsafe {
            // Keep the volatile subtree directly under pre-seeded non-volatile
            // `HKCU\Software` so intermediate shared parents (such as
            // `Software\PortFactoryTest`) are never created volatile.
            let root_path = to_wide_z(r"Software\PortFactoryTestCapi102Unit");
            let sub_path = to_wide_z(r"Software\PortFactoryTestCapi102Unit\Leaf");
            let class_w = to_wide_z("CapiClass");
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, root_path.as_ptr());

            // 1. RegCreateKeyExU with unaligned outputs & class, then reopen.
            let mut h_raw = [0x11u8; size_of::<HANDLE>() + 2];
            let mut d_raw = [0x22u8; 6];
            let h_ptr = h_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let d_ptr = d_raw.as_mut_ptr().add(1).cast::<u32>();
            let mut class_mut = class_w.clone();
            assert_eq!(
                RegCreateKeyExU(
                    HKEY_CURRENT_USER,
                    sub_path.as_ptr(),
                    0,
                    class_mut.as_mut_ptr(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    h_ptr,
                    d_ptr
                ),
                err::ERROR_SUCCESS
            );
            let h_leaf = h_ptr.read_unaligned();
            assert!(!h_leaf.is_null());
            assert_eq!(d_ptr.read_unaligned(), REG_CREATED_NEW_KEY);
            assert_eq!(h_raw[0], 0x11);
            assert_eq!(d_raw[0], 0x22);

            let mut h_reopen: HANDLE = null_mut();
            let mut disp2 = 0u32;
            assert_eq!(
                RegCreateKeyExU(
                    HKEY_CURRENT_USER,
                    sub_path.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_reopen,
                    &mut disp2
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(disp2, REG_OPENED_EXISTING_KEY);
            assert_eq!(RegCloseKey(h_reopen), err::ERROR_SUCCESS);

            // 2. RegSetValueExU + RegQueryValueExU (DWORD, SZ, BINARY) with unaligned buffers.
            let v_dw = to_wide_z("AlphaDword");
            let mut dw_in = [0x99u8; 6];
            dw_in[1..5].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            assert_eq!(
                RegSetValueExU(h_leaf, v_dw.as_ptr(), 0, REG_DWORD, dw_in.as_ptr().add(1), 4),
                err::ERROR_SUCCESS
            );

            let v_sz = to_wide_z("BetaText");
            let sz_val = to_wide_z("hello-capi102");
            assert_eq!(
                RegSetValueExU(
                    h_leaf,
                    v_sz.as_ptr(),
                    0,
                    REG_SZ,
                    sz_val.as_ptr().cast::<u8>(),
                    (sz_val.len() * 2) as u32
                ),
                err::ERROR_SUCCESS
            );

            let v_bin = to_wide_z("GammaBin");
            let bin_val = [0xDEu8, 0xAD, 0xBE, 0xEF, 0x42];
            assert_eq!(
                RegSetValueExU(h_leaf, v_bin.as_ptr(), 0, REG_BINARY, bin_val.as_ptr(), bin_val.len() as u32),
                err::ERROR_SUCCESS
            );

            // Open via RegOpenKeyExU and query via RegQueryValueExU.
            let mut h_open: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExU(HKEY_CURRENT_USER, sub_path.as_ptr(), 0, KEY_READ, &mut h_open),
                err::ERROR_SUCCESS
            );

            let mut ty_raw = [0x44u8; 6];
            let mut cb_raw = [0x55u8; 6];
            let ty_ptr = ty_raw.as_mut_ptr().add(1).cast::<u32>();
            let cb_ptr = cb_raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                RegQueryValueExU(h_open, v_sz.as_ptr(), null_mut(), ty_ptr, null_mut(), cb_ptr),
                err::ERROR_SUCCESS
            );
            assert_eq!(ty_ptr.read_unaligned(), REG_SZ);
            let need_sz = cb_ptr.read_unaligned();
            assert_eq!(need_sz, (sz_val.len() * 2) as u32);

            // Short buffer -> ERROR_MORE_DATA.
            let mut short_cb = 4u32;
            let mut short_out = [0u8; 4];
            assert_eq!(
                RegQueryValueExU(h_open, v_sz.as_ptr(), null_mut(), ty_ptr, short_out.as_mut_ptr(), &mut short_cb),
                err::ERROR_MORE_DATA
            );
            assert_eq!(short_cb, need_sz);

            // Unaligned full read.
            let mut sz_out = vec![0x77u8; need_sz as usize + 2];
            cb_ptr.write_unaligned(need_sz);
            assert_eq!(
                RegQueryValueExU(h_open, v_sz.as_ptr(), null_mut(), ty_ptr, sz_out.as_mut_ptr().add(1), cb_ptr),
                err::ERROR_SUCCESS
            );
            assert_eq!(decode_wide_bytes(&sz_out[1..1 + need_sz as usize]), "hello-capi102");

            // 3. RegQueryInfoKeyU (class + value counts + unaligned outputs).
            let mut cls_raw = vec![0x66u8; 64];
            let mut cch_cls = 30u32;
            let mut n_sub = 99u32;
            let mut n_vals = 0u32;
            let mut max_vn = 0u32;
            let mut max_vl = 0u32;
            let mut ft_raw = [0x88u8; 10];
            assert_eq!(
                RegQueryInfoKeyU(
                    h_open,
                    cls_raw.as_mut_ptr().add(1).cast(),
                    &mut cch_cls,
                    null_mut(),
                    &mut n_sub,
                    null_mut(),
                    null_mut(),
                    &mut n_vals,
                    &mut max_vn,
                    &mut max_vl,
                    null_mut(),
                    ft_raw.as_mut_ptr().add(1).cast()
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(decode_wide_bytes(&cls_raw[1..1 + (cch_cls as usize + 1) * 2]), "CapiClass");
            assert_eq!(n_sub, 0);
            assert_eq!(n_vals, 3);
            assert_eq!(max_vn, "AlphaDword".len() as u32);
            assert_eq!(max_vl, need_sz);

            // Short class buffer -> ERROR_MORE_DATA with updated count.
            let mut short_cls_cch = 2u32;
            let mut short_cls_buf = [0u16; 2];
            assert_eq!(
                RegQueryInfoKeyU(
                    h_open,
                    short_cls_buf.as_mut_ptr(),
                    &mut short_cls_cch,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                err::ERROR_MORE_DATA
            );
            assert_eq!(short_cls_cch, "CapiClass".len() as u32);

            // 4. RegEnumValueU across all 3 values + ERROR_MORE_DATA + ERROR_NO_MORE_ITEMS.
            let mut seen = Vec::new();
            let mut idx = 0u32;
            loop {
                let mut vn_raw = vec![0xAAu8; 66];
                let mut vn_cch = 32u32;
                let mut v_ty = 0u32;
                let mut vd_raw = vec![0xBBu8; 66];
                let mut vd_cb = 64u32;
                let rc = RegEnumValueU(
                    h_open,
                    idx,
                    vn_raw.as_mut_ptr().add(1).cast(),
                    &mut vn_cch,
                    null_mut(),
                    &mut v_ty,
                    vd_raw.as_mut_ptr().add(1),
                    &mut vd_cb,
                );
                if rc == err::ERROR_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(rc, err::ERROR_SUCCESS);
                let nm = decode_wide_bytes(&vn_raw[1..1 + (vn_cch as usize + 1) * 2]);
                seen.push((nm, v_ty, vd_cb));
                idx += 1;
            }
            assert_eq!(seen.len(), 3);

            // RegEnumValueU short name buffer and short data buffer -> ERROR_MORE_DATA.
            let mut tiny_name = [0u16; 2];
            let mut tiny_cch = 2u32;
            assert_eq!(
                RegEnumValueU(
                    h_open,
                    0,
                    tiny_name.as_mut_ptr(),
                    &mut tiny_cch,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                err::ERROR_MORE_DATA
            );
            let mut ok_name = [0u16; 32];
            let mut ok_cch = 32u32;
            let mut tiny_data = [0u8; 1];
            let mut tiny_cb = 1u32;
            assert_eq!(
                RegEnumValueU(
                    h_open,
                    0,
                    ok_name.as_mut_ptr(),
                    &mut ok_cch,
                    null_mut(),
                    null_mut(),
                    tiny_data.as_mut_ptr(),
                    &mut tiny_cb
                ),
                err::ERROR_MORE_DATA
            );
            assert!(tiny_cb >= 4);

            // Guard-page check on RegEnumValueU before closing h_open.
            {
                let gw_ev = GuardWindow::new();
                let bnd_ev = gw_ev.boundary();
                let mut g_cch = 32u32;
                assert_eq!(
                    RegEnumValueU(
                        h_open,
                        0,
                        bnd_ev.sub(4).cast(),
                        &mut g_cch,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    err::ERROR_NOACCESS
                );
            }

            // 5. RegDeleteValueU removes value and returns ERROR_FILE_NOT_FOUND on repeat.
            assert_eq!(RegDeleteValueU(h_leaf, v_bin.as_ptr()), err::ERROR_SUCCESS);
            assert_eq!(RegDeleteValueU(h_leaf, v_bin.as_ptr()), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                RegQueryValueExU(h_open, v_bin.as_ptr(), null_mut(), null_mut(), null_mut(), null_mut()),
                err::ERROR_FILE_NOT_FOUND
            );
            assert_eq!(RegCloseKey(h_open), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(h_leaf), err::ERROR_SUCCESS);

            // 6. RegCreateHKCUKeyExU & RegOpenHKCUKeyExU vs RegOverridePredefKey(HKCU, override):
            //    Regular Reg*KeyExU follows the HKCU override; Reg*HKCUKeyExU bypasses it via
            //    RegOpenCurrentUser to access the true current-user HKCU hive.
            let ov_path = to_wide_z(r"Software\PortFactoryTestCapi102Unit\OverrideRoot");
            let mut h_ov: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    ov_path.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_ov,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            let marker = to_wide_z("Origin");
            let real_sub = to_wide_z(r"Software\PortFactoryTestCapi102Unit\RealHkcuLeaf");
            let ov_sub = to_wide_z(r"Software\PortFactoryTestCapi102Unit\OverrideLeaf");

            struct HkcuOverrideGuard(bool);
            impl Drop for HkcuOverrideGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe {
                            let _ = RegOverridePredefKey(HKEY_CURRENT_USER, null_mut());
                        }
                    }
                }
            }
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, h_ov), err::ERROR_SUCCESS);
            let mut ov_guard = HkcuOverrideGuard(true);

            let mut h_real: HANDLE = null_mut();
            let rc_real_create = RegCreateHKCUKeyExU(
                HKEY_CURRENT_USER_ZEXT,
                real_sub.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h_real,
                null_mut(),
            );
            let mut h_ovr: HANDLE = null_mut();
            let rc_ovr_create = RegCreateKeyExU(
                HKEY_CURRENT_USER,
                ov_sub.as_ptr(),
                0,
                null_mut(),
                REG_OPTION_VOLATILE,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h_ovr,
                null_mut(),
            );
            if rc_real_create == err::ERROR_SUCCESS {
                let val_real = 0x1111_2222u32.to_le_bytes();
                assert_eq!(
                    RegSetValueExW(h_real, marker.as_ptr(), 0, REG_DWORD, val_real.as_ptr(), 4),
                    err::ERROR_SUCCESS
                );
                assert_eq!(RegCloseKey(h_real), err::ERROR_SUCCESS);
            }
            if rc_ovr_create == err::ERROR_SUCCESS {
                let val_ovr = 0x3333_4444u32.to_le_bytes();
                assert_eq!(
                    RegSetValueExW(h_ovr, marker.as_ptr(), 0, REG_DWORD, val_ovr.as_ptr(), 4),
                    err::ERROR_SUCCESS
                );
                assert_eq!(RegCloseKey(h_ovr), err::ERROR_SUCCESS);
            }

            // While override is active:
            // - RegOpenHKCUKeyExU finds real_sub (not ov_sub).
            // - RegOpenKeyExU finds ov_sub (not real_sub).
            let mut h_chk: HANDLE = null_mut();
            let rc_open_hkcu_real = RegOpenHKCUKeyExU(HKEY_CURRENT_USER, real_sub.as_ptr(), 0, KEY_READ, &mut h_chk);
            let mut read_val = 0u32;
            let mut read_cb = 4u32;
            if rc_open_hkcu_real == err::ERROR_SUCCESS {
                assert_eq!(
                    RegQueryValueExW(h_chk, marker.as_ptr(), null_mut(), null_mut(), (&mut read_val as *mut u32).cast(), &mut read_cb),
                    err::ERROR_SUCCESS
                );
                assert_eq!(RegCloseKey(h_chk), err::ERROR_SUCCESS);
            }
            let mut h_miss: HANDLE = null_mut();
            let rc_open_hkcu_ov = RegOpenHKCUKeyExU(HKEY_CURRENT_USER, ov_sub.as_ptr(), 0, KEY_READ, &mut h_miss);
            let rc_open_reg_real = RegOpenKeyExU(HKEY_CURRENT_USER, real_sub.as_ptr(), 0, KEY_READ, &mut h_miss);

            // Always restore override before asserting so global state stays clean.
            ov_guard.0 = false;
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, null_mut()), err::ERROR_SUCCESS);
            assert_eq!(rc_real_create, err::ERROR_SUCCESS);
            assert_eq!(rc_ovr_create, err::ERROR_SUCCESS);
            assert_eq!(rc_open_hkcu_real, err::ERROR_SUCCESS);
            assert_eq!(read_val, 0x1111_2222);
            assert_eq!(rc_open_hkcu_ov, err::ERROR_FILE_NOT_FOUND);
            assert_eq!(rc_open_reg_real, err::ERROR_FILE_NOT_FOUND);

            // Non-HKCU open handle passthrough on RegCreateHKCUKeyExU / RegOpenHKCUKeyExU.
            let child_name = to_wide_z("NonHkcuChild");
            let mut h_child: HANDLE = null_mut();
            assert_eq!(
                RegCreateHKCUKeyExU(
                    h_ov,
                    child_name.as_ptr(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_child,
                    null_mut()
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(h_child), err::ERROR_SUCCESS);
            let mut h_child_open: HANDLE = null_mut();
            assert_eq!(
                RegOpenHKCUKeyExU(h_ov, child_name.as_ptr(), 0, KEY_READ, &mut h_child_open),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(h_child_open), err::ERROR_SUCCESS);

            // 7. Guard page checks (0x4000 stride).
            let gw = GuardWindow::new();
            let bnd = gw.boundary();
            std::ptr::write_bytes(bnd.sub(4), b'K', 4);
            let mut h_dummy: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExU(
                    HKEY_CURRENT_USER,
                    bnd.sub(4).cast(),
                    0,
                    null_mut(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_dummy,
                    null_mut()
                ),
                err::ERROR_NOACCESS
            );
            assert_eq!(
                RegOpenHKCUKeyExU(HKEY_CURRENT_USER, sub_path.as_ptr(), 0, KEY_READ, bnd.sub(4).cast()),
                err::ERROR_NOACCESS
            );
            assert_eq!(
                RegSetValueExU(h_ov, v_dw.as_ptr(), 0, REG_BINARY, bnd.sub(2), 16),
                err::ERROR_NOACCESS
            );
            assert_eq!(RegDeleteValueU(h_ov, bnd.sub(4).cast()), err::ERROR_NOACCESS);
            let mut g_cb = 16u32;
            assert_eq!(
                RegQueryValueExU(h_ov, bnd.sub(4).cast(), null_mut(), null_mut(), null_mut(), &mut g_cb),
                err::ERROR_NOACCESS
            );
            assert_eq!(
                RegQueryInfoKeyU(
                    h_ov,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    bnd.sub(2).cast(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                err::ERROR_NOACCESS
            );

            assert_eq!(RegCloseKey(h_ov), err::ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeW(HKEY_CURRENT_USER, root_path.as_ptr()), err::ERROR_SUCCESS);
        }
    }
}
