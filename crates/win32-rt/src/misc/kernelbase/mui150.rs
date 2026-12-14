//! Guest-local `kernelbase.dll` MUI redirected-string cache notification export
//! replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - `NotifyRedirectedStringChange`
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p`, `-d --no-show-raw-insn --print-imm-hex`,
//! PE `.rdata` string inspection, and PDB CodeView `S_PUB32` inspection against:
//! - Microsoft Windows 7 SP1 x64 `kernelbase.dll` (`6.1.7601.17514`, MSDL key
//!   `4CE7C78C6b000`, SHA-256
//!   `21aa4779fc21e762178517268c95467238c92851ad9160bffc36b2379c58337f`, PDB
//!   `kernelbase.pdb` `FF31C2F3216C4621A7F009584AC0D68F2` SHA-256
//!   `77d48cad94497a2d61bb2db32fa0945870f7682367da9b79c6313d9a770e9cfb`), and
//! - Retail Windows 11 x64 `kernelbase.dll` (`10.0.26100.863`, MSDL key
//!   `6BAD3CA639f000`, SHA-256
//!   `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`, PDB
//!   `kernelbase.pdb` `9C34960198865A83EA45CF820FF6F7AD1` SHA-256
//!   `c7af2a60be68d8feb399e815509cec4b88c46966e3db215c524f4e72a012fa1e`):
//!
//! - `NotifyRedirectedStringChange` (Win7 ord `#451` RVA `0x418b0`; Win11 ord
//!   `#1124` RVA `0xe7030`):
//!   `BOOL WINAPI NotifyRedirectedStringChange(DWORD dwFlags)`.
//!   - Rejects invalid flags outside `{0, 1, 2, 4}` (`0`/`1`/`2` on Win7+Win11;
//!     additive `4` for `ImmutableMuiCache` on Win10/11) with
//!     `SetLastError(ERROR_INVALID_PARAMETER)` and returns `FALSE`.
//!   - Calls `_LoadGlobalCacheGeneration` (Win7 RVA `0x1c340`; Win11 RVA
//!     `0xe7160`) to open
//!     `\Registry\Machine\SYSTEM\CurrentControlSet\Control\MUI\StringCacheSettings`
//!     with `KEY_QUERY_VALUE` and query `REG_DWORD` `StringCacheGeneration`
//!     (`KeyValueFullInformation`, `0x214`-byte buffer). Missing/non-DWORD values
//!     fail with `STATUS_REGISTRY_CORRUPT` (`0xC000014C` ->
//!     `ERROR_REGISTRY_CORRUPT` = `1015`).
//!   - For `dwFlags == 0` or `1`: increments the generation (`gen.wrapping_add(1)`),
//!     writes `REG_DWORD` `StringCacheGeneration` via `_SetGlobalCacheGeneration`
//!     (Win7 RVA `0x2e610`; Win11 RVA `0xe72ec`), and calls
//!     `_RefreshCacheForUser` (Win7 RVA `0x40920`; Win11 RVA `0x55514`) on
//!     `HKCU\Software\Classes\Local Settings\MuiCache` with target subkey
//!     `"%x"` (lowercase hex of the new generation).
//!   - For `dwFlags == 2`: preserves `StringCacheGeneration` and calls
//!     `_RefreshCacheForUser` on `HKCU\Software\Classes\Local Settings\MuiCache`
//!     with target subkey `"%x"` of the current generation.
//!   - For `dwFlags == 4` (Win10/11): preserves `StringCacheGeneration` and calls
//!     `_RefreshCacheForUser` on
//!     `HKCU\Software\Classes\Local Settings\ImmutableMuiCache` with target
//!     subkey `Strings`.
//!   - `_RefreshCacheForUser` enumerates immediate children and grandchildren of
//!     the user cache root (`NtEnumerateKey` `KeyBasicInformation`, `0x104`-byte
//!     buffer, skipping overlong `>= 0x102`-byte records), deletes empty
//!     grandchildren and children via `NtDeleteKey` (2 levels deep, never hanging
//!     on deeper subtrees), and creates the target subkey with `KEY_WRITE` via
//!     `NtCreateKey`.
//!   - Sets `LastError` to the resulting Win32 error code (including
//!     `ERROR_SUCCESS` = `0` on success, matching Win7 `0x41926` and Win11
//!     `0xe70da`) and returns `TRUE` iff `err == 0`.
//!
//! # Excluded remaining non-calendar local NLS candidates (verified ineligible)
//! Verified against the same Win7 SP1 x64 and Win11 `10.0.26100.863` x64 binaries:
//! - `GetStringTableEntry` (Win7 `#299` RVA `0x3da20`; Win11 `#800` RVA `0x9e650`):
//!   conflicting resource schemas and missing resource DLL — Win7 reads `RT_STRING`
//!   from `kernelbase.dll`'s own module handle (`0x60698`), special-cases
//!   `id == 0x60e7`, and splits on `'$'` (`0x24`); Win11 loads `winnlsres.dll`
//!   (`LOAD_LIBRARY_AS_DATAFILE`), binary-searches private `RT_RCDATA` `#1`/`#2`
//!   index tables, and reads `RT_STRING` directly without `'$'` splitting.
//!   Neither `winnlsres.dll` nor Windows' copyrighted NLS string resources exist
//!   in builtins.
//! - `GetFallbackDisplayName` (Win7 `#224` RVA `0x36e80`; Win11 `#590` RVA
//!   `0xc2600`): dereferences `LOC_HASH` at conflicting build-specific offsets
//!   (`+0x20` on Win7 vs `+0x28` on Win11) plus `+0x30` (`locale.nls` string
//!   pool), incompatible with `kernel32::string::internal::NlsValidateLocale`'s
//!   flat `0x148`-byte Wine `NLS_LOCALE_DATA` record.
//! - `GetUserInfo` (Win7 `#333` RVA `0x10840`; Win11 `#878` RVA `0x13e0a0` ->
//!   `GetUserOverrideString` RVA `0x54610`): conflicting x64 ABI arity (4 params
//!   on Win7 vs 5 params on Win11, reading `[rsp+0x60]`) plus build-private byte
//!   offsets into `NLS_USER_INFO` (`0x5e4` bytes on Win7 vs `0x640+` on Win11)
//!   and `LOC_HASH` pointer identity (`*(cache + 0x10)`).
//! - `GetUserInfoWord` (Win7 `#334` RVA `0xcd40`; Win11 `#879` RVA `0x13e0d0` ->
//!   `GetUserOverrideWord` RVA `0x50af0`): takes build-private `NLS_USER_INFO`
//!   byte offsets plus `LOC_HASH` pointer identity.
//! - `GetLocaleInfoHelper` (Win7 `#248` RVA `0x4f20`; Win11 `#641` RVA `0x1c150`):
//!   dereferences `LOC_HASH` (`+0x00` LCID, `+0x20` Win7 vs `+0x28..+0x40` Win11)
//!   and `locale.nls` pools; incompatible with `NlsValidateLocale`'s Wine layout.
//! - `GetNamedLocaleHashNode` (Win7 `#264` RVA `0x61c0`; Win11 `#668` RVA
//!   `0x1b7d0`): returns a raw `PLOC_HASH` with conflicting Win7 (`+0x18` name,
//!   `+0x20` data) vs Win11 (`+0x20` name, `+0x28` data) layouts that must share
//!   token identity with `NlsValidateLocale`.
//! - Calendar variants (`GetCalendar`, `GetEraNameCountedString`,
//!   `GetPtrCalData`, `GetPtrCalDataArray`) are separately excluded.
//!
//! All registry state stays strictly guest-local; zero host registry or system
//! state is accessed or mutated.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use crate::advapi32;
use crate::ntdll::{self, STATUS_NO_MORE_ENTRIES, STATUS_SUCCESS, UNICODE_STRING};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, NTSTATUS, TRUE};

const KEY_QUERY_VALUE: u32 = 0x0000_0001;
const KEY_SET_VALUE: u32 = 0x0000_0002;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_ALL_ACCESS: u32 = 0x000f_003f;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;

const REG_DWORD: u32 = 4;
const KEY_BASIC_INFORMATION: u32 = 0;
const KEY_VALUE_FULL_INFORMATION: u32 = 1;

const STATUS_REGISTRY_CORRUPT: NTSTATUS = 0xc000_014cu32 as i32;
const ERROR_REGISTRY_CORRUPT: u32 = 1015;

const VALUE_INFO_BUF_BYTES: usize = 0x214;
const KEY_ENUM_BUF_BYTES: usize = 0x104;
const KEY_ENUM_MAX_RESULT_LEN: u32 = 0x102;
const MAX_CLEANUP_STEPS: usize = 4096;

const STRING_CACHE_SETTINGS_NT_PATH: &str =
    r"\Registry\Machine\SYSTEM\CurrentControlSet\Control\MUI\StringCacheSettings";
const STRING_CACHE_GENERATION_VALUE: &str = "StringCacheGeneration";
const MUI_CACHE_SUBKEY: &str = r"Software\Classes\Local Settings\MuiCache";
const IMMUTABLE_MUI_CACHE_SUBKEY: &str = r"Software\Classes\Local Settings\ImmutableMuiCache";
const IMMUTABLE_STRINGS_SUBKEY: &str = "Strings";

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    _pad0: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    _pad1: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

const _: () = assert!(size_of::<ObjectAttributes>() == 48);

struct OwnedRegHandle(HANDLE);

impl Drop for OwnedRegHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = ntdll::NtClose(self.0);
            }
        }
    }
}

fn unicode_string_from_z(units_z: &mut [u16]) -> Option<UNICODE_STRING> {
    let char_len = units_z.len().checked_sub(1)?;
    let byte_len = u16::try_from(char_len.checked_mul(2)?).ok()?;
    let max_len = byte_len.checked_add(2)?;
    Some(UNICODE_STRING {
        len: byte_len,
        max: max_len,
        buf: units_z.as_mut_ptr(),
    })
}

fn object_attributes(root: HANDLE, name: *const UNICODE_STRING) -> ObjectAttributes {
    ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        _pad0: 0,
        root_directory: root,
        object_name: name,
        attributes: OBJ_CASE_INSENSITIVE,
        _pad1: 0,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    }
}

unsafe fn status_to_win32(status: NTSTATUS) -> u32 {
    if status == STATUS_REGISTRY_CORRUPT {
        teb::set_last_status(status as u32);
        return ERROR_REGISTRY_CORRUPT;
    }
    ntdll::RtlNtStatusToDosError(status)
}

unsafe fn load_global_cache_generation() -> Result<u32, u32> {
    let mut path_z = to_wide_z(STRING_CACHE_SETTINGS_NT_PATH);
    let path_us = unicode_string_from_z(&mut path_z).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let oa = object_attributes(null_mut(), &path_us);

    let mut raw_key: HANDLE = null_mut();
    let open_st = ntdll::NtOpenKey(
        &mut raw_key,
        KEY_QUERY_VALUE,
        (&oa as *const ObjectAttributes).cast(),
    );
    if open_st < 0 {
        return Err(status_to_win32(open_st));
    }
    let key = OwnedRegHandle(raw_key);

    let mut val_z = to_wide_z(STRING_CACHE_GENERATION_VALUE);
    let val_us = unicode_string_from_z(&mut val_z).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let mut buf = [0u8; VALUE_INFO_BUF_BYTES];
    let mut res_len = 0u32;
    let query_st = ntdll::NtQueryValueKey(
        key.0,
        &val_us,
        KEY_VALUE_FULL_INFORMATION,
        buf.as_mut_ptr(),
        buf.len() as u32,
        &mut res_len,
    );
    drop(key);

    if query_st < 0 || res_len < 20 {
        return Err(status_to_win32(STATUS_REGISTRY_CORRUPT));
    }
    let val_type = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    let data_offset = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let data_len = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
    let valid_end = (res_len as usize).min(buf.len());
    let data_end = data_offset.checked_add(4);
    if val_type != REG_DWORD || data_len < 4 || data_end.is_none_or(|end| end > valid_end) {
        return Err(status_to_win32(STATUS_REGISTRY_CORRUPT));
    }
    Ok(u32::from_le_bytes(
        buf[data_offset..data_offset + 4].try_into().unwrap(),
    ))
}

unsafe fn set_global_cache_generation(new_gen: u32) -> Result<(), u32> {
    let mut path_z = to_wide_z(STRING_CACHE_SETTINGS_NT_PATH);
    let path_us = unicode_string_from_z(&mut path_z).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let oa = object_attributes(null_mut(), &path_us);

    let mut raw_key: HANDLE = null_mut();
    let open_st = ntdll::NtOpenKey(
        &mut raw_key,
        KEY_SET_VALUE,
        (&oa as *const ObjectAttributes).cast(),
    );
    if open_st < 0 {
        return Err(status_to_win32(open_st));
    }
    let key = OwnedRegHandle(raw_key);

    let mut val_z = to_wide_z(STRING_CACHE_GENERATION_VALUE);
    let val_us = unicode_string_from_z(&mut val_z).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let raw = new_gen.to_le_bytes();
    let set_st = ntdll::NtSetValueKey(
        key.0,
        &val_us,
        0,
        REG_DWORD,
        raw.as_ptr().cast(),
        raw.len() as u32,
    );
    drop(key);

    if set_st < 0 {
        return Err(status_to_win32(set_st));
    }
    Ok(())
}

fn parse_basic_key_name(buf: &[u8], res_len: u32) -> Option<Vec<u16>> {
    if res_len >= KEY_ENUM_MAX_RESULT_LEN || (res_len as usize) < 16 {
        return None;
    }
    let name_len = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
    let end = 16usize.checked_add(name_len)?;
    if name_len == 0 || (name_len & 1) != 0 || end > buf.len() || end > res_len as usize {
        return None;
    }
    let mut out = Vec::with_capacity(name_len / 2 + 1);
    for chunk in buf[16..end].chunks_exact(2) {
        out.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    out.push(0);
    Some(out)
}

unsafe fn open_child_key(parent: HANDLE, name_z: &mut [u16]) -> Option<OwnedRegHandle> {
    let name_us = unicode_string_from_z(name_z)?;
    let oa = object_attributes(parent, &name_us);
    let mut child: HANDLE = null_mut();
    let st = ntdll::NtOpenKey(
        &mut child,
        KEY_ALL_ACCESS,
        (&oa as *const ObjectAttributes).cast(),
    );
    if st == STATUS_SUCCESS && !child.is_null() {
        Some(OwnedRegHandle(child))
    } else {
        None
    }
}

unsafe fn refresh_cache_for_user(parent_subkey: &str, target_subkey: &str) -> Result<(), u32> {
    let mut raw_user: HANDLE = null_mut();
    let user_st = ntdll::RtlOpenCurrentUser(MAXIMUM_ALLOWED, &mut raw_user);
    if user_st < 0 {
        return Err(status_to_win32(user_st));
    }
    let user_root = OwnedRegHandle(raw_user);

    let parent_z = to_wide_z(parent_subkey);
    let mut raw_cache_root: HANDLE = null_mut();
    let mut disp = 0u32;
    let create_root_rc = advapi32::RegCreateKeyExW(
        user_root.0,
        parent_z.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_ALL_ACCESS,
        null_mut(),
        &mut raw_cache_root,
        &mut disp,
    );
    drop(user_root);
    if create_root_rc != err::ERROR_SUCCESS {
        return Err(create_root_rc);
    }
    let cache_root = OwnedRegHandle(raw_cache_root);

    let mut outer_idx = 0u32;
    let mut outer_buf = [0u8; KEY_ENUM_BUF_BYTES];
    let mut inner_buf = [0u8; KEY_ENUM_BUF_BYTES];

    for _ in 0..MAX_CLEANUP_STEPS {
        let mut res_len = 0u32;
        let enum_st = ntdll::NtEnumerateKey(
            cache_root.0,
            outer_idx,
            KEY_BASIC_INFORMATION,
            outer_buf.as_mut_ptr(),
            outer_buf.len() as u32,
            &mut res_len,
        );
        if enum_st < 0 {
            break;
        }
        let Some(mut child_name_z) = parse_basic_key_name(&outer_buf, res_len) else {
            outer_idx = outer_idx.saturating_add(1);
            continue;
        };
        let Some(child_key) = open_child_key(cache_root.0, &mut child_name_z) else {
            outer_idx = outer_idx.saturating_add(1);
            continue;
        };

        let mut inner_idx = 0u32;
        let mut inner_end_status = STATUS_NO_MORE_ENTRIES;
        for _ in 0..MAX_CLEANUP_STEPS {
            let mut inner_res_len = 0u32;
            let inner_st = ntdll::NtEnumerateKey(
                child_key.0,
                inner_idx,
                KEY_BASIC_INFORMATION,
                inner_buf.as_mut_ptr(),
                inner_buf.len() as u32,
                &mut inner_res_len,
            );
            if inner_st < 0 {
                inner_end_status = inner_st;
                break;
            }
            let Some(mut gc_name_z) = parse_basic_key_name(&inner_buf, inner_res_len) else {
                inner_idx = inner_idx.saturating_add(1);
                continue;
            };
            if let Some(gc_key) = open_child_key(child_key.0, &mut gc_name_z) {
                let del_gc_st = ntdll::NtDeleteKey(gc_key.0);
                drop(gc_key);
                if del_gc_st < 0 {
                    inner_idx = inner_idx.saturating_add(1);
                }
            } else {
                inner_idx = inner_idx.saturating_add(1);
            }
        }

        if inner_end_status == STATUS_NO_MORE_ENTRIES {
            let del_child_st = ntdll::NtDeleteKey(child_key.0);
            drop(child_key);
            if del_child_st < 0 {
                outer_idx = outer_idx.saturating_add(1);
            }
        } else {
            drop(child_key);
            break;
        }
    }

    let mut target_z = to_wide_z(target_subkey);
    let target_us = unicode_string_from_z(&mut target_z).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let oa = object_attributes(cache_root.0, &target_us);
    let mut new_key: HANDLE = null_mut();
    let mut create_disp = 0u32;
    let create_st = ntdll::NtCreateKey(
        &mut new_key,
        KEY_WRITE,
        (&oa as *const ObjectAttributes).cast(),
        0,
        null(),
        0,
        &mut create_disp,
    );
    if create_st < 0 {
        return Err(status_to_win32(create_st));
    }
    let _created = OwnedRegHandle(new_key);
    Ok(())
}

unsafe fn notify_redirected_string_change_impl(dw_flags: u32) -> Result<(), u32> {
    let generation = load_global_cache_generation()?;
    match dw_flags {
        0 | 1 => {
            let next_gen = generation.wrapping_add(1);
            set_global_cache_generation(next_gen)?;
            refresh_cache_for_user(MUI_CACHE_SUBKEY, &format!("{next_gen:x}"))
        }
        2 => refresh_cache_for_user(MUI_CACHE_SUBKEY, &format!("{generation:x}")),
        4 => refresh_cache_for_user(IMMUTABLE_MUI_CACHE_SUBKEY, IMMUTABLE_STRINGS_SUBKEY),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

/// Windows `kernelbase.dll` `NotifyRedirectedStringChange`
/// (Win7 SP1 x64 `#451` RVA `0x418b0`; Win11 `10.0.26100.863` `#1124` RVA `0xe7030`).
pub unsafe extern "win64" fn NotifyRedirectedStringChange(dw_flags: u32) -> BOOL {
    if !matches!(dw_flags, 0 | 1 | 2 | 4) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match notify_redirected_string_change_impl(dw_flags) {
        Ok(()) => {
            teb::set_last_error(err::ERROR_SUCCESS);
            TRUE
        }
        Err(code) => {
            teb::set_last_error(code);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const SETTINGS_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Control\MUI\StringCacheSettings";

    struct MuiCacheGuard {
        prev_settings: Option<(u32, Vec<u8>)>,
    }

    impl MuiCacheGuard {
        unsafe fn new() -> Self {
            let sub = to_wide_z(SETTINGS_SUBKEY);
            let val = to_wide_z(STRING_CACHE_GENERATION_VALUE);
            let mut key: HANDLE = null_mut();
            let prev_settings =
                if advapi32::RegOpenKeyExW(HKLM, sub.as_ptr(), 0, KEY_READ, &mut key)
                    == err::ERROR_SUCCESS
                {
                    let mut ty = 0u32;
                    let mut len = 64u32;
                    let mut buf = vec![0u8; 64];
                    let rc = advapi32::RegQueryValueExW(
                        key,
                        val.as_ptr(),
                        null_mut(),
                        &mut ty,
                        buf.as_mut_ptr(),
                        &mut len,
                    );
                    let _ = advapi32::RegCloseKey(key);
                    if rc == err::ERROR_SUCCESS {
                        buf.truncate(len as usize);
                        Some((ty, buf))
                    } else {
                        None
                    }
                } else {
                    None
                };
            Self { prev_settings }
        }
    }

    impl Drop for MuiCacheGuard {
        fn drop(&mut self) {
            unsafe {
                let settings = to_wide_z(SETTINGS_SUBKEY);
                let _ = advapi32::RegDeleteTreeW(HKLM, settings.as_ptr());
                if let Some((ty, ref data)) = self.prev_settings {
                    let mut key: HANDLE = null_mut();
                    let mut disp = 0u32;
                    if advapi32::RegCreateKeyExW(
                        HKLM,
                        settings.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut key,
                        &mut disp,
                    ) == err::ERROR_SUCCESS
                    {
                        let val = to_wide_z(STRING_CACHE_GENERATION_VALUE);
                        let _ = advapi32::RegSetValueExW(
                            key,
                            val.as_ptr(),
                            0,
                            ty,
                            data.as_ptr(),
                            data.len() as u32,
                        );
                        let _ = advapi32::RegCloseKey(key);
                    }
                }
                let mui = to_wide_z(MUI_CACHE_SUBKEY);
                let imm = to_wide_z(IMMUTABLE_MUI_CACHE_SUBKEY);
                let _ = advapi32::RegDeleteTreeW(HKCU, mui.as_ptr());
                let _ = advapi32::RegDeleteTreeW(HKCU, imm.as_ptr());
            }
        }
    }

    unsafe fn key_exists(root: HANDLE, path: &str) -> bool {
        let p = to_wide_z(path);
        let mut h: HANDLE = null_mut();
        if advapi32::RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ, &mut h) == err::ERROR_SUCCESS {
            let _ = advapi32::RegCloseKey(h);
            true
        } else {
            false
        }
    }

    unsafe fn create_key(root: HANDLE, path: &str) {
        let p = to_wide_z(path);
        let mut h: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            advapi32::RegCreateKeyExW(
                root,
                p.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                &mut disp,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(advapi32::RegCloseKey(h), err::ERROR_SUCCESS);
    }

    unsafe fn write_generation_raw(ty: u32, bytes: &[u8]) {
        let sub = to_wide_z(SETTINGS_SUBKEY);
        let mut h: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            advapi32::RegCreateKeyExW(
                HKLM,
                sub.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                &mut disp,
            ),
            err::ERROR_SUCCESS
        );
        let val = to_wide_z(STRING_CACHE_GENERATION_VALUE);
        assert_eq!(
            advapi32::RegSetValueExW(h, val.as_ptr(), 0, ty, bytes.as_ptr(), bytes.len() as u32),
            err::ERROR_SUCCESS
        );
        assert_eq!(advapi32::RegCloseKey(h), err::ERROR_SUCCESS);
    }

    unsafe fn read_generation_dword() -> u32 {
        let sub = to_wide_z(SETTINGS_SUBKEY);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            advapi32::RegOpenKeyExW(HKLM, sub.as_ptr(), 0, KEY_READ, &mut h),
            err::ERROR_SUCCESS
        );
        let val = to_wide_z(STRING_CACHE_GENERATION_VALUE);
        let mut ty = 0u32;
        let mut raw = [0u8; 4];
        let mut len = 4u32;
        assert_eq!(
            advapi32::RegQueryValueExW(
                h,
                val.as_ptr(),
                null_mut(),
                &mut ty,
                raw.as_mut_ptr(),
                &mut len,
            ),
            err::ERROR_SUCCESS
        );
        assert_eq!(advapi32::RegCloseKey(h), err::ERROR_SUCCESS);
        assert_eq!(ty, REG_DWORD);
        assert_eq!(len, 4);
        u32::from_le_bytes(raw)
    }

    #[test]
    fn notify_redirected_string_change_rejects_invalid_flags_and_missing_or_corrupt_settings() {
        let _: unsafe extern "win64" fn(u32) -> BOOL = NotifyRedirectedStringChange;

        unsafe {
            let _guard = MuiCacheGuard::new();
            let settings = to_wide_z(SETTINGS_SUBKEY);
            let _ = advapi32::RegDeleteTreeW(HKLM, settings.as_ptr());

            for bad in [3u32, 5, 6, 7, 8, 0x10, 0x8000_0000, u32::MAX] {
                teb::set_last_error(0);
                assert_eq!(NotifyRedirectedStringChange(bad), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Missing HKLM StringCacheSettings key fails honestly for all valid flags.
            for valid in [0u32, 1, 2, 4] {
                teb::set_last_error(0);
                assert_eq!(NotifyRedirectedStringChange(valid), FALSE);
                assert!(matches!(
                    teb::last_error(),
                    err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND
                ));
            }

            // Present key without StringCacheGeneration value -> ERROR_REGISTRY_CORRUPT (1015).
            create_key(HKLM, SETTINGS_SUBKEY);
            assert_eq!(NotifyRedirectedStringChange(0), FALSE);
            assert_eq!(teb::last_error(), ERROR_REGISTRY_CORRUPT);

            // Wrong value type (REG_SZ) -> ERROR_REGISTRY_CORRUPT (1015).
            let sz = to_wide_z("12");
            let sz_bytes: Vec<u8> = sz.iter().flat_map(|u| u.to_le_bytes()).collect();
            write_generation_raw(REG_SZ, &sz_bytes);
            assert_eq!(NotifyRedirectedStringChange(2), FALSE);
            assert_eq!(teb::last_error(), ERROR_REGISTRY_CORRUPT);

            // Truncated REG_DWORD (< 4 bytes) -> ERROR_REGISTRY_CORRUPT (1015).
            write_generation_raw(REG_DWORD, &[1u8, 2]);
            assert_eq!(NotifyRedirectedStringChange(1), FALSE);
            assert_eq!(teb::last_error(), ERROR_REGISTRY_CORRUPT);

            // Wrong type REG_BINARY with 4 bytes -> ERROR_REGISTRY_CORRUPT (1015).
            write_generation_raw(REG_BINARY, &7u32.to_le_bytes());
            assert_eq!(NotifyRedirectedStringChange(4), FALSE);
            assert_eq!(teb::last_error(), ERROR_REGISTRY_CORRUPT);
        }
    }

    #[test]
    fn notify_redirected_string_change_updates_generation_and_refreshes_user_mui_caches() {
        unsafe {
            let _guard = MuiCacheGuard::new();
            let mui = to_wide_z(MUI_CACHE_SUBKEY);
            let imm = to_wide_z(IMMUTABLE_MUI_CACHE_SUBKEY);
            let _ = advapi32::RegDeleteTreeW(HKCU, mui.as_ptr());
            let _ = advapi32::RegDeleteTreeW(HKCU, imm.as_ptr());

            write_generation_raw(REG_DWORD, &0x1au32.to_le_bytes());
            create_key(HKCU, r"Software\Classes\Local Settings\MuiCache\1a\0409");
            create_key(HKCU, r"Software\Classes\Local Settings\MuiCache\old\en-US");

            // dwFlags == 0 increments generation (0x1a -> 0x1b), clears 2-level stale entries,
            // creates MuiCache\1b, and sets LastError = ERROR_SUCCESS.
            teb::set_last_error(0x5555);
            assert_eq!(NotifyRedirectedStringChange(0), TRUE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_generation_dword(), 0x1b);
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1a"
            ));
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\old"
            ));
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1b"
            ));

            // dwFlags == 1 increments generation (0x1b -> 0x1c) and refreshes MuiCache\1c.
            create_key(HKCU, r"Software\Classes\Local Settings\MuiCache\1b\0407");
            teb::set_last_error(0x6666);
            assert_eq!(NotifyRedirectedStringChange(1), TRUE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_generation_dword(), 0x1c);
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1b"
            ));
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1c"
            ));

            // dwFlags == 2 preserves generation (0x1c) while wiping stale MuiCache entries.
            create_key(HKCU, r"Software\Classes\Local Settings\MuiCache\1c\0411");
            create_key(HKCU, r"Software\Classes\Local Settings\MuiCache\stale");
            assert_eq!(NotifyRedirectedStringChange(2), TRUE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_generation_dword(), 0x1c);
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\stale"
            ));
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1c\0411"
            ));
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1c"
            ));

            // dwFlags == 4 refreshes ImmutableMuiCache\Strings without mutating generation or MuiCache.
            create_key(
                HKCU,
                r"Software\Classes\Local Settings\ImmutableMuiCache\Strings\0409",
            );
            create_key(
                HKCU,
                r"Software\Classes\Local Settings\ImmutableMuiCache\legacy\en-US",
            );
            assert_eq!(NotifyRedirectedStringChange(4), TRUE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_generation_dword(), 0x1c);
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\1c"
            ));
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\ImmutableMuiCache\legacy"
            ));
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\ImmutableMuiCache\Strings\0409"
            ));
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\ImmutableMuiCache\Strings"
            ));

            // Wrapping increment (0xFFFF_FFFF -> 0x0000_0000) and 3-level subtree resilience.
            write_generation_raw(REG_DWORD, &u32::MAX.to_le_bytes());
            create_key(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\deep\lvl2\lvl3",
            );
            create_key(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\normal\0409",
            );
            assert_eq!(NotifyRedirectedStringChange(0), TRUE);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(read_generation_dword(), 0);
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\0"
            ));
            assert!(!key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\normal"
            ));
            assert!(key_exists(
                HKCU,
                r"Software\Classes\Local Settings\MuiCache\deep\lvl2\lvl3"
            ));
        }
    }
}
