//! Guest-local `wer.dll` Sysprep specialization and unattended setup
//! configuration helpers (`WerSysprepSpecialize`, `WerUnattendedSetup`).
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE export/version inspection, PDB public symbol
//! decoding (`llvm-pdbutil dump -publics`), and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and RSDS-matched `Wer.pdb` files:
//!
//! 1. **Windows 10 (`10.0.10240.18519`) x64 `wer.dll`** (MSDL key
//!    `5E5F690Ca0000`, SHA-256
//!    `120cd337dd3a3a80a486758cc1bbc2ffd3ef7afa63a06dfcb879430438d36af6`;
//!    RSDS `Wer.pdb` `B8489DB7F9B646C894B809DC3161F32B1`):
//!    - `WerSysprepSpecialize` (ord `#3`, RVA `0x05560`,
//!      `?WerSysprepSpecialize@@YAKXZ` -> `DWORD WerSysprepSpecialize(void)`):
//!      calls `RegDeleteKeyW(HKEY_LOCAL_MACHINE,
//!      L"Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock")`,
//!      ignores the Win32 deletion status, and returns `ERROR_SUCCESS` (`0`).
//!    - `WerUnattendedSetup` (ord `#4`, RVA `0x056c0`,
//!      `?WerUnattendedSetup@@YAXXZ` -> `void WerUnattendedSetup(void)`):
//!      1. Calls `RegGetValueW(HKEY_LOCAL_MACHINE,
//!         L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting\\Consent",
//!         L"DefaultConsent", RRF_RT_DWORD (0x18), NULL, &dwConsent, &cb)`
//!         (`cb = 4`). On `ERROR_SUCCESS` with `dwConsent != 0`, invokes
//!         `CSettings::SetDefaultConsent(HKEY_LOCAL_MACHINE, dwConsent)`
//!         (`0x661ac`), which validates `(dwConsent - 1) <= 3` (`1..=4`),
//!         creates/opens
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent`
//!         with `REG_OPTION_NON_VOLATILE` (`0`) and
//!         `KEY_WRITE | KEY_WOW64_64KEY` (`0x20106`), and writes `REG_DWORD`
//!         `DefaultConsent`.
//!      2. Independently calls `RegGetValueW(HKEY_LOCAL_MACHINE,
//!         L"Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting",
//!         L"DisableWER", RRF_RT_DWORD (0x18), NULL, &dwDisable, &cb)`
//!         (`cb = 4`). On `ERROR_SUCCESS`, normalizes `dwDisable != 0` to
//!         `0`/`1` and invokes `CSettings::SetWerDisabled(HKEY_LOCAL_MACHINE, b)`
//!         (`0x66348`), which creates/opens
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting` with
//!         `REG_OPTION_NON_VOLATILE` (`0`) and `KEY_WRITE | KEY_WOW64_64KEY`
//!         (`0x20106`), and writes `REG_DWORD` `Disabled`.
//!
//! 2. **Windows 11 (`10.0.26100.712`) x64 `wer.dll`** (MSDL key
//!    `4389CF4Aec000`, SHA-256
//!    `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`;
//!    RSDS `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!    - `WerUnattendedSetup` (ord `#3`, RVA `0x4bd60`,
//!      `?WerUnattendedSetup@@YAXXZ`): confirms identical `RegGetValueW`
//!      (`RRF_RT_DWORD = 0x18`), `CSettings::SetDefaultConsent` (`0x37128`,
//!      `1..=4`, `KEY_WRITE | KEY_WOW64_64KEY`), and `CSettings::SetWerDisabled`
//!      (`0x4afe0`, boolean `0`/`1`, `KEY_WRITE | KEY_WOW64_64KEY`).
//!
//! # Scope and withheld exports
//! - Strictly guest-local: accesses only guest `HKLM` registry keys via
//!   `crate::advapi32`. Produces real observable guest state for
//!   `WerpIsDisabled` and `WerpGetReportConsent` without touching host
//!   identity, host filesystem, or host policy.
//! - `sysprep399` handles machine-store cleanup and generalization.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr;

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegGetValueW, RegSetValueExW,
};
use crate::strings::to_wide_z;
use crate::types::err::ERROR_SUCCESS;
use crate::types::HANDLE;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;

const REG_OPTION_NON_VOLATILE: u32 = 0;
const REG_DWORD: u32 = 4;
// KEY_WRITE (0x0002_0006) | KEY_WOW64_64KEY (0x0000_0100), matching retail
// CSettings::SetDefaultConsent and CSettings::SetWerDisabled (`movl $0x20106`).
const KEY_WRITE_64: u32 = 0x0002_0106;
// RRF_RT_DWORD = RRF_RT_REG_BINARY (0x08) | RRF_RT_REG_DWORD (0x10), matching
// retail WerUnattendedSetup (`movl $0x18, %r9d`).
const RRF_RT_DWORD: u32 = 0x0000_0018;

const WER_SETTINGS_SUBKEY: &str = "Software\\Microsoft\\Windows\\Windows Error Reporting";
const WER_CONSENT_SUBKEY: &str = "Software\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
const WER_SYSPREP_LOCK_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
const UNATTEND_WER_SUBKEY: &str =
    "Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting";
const UNATTEND_CONSENT_SUBKEY: &str =
    "Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting\\Consent";

const VALUE_DEFAULT_CONSENT: &str = "DefaultConsent";
const VALUE_DISABLE_WER: &str = "DisableWER";
const VALUE_DISABLED: &str = "Disabled";

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

unsafe fn query_unattend_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_z = to_wide_z(subkey);
    let val_z = to_wide_z(value_name);
    let mut buf = [0u8; 4];
    let mut cb: u32 = 4;
    let rc = RegGetValueW(
        HKEY_LOCAL_MACHINE,
        sub_z.as_ptr(),
        val_z.as_ptr(),
        RRF_RT_DWORD,
        ptr::null_mut(),
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if rc == ERROR_SUCCESS && cb == 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

unsafe fn write_hklm_dword(subkey: &str, value_name: &str, value: u32) {
    let sub_z = to_wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        sub_z.as_ptr(),
        0,
        ptr::null_mut(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE_64,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if rc != ERROR_SUCCESS || hkey.is_null() {
        return;
    }
    let _guard = RegKeyGuard(hkey);
    let val_z = to_wide_z(value_name);
    let bytes = value.to_le_bytes();
    let _ = RegSetValueExW(
        hkey,
        val_z.as_ptr(),
        0,
        REG_DWORD,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
}

/// `WerSysprepSpecialize` (`wer.dll` `10.0.10240.18519` ord `#3`, RVA `0x05560`,
/// `?WerSysprepSpecialize@@YAKXZ`).
///
/// Deletes guest `HKLM\Software\Microsoft\Windows\Windows Error Reporting\SysprepLock`
/// via `RegDeleteKeyW` and unconditionally returns `ERROR_SUCCESS` (`0`).
pub unsafe extern "win64" fn WerSysprepSpecialize() -> u32 {
    let sub_z = to_wide_z(WER_SYSPREP_LOCK_SUBKEY);
    let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, sub_z.as_ptr());
    ERROR_SUCCESS
}

/// `WerUnattendedSetup` (`wer.dll` `10.0.10240.18519` ord `#4`, RVA `0x056c0`;
/// `10.0.26100.712` ord `#3`, RVA `0x4bd60`; `?WerUnattendedSetup@@YAXXZ`).
///
/// Applies guest unattended setup WER configuration under
/// `HKLM\Software\Microsoft\Windows NT\CurrentVersion\UnattendSettings\Windows Error Reporting`:
/// - Copies `Consent\DefaultConsent` (validated to `1..=4`) to guest
///   `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent\DefaultConsent`.
/// - Copies `DisableWER` (normalized to `0` or `1`) to guest
///   `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Disabled`.
pub unsafe extern "win64" fn WerUnattendedSetup() {
    if let Some(consent) = query_unattend_dword(UNATTEND_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT) {
        if (1..=4).contains(&consent) {
            write_hklm_dword(WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT, consent);
        }
    }

    if let Some(disable_wer) = query_unattend_dword(UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER) {
        let normalized = u32::from(disable_wer != 0);
        write_hklm_dword(WER_SETTINGS_SUBKEY, VALUE_DISABLED, normalized);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::super::{
        WerReportCloseHandle, WerReportCreate, WerpGetReportConsent, WerpIsDisabled,
        WER_CONSENT_NOT_ASKED, WER_REPORT_APPLICATION_CRASH, WER_REPORT_INFORMATION,
    };
    use super::*;
    use crate::advapi32::{
        RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegOverridePredefKey, RegQueryValueExW,
    };
    use crate::types::err::ERROR_FILE_NOT_FOUND;
    use crate::types::{BOOL, FALSE, S_OK, TRUE};

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_OPTION_VOLATILE: u32 = 1;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const REG_QWORD: u32 = 11;

    const WER_POLICY_CONSENT_SUBKEY: &str =
        "Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\Consent";

    struct IsolatedHive {
        root: HANDLE,
        name: Vec<u16>,
    }

    impl IsolatedHive {
        unsafe fn new(root: HANDLE) -> Self {
            Self::with_options(root, REG_OPTION_NON_VOLATILE)
        }

        unsafe fn with_options(root: HANDLE, options: u32) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let name = to_wide_z(&format!(
                "WerConfig394TestHive_{:x}_{pid}_{seq}",
                root as usize
            ));
            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    name.as_ptr(),
                    0,
                    ptr::null_mut(),
                    options,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1); // REG_CREATED_NEW_KEY
            let guard = Self { root, name };
            assert_eq!(RegOverridePredefKey(root, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            guard
        }
    }

    impl Drop for IsolatedHive {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(self.root, ptr::null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.name.as_ptr());
            }
        }
    }

    struct ReportGuard(HANDLE);

    impl Drop for ReportGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WerReportCloseHandle(self.0);
                }
            }
        }
    }

    unsafe fn create_key(root: HANDLE, subkey: &str, options: u32) {
        let sub_z = to_wide_z(subkey);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                ptr::null_mut(),
                options,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
    }

    unsafe fn set_raw_value(root: HANDLE, subkey: &str, value: &str, ty: u32, data: &[u8]) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                ptr::null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        let _guard = RegKeyGuard(hkey);
        assert_eq!(
            RegSetValueExW(hkey, val_z.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_dword(root: HANDLE, subkey: &str, value: &str, val: u32) {
        set_raw_value(root, subkey, value, REG_DWORD, &val.to_le_bytes());
    }

    unsafe fn del_value(root: HANDLE, subkey: &str, value: &str) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let mut hkey: HANDLE = ptr::null_mut();
        if RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey) == ERROR_SUCCESS {
            let _guard = RegKeyGuard(hkey);
            let _ = RegDeleteValueW(hkey, val_z.as_ptr());
        }
    }

    unsafe fn key_exists(root: HANDLE, subkey: &str) -> bool {
        let sub_z = to_wide_z(subkey);
        let mut hkey: HANDLE = ptr::null_mut();
        let rc = RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_READ, &mut hkey);
        if rc == ERROR_SUCCESS {
            let _ = RegCloseKey(hkey);
            true
        } else {
            assert_eq!(rc, ERROR_FILE_NOT_FOUND);
            false
        }
    }

    unsafe fn query_reg_value(root: HANDLE, subkey: &str, value: &str) -> Option<(u32, Vec<u8>)> {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let mut hkey: HANDLE = ptr::null_mut();
        if RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let _guard = RegKeyGuard(hkey);
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        if RegQueryValueExW(
            hkey,
            val_z.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            ptr::null_mut(),
            &mut len,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let mut cap = len;
        if RegQueryValueExW(
            hkey,
            val_z.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut cap,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        buf.truncate(cap as usize);
        Some((ty, buf))
    }

    unsafe fn query_dword(root: HANDLE, subkey: &str, value: &str) -> Option<u32> {
        let (ty, data) = query_reg_value(root, subkey, value)?;
        if ty == REG_DWORD && data.len() == 4 {
            Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
        } else {
            None
        }
    }

    unsafe fn create_test_report() -> ReportGuard {
        let mut info = WER_REPORT_INFORMATION {
            dwSize: std::mem::size_of::<WER_REPORT_INFORMATION>() as u32,
            hProcess: ptr::null_mut(),
            wzConsentKey: [0; 64],
            wzFriendlyEventName: [0; 128],
            wzApplicationName: [0; 128],
            wzApplicationPath: [0; 260],
            wzDescription: [0; 512],
            hwndParent: ptr::null_mut(),
        };
        for (i, u) in "UnitConfig394".encode_utf16().enumerate() {
            info.wzConsentKey[i] = u;
        }
        for (i, u) in "C:\\Apps\\unit_config394.exe".encode_utf16().enumerate() {
            info.wzApplicationName[i] = u;
        }
        let ev = to_wide_z("APPCRASH");
        let mut h: HANDLE = ptr::null_mut();
        assert_eq!(
            WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, &info, &mut h),
            S_OK
        );
        ReportGuard(h)
    }

    #[test]
    fn sysprep_specialize_deletes_lock_and_unblocks_werp_is_disabled() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            // Clean baseline: not disabled.
            let mut disabled: BOOL = TRUE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            // Create SysprepLock (with a value inside) plus a sibling Consent setting.
            set_dword(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY, "LockMarker", 1);
            set_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT, 2);
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));

            // Both global and per-report WerpIsDisabled observe SysprepLock.
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);

            // WerSysprepSpecialize deletes SysprepLock and returns ERROR_SUCCESS.
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            // Sibling key/value remains untouched.
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(2)
            );

            // WerpIsDisabled now reports enabled for both NULL and live report handles.
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            // Idempotent when SysprepLock is already absent.
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
        }
    }

    #[test]
    fn sysprep_specialize_is_non_recursive_and_hklm_only() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);

            let nested = format!("{WER_SYSPREP_LOCK_SUBKEY}\\Nested");
            create_key(HKEY_LOCAL_MACHINE, &nested, REG_OPTION_NON_VOLATILE);
            create_key(
                HKEY_CURRENT_USER,
                WER_SYSPREP_LOCK_SUBKEY,
                REG_OPTION_NON_VOLATILE,
            );

            // Retail WerSysprepSpecialize calls RegDeleteKeyW (non-recursive) and
            // returns ERROR_SUCCESS even when deletion fails due to subkeys.
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            assert!(key_exists(HKEY_LOCAL_MACHINE, &nested));
            let mut disabled: BOOL = FALSE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);

            // Remove child subkey, then specialize succeeds in clearing SysprepLock.
            let nested_z = to_wide_z(&nested);
            assert_eq!(RegDeleteKeyW(HKEY_LOCAL_MACHINE, nested_z.as_ptr()), ERROR_SUCCESS);
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            // HKCU SysprepLock was never touched.
            assert!(key_exists(HKEY_CURRENT_USER, WER_SYSPREP_LOCK_SUBKEY));
        }
    }

    #[test]
    fn unattended_setup_copies_default_consent_range_and_respects_policy_precedence() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            for consent in 1u32..=4u32 {
                set_dword(
                    HKEY_LOCAL_MACHINE,
                    UNATTEND_CONSENT_SUBKEY,
                    VALUE_DEFAULT_CONSENT,
                    consent,
                );
                WerUnattendedSetup();

                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                    Some(consent)
                );
                // Source UnattendSettings value is preserved (read-only input).
                assert_eq!(
                    query_dword(
                        HKEY_LOCAL_MACHINE,
                        UNATTEND_CONSENT_SUBKEY,
                        VALUE_DEFAULT_CONSENT
                    ),
                    Some(consent)
                );
                // Real observable guest WerpGetReportConsent reflects the copied value.
                let mut observed: u32 = 99;
                assert_eq!(
                    WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut observed),
                    S_OK
                );
                assert_eq!(observed, consent);
            }

            // WerUnattendedSetup never writes to HKLM Policies and honors policy precedence.
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_POLICY_CONSENT_SUBKEY));
            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_POLICY_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                2,
            );
            set_dword(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                4,
            );
            WerUnattendedSetup();
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(4)
            );
            assert_eq!(
                query_dword(
                    HKEY_LOCAL_MACHINE,
                    WER_POLICY_CONSENT_SUBKEY,
                    VALUE_DEFAULT_CONSENT
                ),
                Some(2)
            );
            let mut observed: u32 = 0;
            assert_eq!(
                WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut observed),
                S_OK
            );
            assert_eq!(observed, 2);
        }
    }

    #[test]
    fn unattended_setup_rejects_invalid_values_and_accepts_four_byte_binary() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            // Absent UnattendSettings creates no destination WER keys.
            WerUnattendedSetup();
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY));
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));

            // Out-of-range DefaultConsent values (0, 5, u32::MAX) must not create Consent key.
            for bad in [0u32, 5u32, u32::MAX] {
                set_dword(
                    HKEY_LOCAL_MACHINE,
                    UNATTEND_CONSENT_SUBKEY,
                    VALUE_DEFAULT_CONSENT,
                    bad,
                );
                WerUnattendedSetup();
                assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));
            }

            // Pre-populate valid destination settings and verify bad inputs never overwrite them.
            set_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT, 2);
            set_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED, 0);

            // REG_SZ values rejected.
            let sz_two: Vec<u8> = to_wide_z("2")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            let sz_one: Vec<u8> = to_wide_z("1")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            set_raw_value(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                REG_SZ,
                &sz_two,
            );
            set_raw_value(
                HKEY_LOCAL_MACHINE,
                UNATTEND_WER_SUBKEY,
                VALUE_DISABLE_WER,
                REG_SZ,
                &sz_one,
            );
            WerUnattendedSetup();
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(2)
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(0)
            );

            // REG_QWORD, short/long REG_BINARY, and malformed 2-byte REG_DWORD rejected.
            let qword_bytes = 3u64.to_le_bytes();
            let bad_payloads: &[(u32, &[u8])] = &[
                (REG_QWORD, &qword_bytes),
                (REG_BINARY, &[3, 0]),
                (REG_BINARY, &[3, 0, 0, 0, 0, 0, 0, 0]),
                (REG_DWORD, &[3, 0]),
            ];
            for &(ty, bytes) in bad_payloads {
                set_raw_value(
                    HKEY_LOCAL_MACHINE,
                    UNATTEND_CONSENT_SUBKEY,
                    VALUE_DEFAULT_CONSENT,
                    ty,
                    bytes,
                );
                set_raw_value(
                    HKEY_LOCAL_MACHINE,
                    UNATTEND_WER_SUBKEY,
                    VALUE_DISABLE_WER,
                    ty,
                    bytes,
                );
                WerUnattendedSetup();
                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                    Some(2)
                );
                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                    Some(0)
                );
            }

            // 4-byte REG_BINARY is accepted by retail RRF_RT_DWORD (0x18) and written as REG_DWORD.
            set_raw_value(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                REG_BINARY,
                &3u32.to_le_bytes(),
            );
            set_raw_value(
                HKEY_LOCAL_MACHINE,
                UNATTEND_WER_SUBKEY,
                VALUE_DISABLE_WER,
                REG_BINARY,
                &1u32.to_le_bytes(),
            );
            WerUnattendedSetup();

            assert_eq!(
                query_reg_value(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some((REG_DWORD, 3u32.to_le_bytes().to_vec()))
            );
            assert_eq!(
                query_reg_value(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some((REG_DWORD, 1u32.to_le_bytes().to_vec()))
            );

            let mut consent: u32 = 0;
            assert_eq!(
                WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 3);
            let mut disabled: BOOL = FALSE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);
        }
    }

    #[test]
    fn unattended_setup_disable_wer_normalization_reenable_and_independence() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            // Invalid DefaultConsent does not prevent DisableWER from applying.
            // Any non-zero DisableWER normalizes to REG_DWORD 1.
            set_dword(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                99,
            );
            set_dword(HKEY_LOCAL_MACHINE, UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER, 7);
            WerUnattendedSetup();

            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(1)
            );
            let mut disabled: BOOL = FALSE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);

            // DisableWER == 0 explicitly writes Disabled = 0, re-enabling WER.
            set_dword(HKEY_LOCAL_MACHINE, UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER, 0);
            WerUnattendedSetup();
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(0)
            );
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            // Missing DisableWER leaves existing Disabled untouched while updating DefaultConsent.
            set_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED, 1);
            del_value(HKEY_LOCAL_MACHINE, UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER);
            set_dword(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                4,
            );
            WerUnattendedSetup();
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(1)
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(4)
            );
        }
    }

    #[test]
    fn unattended_setup_and_sysprep_specialize_combined_and_volatile_hklm() {
        unsafe {
            {
                let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
                let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
                let report = create_test_report();

                create_key(
                    HKEY_LOCAL_MACHINE,
                    WER_SYSPREP_LOCK_SUBKEY,
                    REG_OPTION_NON_VOLATILE,
                );
                set_dword(
                    HKEY_LOCAL_MACHINE,
                    UNATTEND_CONSENT_SUBKEY,
                    VALUE_DEFAULT_CONSENT,
                    3,
                );
                set_dword(HKEY_LOCAL_MACHINE, UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER, 0);

                // Unattended setup configures consent & Disabled=0, leaving SysprepLock active.
                WerUnattendedSetup();
                assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
                let mut consent: u32 = 0;
                assert_eq!(
                    WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut consent),
                    S_OK
                );
                assert_eq!(consent, 3);
                let mut disabled: BOOL = FALSE;
                assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
                assert_eq!(disabled, TRUE);

                // Specialize clears SysprepLock; WER is now enabled while preserving settings.
                assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
                assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
                assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
                assert_eq!(disabled, FALSE);
                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                    Some(3)
                );
                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                    Some(0)
                );
            }

            // Under a volatile HKLM override, non-volatile key creation fails cleanly
            // with ERROR_CHILD_MUST_BE_VOLATILE without panicking or creating partial keys.
            {
                let _hklm = IsolatedHive::with_options(HKEY_LOCAL_MACHINE, REG_OPTION_VOLATILE);
                let sub_z = to_wide_z(UNATTEND_CONSENT_SUBKEY);
                let mut hkey: HANDLE = ptr::null_mut();
                assert_eq!(
                    RegCreateKeyExW(
                        HKEY_LOCAL_MACHINE,
                        sub_z.as_ptr(),
                        0,
                        ptr::null_mut(),
                        REG_OPTION_VOLATILE,
                        KEY_ALL_ACCESS,
                        ptr::null_mut(),
                        &mut hkey,
                        ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                let val_z = to_wide_z(VALUE_DEFAULT_CONSENT);
                let bytes = 3u32.to_le_bytes();
                assert_eq!(
                    RegSetValueExW(hkey, val_z.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
                    ERROR_SUCCESS
                );
                assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

                WerUnattendedSetup();
                assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY));
                assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));
            }
        }
    }
}
