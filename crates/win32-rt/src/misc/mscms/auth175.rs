//! Retail Windows 10/11 x64 `mscms.dll` Group Policy profile installation
//! authorization export (`mscms::auth175`):
//! - `WcsGpCanInstallOrUninstallProfiles`
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against three retail Microsoft x64 `mscms.dll` binaries (no execution):
//! - Windows 10 `10.0.17763.1075` (SHA-256
//!   `d0ffcbf8f52aa32b140462ae97d426c1d576d019a546b93583d157c7a84989fe`,
//!   `mscms.pdb` `0D367B5E368A5954EDA6A4F57B1C9F681`):
//!   ord `#99`, export RVA `0x2bfd0..0x2c090`, policy helper RVA `0x2bea4..0x2bfa0`.
//! - Windows 10 `10.0.19041.264` (SHA-256
//!   `72b1ee45b39de4927157d3ffcf0b943db43667bf911a7aea1598b7fcf7a898d5`,
//!   `mscms.pdb` `7F91B2DB8F87B5CB0B6134667F9475301`):
//!   ord `#99`, export RVA `0x2e3a0..0x2e484`, policy helper RVA `0x2e258..0x2e390`.
//! - Windows 11 `10.0.26100.712` (SHA-256
//!   `3793e6240a299b54c724304fb0abd07f738ce206b5ee811810492873940075e7`,
//!   `mscms.pdb` `BBEBEA8CC6F387F0B6166F53AF84DDDA1`):
//!   ord `#99`, export RVA `0x466b0..0x46799`, policy helper RVA `0x46560..0x466a1`.
//!
//! # Verified x64 ABI & semantics (identical across all three builds)
//! - Signature: `HRESULT WINAPI WcsGpCanInstallOrUninstallProfiles(BOOL *pbCanInstallOrUninstall)`
//!   (`rcx` -> `eax`).
//! - Rejects null or unwritable `pbCanInstallOrUninstall` with `E_INVALIDARG` (`0x80070057`).
//! - Enters user then machine Group Policy critical sections via
//!   `userenv!EnterCriticalPolicySection(FALSE)` and `EnterCriticalPolicySection(TRUE)` and
//!   leaves them in reverse order (`LeaveCriticalPolicySection(machine)` then `user`),
//!   converting any failure via `HRESULT_FROM_WIN32(GetLastError())`.
//! - Evaluates `Software\Policies\Microsoft\Windows\WindowsColorSystem` value
//!   `ProhibitInstallUninstall` (`REG_DWORD`, 4 bytes) under `[HKEY_LOCAL_MACHINE,
//!   HKEY_CURRENT_USER]` in that exact precedence order with `KEY_READ` (`0x20019`):
//!   - `ERROR_FILE_NOT_FOUND` on key open or value query advances to the next hive;
//!     if neither hive defines the value, `*pbCanInstallOrUninstall = TRUE` and `S_OK`.
//!   - A valid 4-byte `REG_DWORD` terminates the search immediately (so `HKLM = 0`
//!     overrides `HKCU = 1`): `0` yields `TRUE`, any non-zero value yields `FALSE`.
//!   - Non-`REG_DWORD` or `cbData != 4` returns `E_FAIL` (`0x80004005`) without
//!     modifying `*pbCanInstallOrUninstall`.
//!   - Other registry/ACL failures (e.g. `ERROR_ACCESS_DENIED` -> `0x80070005`,
//!     `ERROR_MORE_DATA` -> `0x800700EA`) return `HRESULT_FROM_WIN32(rc)` without
//!     falling through to `HKCU` or modifying `*pbCanInstallOrUninstall`.
//! - Enforces guest registry key DACLs and the calling thread's effective token
//!   (including impersonation, restricted/deny-only tokens, and anonymous tokens)
//!   against `KEY_READ` via `advapi32::registry_key_security` + `user_object_check`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{
    registry_key_security, user_object_check, GetTokenInformation, OpenThreadToken, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use crate::kernel32::threads::{CloseHandle, GetCurrentThread};
use crate::misc::userenv::{EnterCriticalPolicySection, LeaveCriticalPolicySection};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, FALSE, HANDLE, HRESULT, S_OK, TRUE};
use crate::user32::guest::valid;
use std::ptr::null_mut;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;

const KEY_READ: u32 = 0x0002_0019;
const REG_DWORD: u32 = 4;

const KEY_GENERIC_MAP: [u32; 4] = [0x0002_0019, 0x0002_0006, 0x0002_0019, 0x000f_003f];

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_IMPERSONATION_LEVEL_CLASS: u32 = 9;
const SECURITY_ANONYMOUS: u32 = 0;

const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_BAD_IMPERSONATION_LEVEL: u32 = 1346;
const ERROR_CANT_OPEN_ANONYMOUS: u32 = 1347;

const WCS_POLICY_SUBKEY: &str = r"Software\Policies\Microsoft\Windows\WindowsColorSystem";
const PROHIBIT_VALUE_NAME: &str = "ProhibitInstallUninstall";

#[inline]
fn hr_from_win32(err: u32) -> HRESULT {
    if (err as i32) <= 0 {
        err as HRESULT
    } else {
        ((err & 0xFFFF) | 0x8007_0000) as HRESULT
    }
}

/// Checks whether the caller's effective token can read an unconfigured policy key.
/// Preserves `LastError` on all paths. Rejects anonymous impersonation tokens and
/// `SecurityAnonymous` impersonation level, matching Windows `CmParseKey`.
unsafe fn check_default_key_token_access() -> Result<(), u32> {
    let saved_err = teb::last_error();
    let mut tok: HANDLE = null_mut();
    let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &mut tok);
    let result = if opened != FALSE {
        let mut imp_level: u32 = 0;
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            tok,
            TOKEN_IMPERSONATION_LEVEL_CLASS,
            (&mut imp_level as *mut u32).cast::<u8>(),
            4,
            &mut ret_len,
        );
        let _ = CloseHandle(tok);
        if ok == FALSE || ret_len < 4 || imp_level == SECURITY_ANONYMOUS {
            Err(ERROR_ACCESS_DENIED)
        } else {
            Ok(())
        }
    } else {
        match teb::last_error() {
            ERROR_NO_TOKEN => Ok(()),
            ERROR_CANT_OPEN_ANONYMOUS => Err(ERROR_ACCESS_DENIED),
            other => Err(other),
        }
    };
    teb::set_last_error(saved_err);
    result
}

/// Evaluates `KEY_READ` access on an opened policy key against its stored guest
/// security descriptor (if configured) and the caller's effective guest token.
unsafe fn check_policy_key_read_acl(hkey: HANDLE) -> Result<(), u32> {
    match registry_key_security(hkey)? {
        Some(sd) => match user_object_check(&sd, KEY_READ, KEY_GENERIC_MAP) {
            Ok(_) => Ok(()),
            Err(ERROR_CANT_OPEN_ANONYMOUS | ERROR_BAD_IMPERSONATION_LEVEL) => {
                Err(ERROR_ACCESS_DENIED)
            }
            Err(code) => Err(code),
        },
        None => check_default_key_token_access(),
    }
}

/// Mirrors the retail `mscms.dll` policy query helper (`0x46560` in Win11
/// `10.0.26100.712`, `0x2e258` in Win10 `10.0.19041.264`, `0x2bea4` in Win10
/// `10.0.17763.1075`).
///
/// Writes `2` (not configured), `1` (explicitly allowed, `ProhibitInstallUninstall == 0`),
/// or `0` (prohibited, `ProhibitInstallUninstall != 0`) into `*state_out`.
unsafe fn query_wcs_install_policy(state_out: &mut u32) -> HRESULT {
    *state_out = 2;
    let mut hr = S_OK;
    let subkey = to_wide_z(WCS_POLICY_SUBKEY);
    let value_name = to_wide_z(PROHIBIT_VALUE_NAME);

    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut hkey: HANDLE = null_mut();
        let open_rc = RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &mut hkey);
        if open_rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if open_rc != ERROR_SUCCESS {
            hr = hr_from_win32(open_rc);
            break;
        }

        if let Err(acl_rc) = check_policy_key_read_acl(hkey) {
            hr = hr_from_win32(acl_rc);
            let close_rc = RegCloseKey(hkey);
            if close_rc != ERROR_SUCCESS {
                hr = hr_from_win32(close_rc);
            }
            break;
        }

        let mut val_type: u32 = 0;
        let mut val_data: u32 = 0;
        let mut val_size: u32 = 4;
        let query_rc = RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            null_mut(),
            &mut val_type,
            (&mut val_data as *mut u32).cast::<u8>(),
            &mut val_size,
        );

        let close_rc = RegCloseKey(hkey);
        if query_rc == ERROR_FILE_NOT_FOUND {
            if close_rc != ERROR_SUCCESS {
                hr = hr_from_win32(close_rc);
                break;
            }
            continue;
        }

        if query_rc != ERROR_SUCCESS {
            hr = hr_from_win32(query_rc);
        } else if val_type != REG_DWORD || val_size != 4 {
            hr = E_FAIL;
        } else {
            *state_out = u32::from(val_data == 0);
        }

        if close_rc != ERROR_SUCCESS {
            hr = hr_from_win32(close_rc);
        }
        break;
    }

    hr
}

/// Retail `mscms.dll!WcsGpCanInstallOrUninstallProfiles` (Win10/11 x64 ord `#99`).
///
/// Queries the Windows Color System Group Policy (`ProhibitInstallUninstall`)
/// under `HKLM` then `HKCU` while holding the user and machine Group Policy
/// critical sections, enforcing guest registry ACLs and the caller's effective token.
pub unsafe extern "win64" fn WcsGpCanInstallOrUninstallProfiles(
    can_install: *mut BOOL,
) -> HRESULT {
    if !valid(can_install as usize, std::mem::size_of::<BOOL>(), true) {
        return E_INVALIDARG;
    }

    let user_section = EnterCriticalPolicySection(FALSE);
    if user_section.is_null() {
        return hr_from_win32(teb::last_error());
    }

    let machine_section = EnterCriticalPolicySection(TRUE);
    if machine_section.is_null() {
        let mut hr = hr_from_win32(teb::last_error());
        if LeaveCriticalPolicySection(user_section) == FALSE {
            hr = hr_from_win32(teb::last_error());
        }
        return hr;
    }

    let mut policy_state: u32 = 0;
    let mut hr = query_wcs_install_policy(&mut policy_state);
    if hr >= 0 {
        let allowed = if policy_state != 0 { TRUE } else { FALSE };
        if crate::kernel32::guest::write(can_install, &allowed.to_ne_bytes()).is_err() {
            hr = E_INVALIDARG;
        }
    }

    if LeaveCriticalPolicySection(machine_section) == FALSE {
        hr = hr_from_win32(teb::last_error());
    }
    if LeaveCriticalPolicySection(user_section) == FALSE {
        hr = hr_from_win32(teb::last_error());
    }

    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, CreateRestrictedToken,
        DuplicateToken, ImpersonateAnonymousToken, OpenProcessToken, RegCreateKeyExW,
        RegDeleteKeyW, RegDeleteValueW, RegSetKeySecurity, RegSetValueExW, RevertToSelf,
        SetThreadToken,
    };
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, LocalFree, VirtualAlloc, VirtualFree, VirtualProtect,
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::GetCurrentProcess;
    use crate::kernel32::threads::{CreateEventW, WaitForSingleObject};
    use crate::misc::userenv::{RegisterGPNotification, UnregisterGPNotification};
    use crate::types::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ffi::c_void;
    use std::ptr::null;

    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
    const HR_MORE_DATA: HRESULT = 0x8007_00EAu32 as HRESULT;

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const SDDL_REVISION_1: u32 = 1;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const REG_QWORD: u32 = 11;

    const TOKEN_DUPLICATE: u32 = 0x0002;
    const SECURITY_IMPERSONATION: u32 = 2;
    const WRITE_RESTRICTED: u32 = 0x8;

    // S-1-5-32-545 (BUILTIN\Users) and S-1-5-32-546 (BUILTIN\Guests)
    const SID_BUILTIN_USERS: [u8; 16] = [
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0,
    ];
    const SID_BUILTIN_GUESTS: [u8; 16] = [
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x22, 0x02, 0, 0,
    ];

    #[repr(C)]
    struct SidAndAttributes {
        sid: *const u8,
        attributes: u32,
        _pad: u32,
    }

    struct PolicyCleanup;

    impl PolicyCleanup {
        unsafe fn clear() {
            let _ = RevertToSelf();
            let subkey = to_wide_z(WCS_POLICY_SUBKEY);
            let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey.as_ptr());
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, subkey.as_ptr());
        }

        unsafe fn enter() -> Self {
            Self::clear();
            Self
        }
    }

    impl Drop for PolicyCleanup {
        fn drop(&mut self) {
            unsafe {
                Self::clear();
            }
        }
    }

    unsafe fn create_policy_key(root: HANDLE) -> HANDLE {
        let subkey = to_wide_z(WCS_POLICY_SUBKEY);
        let mut hkey: HANDLE = null_mut();
        let rc = RegCreateKeyExW(
            root,
            subkey.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_ALL_ACCESS,
            null_mut(),
            &mut hkey,
            null_mut(),
        );
        assert_eq!(rc, ERROR_SUCCESS);
        hkey
    }

    unsafe fn set_policy_value(root: HANDLE, ty: u32, bytes: &[u8]) {
        let hkey = create_policy_key(root);
        let name = to_wide_z(PROHIBIT_VALUE_NAME);
        let rc = RegSetValueExW(
            hkey,
            name.as_ptr(),
            0,
            ty,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        assert_eq!(rc, ERROR_SUCCESS);
        assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
    }

    unsafe fn set_policy_dword(root: HANDLE, value: u32) {
        set_policy_value(root, REG_DWORD, &value.to_le_bytes());
    }

    unsafe fn set_policy_sddl(root: HANDLE, sddl: &str) {
        let hkey = create_policy_key(root);
        let wide = to_wide_z(sddl);
        let mut sd: *mut c_void = null_mut();
        assert_eq!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ),
            TRUE
        );
        assert!(!sd.is_null());
        assert_eq!(
            RegSetKeySecurity(hkey, DACL_SECURITY_INFORMATION, sd.cast::<u8>()),
            ERROR_SUCCESS
        );
        assert!(LocalFree(sd).is_null());
        assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
    }

    #[test]
    fn default_precedence_and_unaligned_output() {
        unsafe {
            let _guard = PolicyCleanup::enter();

            // Unconfigured: S_OK, TRUE, preserves LastError, works on odd-aligned slot.
            teb::set_last_error(0x1357_2468);
            let mut allowed: BOOL = 99;
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, TRUE);
            assert_eq!(teb::last_error(), 0x1357_2468);

            let mut raw = [0xA5u8, 0xCC, 0xCC, 0xCC, 0xCC, 0x5A];
            let odd = raw.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(odd), S_OK);
            assert_eq!(odd.read_unaligned(), TRUE);
            assert_eq!(raw[0], 0xA5);
            assert_eq!(raw[5], 0x5A);

            // HKCU prohibit (1 and arbitrary non-zero) -> FALSE; 0 -> TRUE.
            set_policy_dword(HKEY_CURRENT_USER, 1);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);

            set_policy_dword(HKEY_CURRENT_USER, 0xDEAD_BEEF);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);

            set_policy_dword(HKEY_CURRENT_USER, 0);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, TRUE);

            // HKLM takes precedence over HKCU in both directions, including HKLM=0 over HKCU=1.
            set_policy_dword(HKEY_CURRENT_USER, 1);
            set_policy_dword(HKEY_LOCAL_MACHINE, 0);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, TRUE);

            set_policy_dword(HKEY_CURRENT_USER, 0);
            set_policy_dword(HKEY_LOCAL_MACHINE, 1);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);

            // Empty HKLM key (value deleted) falls through to HKCU.
            let hklm_key = create_policy_key(HKEY_LOCAL_MACHINE);
            let val_name = to_wide_z(PROHIBIT_VALUE_NAME);
            assert_eq!(RegDeleteValueW(hklm_key, val_name.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hklm_key), ERROR_SUCCESS);
            set_policy_dword(HKEY_CURRENT_USER, 1);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);
            assert_eq!(teb::last_error(), 0x1357_2468);
        }
    }

    #[test]
    fn rejects_malformed_policy_values_without_mutating_output() {
        unsafe {
            let _guard = PolicyCleanup::enter();

            // Valid HKCU value proves malformed HKLM does NOT fall through.
            set_policy_dword(HKEY_CURRENT_USER, 0);

            // 4-byte REG_SZ (L"1") -> E_FAIL.
            let short_sz = to_wide_z("1");
            let short_bytes =
                std::slice::from_raw_parts(short_sz.as_ptr().cast::<u8>(), short_sz.len() * 2);
            set_policy_value(HKEY_LOCAL_MACHINE, REG_SZ, short_bytes);
            let mut sentinel: BOOL = 0x55AA;
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut sentinel), E_FAIL);
            assert_eq!(sentinel, 0x55AA);

            // 4-byte REG_BINARY -> E_FAIL.
            set_policy_value(HKEY_LOCAL_MACHINE, REG_BINARY, &[1, 0, 0, 0]);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut sentinel), E_FAIL);
            assert_eq!(sentinel, 0x55AA);

            // Truncated 2-byte REG_DWORD -> E_FAIL.
            set_policy_value(HKEY_LOCAL_MACHINE, REG_DWORD, &[1, 0]);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut sentinel), E_FAIL);
            assert_eq!(sentinel, 0x55AA);

            // Oversized 8-byte REG_QWORD -> HRESULT_FROM_WIN32(ERROR_MORE_DATA).
            set_policy_value(HKEY_LOCAL_MACHINE, REG_QWORD, &1u64.to_le_bytes());
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                HR_MORE_DATA
            );
            assert_eq!(sentinel, 0x55AA);

            // Oversized REG_SZ -> HRESULT_FROM_WIN32(ERROR_MORE_DATA).
            let long_sz = to_wide_z("prohibit");
            let long_bytes =
                std::slice::from_raw_parts(long_sz.as_ptr().cast::<u8>(), long_sz.len() * 2);
            set_policy_value(HKEY_LOCAL_MACHINE, REG_SZ, long_bytes);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                HR_MORE_DATA
            );
            assert_eq!(sentinel, 0x55AA);
        }
    }

    #[test]
    fn enforces_registry_acls_and_effective_tokens() {
        unsafe {
            let _guard = PolicyCleanup::enter();

            // Allow KEY_READ to BUILTIN\Users (present in default guest token).
            set_policy_dword(HKEY_LOCAL_MACHINE, 1);
            set_policy_dword(HKEY_CURRENT_USER, 0);
            set_policy_sddl(HKEY_LOCAL_MACHINE, "D:(A;;KR;;;BU)");
            let mut allowed: BOOL = 77;
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);

            // Restricted impersonation token disabling BUILTIN\Users loses KEY_READ.
            let mut proc_tok: HANDLE = null_mut();
            assert_eq!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut proc_tok),
                TRUE
            );
            let disable_bu = SidAndAttributes {
                sid: SID_BUILTIN_USERS.as_ptr(),
                attributes: 0,
                _pad: 0,
            };
            let mut no_bu_tok: HANDLE = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    0,
                    1,
                    (&disable_bu as *const SidAndAttributes).cast::<u8>(),
                    0,
                    null(),
                    0,
                    null(),
                    &mut no_bu_tok,
                ),
                TRUE
            );
            let mut no_bu_imp: HANDLE = null_mut();
            assert_eq!(
                DuplicateToken(no_bu_tok, SECURITY_IMPERSONATION, &mut no_bu_imp),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), no_bu_imp), TRUE);

            let mut sentinel: BOOL = 0x1234;
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            assert_eq!(sentinel, 0x1234);

            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(CloseHandle(no_bu_imp), TRUE);
            assert_eq!(CloseHandle(no_bu_tok), TRUE);

            // Restricting SIDs without WRITE_RESTRICTED deny KEY_READ; WRITE_RESTRICTED preserves it.
            let restrict_guests = SidAndAttributes {
                sid: SID_BUILTIN_GUESTS.as_ptr(),
                attributes: 0,
                _pad: 0,
            };
            let mut restricted_tok: HANDLE = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    (&restrict_guests as *const SidAndAttributes).cast::<u8>(),
                    &mut restricted_tok,
                ),
                TRUE
            );
            let mut restricted_imp: HANDLE = null_mut();
            assert_eq!(
                DuplicateToken(restricted_tok, SECURITY_IMPERSONATION, &mut restricted_imp),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), restricted_imp), TRUE);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            assert_eq!(sentinel, 0x1234);
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(CloseHandle(restricted_imp), TRUE);
            assert_eq!(CloseHandle(restricted_tok), TRUE);

            let mut wr_tok: HANDLE = null_mut();
            assert_eq!(
                CreateRestrictedToken(
                    proc_tok,
                    WRITE_RESTRICTED,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    (&restrict_guests as *const SidAndAttributes).cast::<u8>(),
                    &mut wr_tok,
                ),
                TRUE
            );
            let mut wr_imp: HANDLE = null_mut();
            assert_eq!(
                DuplicateToken(wr_tok, SECURITY_IMPERSONATION, &mut wr_imp),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), wr_imp), TRUE);
            allowed = 77;
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(CloseHandle(wr_imp), TRUE);
            assert_eq!(CloseHandle(wr_tok), TRUE);

            // SecurityAnonymous impersonation level is denied.
            let mut anon_level_tok: HANDLE = null_mut();
            assert_eq!(
                DuplicateToken(proc_tok, SECURITY_ANONYMOUS, &mut anon_level_tok),
                TRUE
            );
            assert_eq!(SetThreadToken(null(), anon_level_tok), TRUE);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(CloseHandle(anon_level_tok), TRUE);
            assert_eq!(CloseHandle(proc_tok), TRUE);

            // Explicit DENY ACE on HKLM blocks without falling through to HKCU.
            set_policy_sddl(HKEY_LOCAL_MACHINE, "D:(D;;KR;;;WD)(A;;KA;;;BU)");
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            assert_eq!(sentinel, 0x1234);

            // Empty DACL (owner has READ_CONTROL|WRITE_DAC only) and write-only DACL deny KEY_READ.
            set_policy_sddl(HKEY_LOCAL_MACHINE, "D:");
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            set_policy_sddl(HKEY_LOCAL_MACHINE, "D:(A;;KW;;;BU)");
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );

            // ImpersonateAnonymousToken is denied even on an unconfigured policy key.
            PolicyCleanup::clear();
            set_policy_dword(HKEY_CURRENT_USER, 1);
            assert_eq!(ImpersonateAnonymousToken(GetCurrentThread()), TRUE);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(&mut sentinel),
                E_ACCESSDENIED
            );
            assert_eq!(sentinel, 0x1234);
            assert_eq!(RevertToSelf(), TRUE);
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);
        }
    }

    #[test]
    fn coordinates_with_userenv_critical_policy_sections() {
        unsafe {
            let _guard = PolicyCleanup::enter();

            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(RegisterGPNotification(ev, TRUE), TRUE);

            // Hold machine critical policy section on the same thread (reentrant mutex),
            // mutate machine policy while held, and call WcsGpCanInstallOrUninstallProfiles.
            let outer = EnterCriticalPolicySection(TRUE);
            assert!(!outer.is_null());
            set_policy_dword(HKEY_LOCAL_MACHINE, 1);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            let mut allowed: BOOL = TRUE;
            assert_eq!(WcsGpCanInstallOrUninstallProfiles(&mut allowed), S_OK);
            assert_eq!(allowed, FALSE);
            // Inner LeaveCriticalPolicySection must not release the outer hold early.
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            assert_eq!(LeaveCriticalPolicySection(outer), TRUE);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(UnregisterGPNotification(ev), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn rejects_invalid_and_unwritable_output_pointers() {
        unsafe {
            let _guard = PolicyCleanup::enter();
            teb::set_last_error(0x2468_1357);

            assert_eq!(WcsGpCanInstallOrUninstallProfiles(null_mut()), E_INVALIDARG);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(0x1000usize as *mut BOOL),
                E_INVALIDARG
            );
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(usize::MAX as *mut BOOL),
                E_INVALIDARG
            );

            // Undersized 3-byte heap allocation.
            let tiny = HeapAlloc(GetProcessHeap(), 0, 3).cast::<u8>();
            assert!(!tiny.is_null());
            std::ptr::write_bytes(tiny, 0x77, 3);
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(tiny.cast::<BOOL>()),
                E_INVALIDARG
            );
            assert_eq!(std::slice::from_raw_parts(tiny, 3), &[0x77, 0x77, 0x77]);
            assert_eq!(HeapFree(GetProcessHeap(), 0, tiny.cast()), TRUE);

            // Read-only page, straddling RW->RO boundary, and NOACCESS page.
            let span = 0x2_0000usize;
            let half = 0x1_0000usize;
            let pages = VirtualAlloc(
                null_mut(),
                span,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            pages.add(half - 4).cast::<u32>().write_unaligned(0x1122_3344);
            pages.add(half).cast::<u32>().write_unaligned(0xDEAD_BEEF);

            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(pages.add(half).cast(), half, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(pages.add(half).cast::<BOOL>()),
                E_INVALIDARG
            );
            assert_eq!(
                pages.add(half).cast::<u32>().read_unaligned(),
                0xDEAD_BEEF
            );
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(pages.add(half - 2).cast::<BOOL>()),
                E_INVALIDARG
            );
            assert_eq!(
                pages.add(half - 4).cast::<u32>().read_unaligned(),
                0x1122_3344
            );

            assert_eq!(
                VirtualProtect(pages.add(half).cast(), half, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            assert_eq!(
                WcsGpCanInstallOrUninstallProfiles(pages.add(half).cast::<BOOL>()),
                E_INVALIDARG
            );
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);
            assert_eq!(teb::last_error(), 0x2468_1357);
        }
    }
}
