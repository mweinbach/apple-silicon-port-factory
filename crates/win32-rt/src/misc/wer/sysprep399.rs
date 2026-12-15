//! Guest-local `wer.dll` Sysprep cleanup and generalization callbacks
//! (`WerSysprepCleanup`, `WerSysprepGeneralize`).
//!
//! # Static ABI & behavioral evidence
//! Verified independently via read-only PE export/version/RSDS inspection,
//! PDB public symbol decoding (`llvm-pdbutil dump -publics`), and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and RSDS-matched `Wer.pdb` files:
//!
//! 1. **Windows 10 (`10.0.10240.18519`) x64 `wer.dll`** (MSDL key
//!    `5E5F690Ca0000`, SHA-256
//!    `120cd337dd3a3a80a486758cc1bbc2ffd3ef7afa63a06dfcb879430438d36af6`;
//!    RSDS `Wer.pdb` `B8489DB7F9B646C894B809DC3161F32B1`):
//!    - `WerSysprepCleanup` (ord `#1`, RVA `0x05590`,
//!      `?WerSysprepCleanup@@YAKXZ` -> `DWORD WerSysprepCleanup(void)`):
//!      initializes `CReportQueue` and `CReportArchive` machine stores via
//!      `CReportStore::InitMachineStore(0, 0)` and clears each via
//!      `CReportStore::Prune(0, 0, NULL, NULL)`. Performs no registry writes
//!      and unconditionally returns `ERROR_SUCCESS` (`0`).
//!    - `WerSysprepGeneralize` (ord `#2`, RVA `0x052a0`,
//!      `?WerSysprepGeneralize@@YAKXZ` -> `DWORD WerSysprepGeneralize(void)`):
//!      1. Creates volatile
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting\SysprepLock`
//!         via `RegCreateKeyExW(HKEY_LOCAL_MACHINE, ..., 0, NULL,
//!         REG_OPTION_VOLATILE (1), KEY_CREATE_SUB_KEY | KEY_WOW64_64KEY (0x104),
//!         NULL, &hkey, NULL)`, closing `hkey` on success and ignoring errors.
//!      2. Clears machine `CReportQueue` and `CReportArchive` stores via
//!         `InitMachineStore(0, 0)` + `Prune(0, 0, NULL, NULL)`.
//!      3. Opens existing `HKLM\SOFTWARE\Microsoft\SQMClient` via
//!         `RegOpenKeyExW(HKEY_LOCAL_MACHINE, ..., 0, KEY_SET_VALUE (2), &hkey)`;
//!         if opened with a non-null handle, calls `RegDeleteValueW(hkey,
//!         L"MachineID")` and closes `hkey`.
//!      4. Opens existing
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent`
//!         via `RegOpenKeyExW(HKEY_LOCAL_MACHINE, ..., 0, KEY_SET_VALUE (2),
//!         &hkey)`; if opened with a non-null handle, calls
//!         `RegDeleteValueW(hkey, L"NewUserDefaultConsent")` and closes `hkey`.
//!      5. Unconditionally returns `ERROR_SUCCESS` (`0`).
//!
//! 2. **Windows 11 (`10.0.26100.712`) x64 `wer.dll`** (MSDL key
//!    `4389CF4Aec000`, SHA-256
//!    `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`;
//!    RSDS `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!    - `WerSysprepCleanup` (ord `#1`, RVA `0x4bb90`,
//!      `?WerSysprepCleanup@@YAKXZ`): calls `CReportQueue::InitMachineStore` +
//!      `CReportStore::ClearStore` and `CReportArchive::InitMachineStore` +
//!      `CReportStore::ClearStore` (`Prune(0, 0)`), touches no registry keys,
//!      and unconditionally returns `ERROR_SUCCESS` (`0`).
//!    - `WerSysprepGeneralize` (ord `#2`, RVA `0x4bc40`,
//!      `?WerSysprepGeneralize@@YAKXZ`): confirms identical sequence:
//!      1. `RegCreateKeyExW` for volatile
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting\SysprepLock`
//!         with `REG_OPTION_VOLATILE` (`1`) and `KEY_CREATE_SUB_KEY |
//!         KEY_WOW64_64KEY` (`0x104`), closing the handle immediately.
//!      2. Clears machine `CReportQueue` and `CReportArchive` via
//!         `InitMachineStore` + `ClearStore`.
//!      3. Calls internal helper at RVA `0x4aed8`, which opens
//!         `HKLM\SOFTWARE\Microsoft\SQMClient` with `KEY_SET_VALUE` (`2`) to
//!         delete `MachineID`, then opens
//!         `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent`
//!         with `KEY_SET_VALUE` (`2`) to delete `NewUserDefaultConsent`.
//!      4. Unconditionally returns `ERROR_SUCCESS` (`0`).
//!
//! # Guest isolation & nonvolatile ancestors
//! - Strictly guest-local: touches only guest `HKLM` registry keys via
//!   `crate::advapi32` and delegates guest machine report store deletion to
//!   `super::purge_owned_machine_reports()`. Never accesses host identity,
//!   host policy, or host files outside owned guest stores.
//! - On a real Windows installation, `HKLM\Software\Microsoft\Windows\Windows
//!   Error Reporting` already exists as a nonvolatile key before Sysprep runs.
//!   In a clean guest registry where ancestors may be absent, we create missing
//!   ancestors up to `Windows Error Reporting` as `REG_OPTION_NON_VOLATILE`
//!   first and then create the leaf `SysprepLock` with `REG_OPTION_VOLATILE`
//!   (falling back to direct volatile creation only if an existing ancestor is
//!   already volatile and rejects nonvolatile creation with
//!   `ERROR_CHILD_MUST_BE_VOLATILE`).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr;

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
};
use crate::strings::to_wide_z;
use crate::types::err::ERROR_SUCCESS;
use crate::types::HANDLE;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;

const REG_OPTION_NON_VOLATILE: u32 = 0;
const REG_OPTION_VOLATILE: u32 = 1;
const ERROR_CHILD_MUST_BE_VOLATILE: u32 = 1021;

// KEY_CREATE_SUB_KEY (0x0004) | KEY_WOW64_64KEY (0x0100), matching retail
// WerSysprepGeneralize (`movl $0x104, 0x28(%rsp)`).
const KEY_CREATE_SUB_KEY_64: u32 = 0x0000_0104;
// KEY_SET_VALUE (0x0002), matching retail WerSysprepGeneralize (`movl $0x2, %r9d`).
const KEY_SET_VALUE: u32 = 0x0000_0002;

const WER_SETTINGS_SUBKEY: &str = "Software\\Microsoft\\Windows\\Windows Error Reporting";
const SYSPREP_LOCK_LEAF: &str = "SysprepLock";
const WER_SYSPREP_LOCK_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";
const WER_CONSENT_SUBKEY: &str = "Software\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
const SQM_CLIENT_SUBKEY: &str = "SOFTWARE\\Microsoft\\SQMClient";

const VALUE_MACHINE_ID: &str = "MachineID";
const VALUE_NEW_USER_DEFAULT_CONSENT: &str = "NewUserDefaultConsent";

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

unsafe fn create_volatile_sysprep_lock() {
    let parent_z = to_wide_z(WER_SETTINGS_SUBKEY);
    let mut parent: HANDLE = ptr::null_mut();
    let parent_rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        parent_z.as_ptr(),
        0,
        ptr::null_mut(),
        REG_OPTION_NON_VOLATILE,
        KEY_CREATE_SUB_KEY_64,
        ptr::null_mut(),
        &mut parent,
        ptr::null_mut(),
    );
    if parent_rc == ERROR_SUCCESS && !parent.is_null() {
        let _parent_guard = RegKeyGuard(parent);
        let leaf_z = to_wide_z(SYSPREP_LOCK_LEAF);
        let mut lock: HANDLE = ptr::null_mut();
        let lock_rc = RegCreateKeyExW(
            parent,
            leaf_z.as_ptr(),
            0,
            ptr::null_mut(),
            REG_OPTION_VOLATILE,
            KEY_CREATE_SUB_KEY_64,
            ptr::null_mut(),
            &mut lock,
            ptr::null_mut(),
        );
        if lock_rc == ERROR_SUCCESS && !lock.is_null() {
            let _lock_guard = RegKeyGuard(lock);
        }
        return;
    }

    if parent_rc == ERROR_CHILD_MUST_BE_VOLATILE {
        let full_z = to_wide_z(WER_SYSPREP_LOCK_SUBKEY);
        let mut lock: HANDLE = ptr::null_mut();
        let lock_rc = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            full_z.as_ptr(),
            0,
            ptr::null_mut(),
            REG_OPTION_VOLATILE,
            KEY_CREATE_SUB_KEY_64,
            ptr::null_mut(),
            &mut lock,
            ptr::null_mut(),
        );
        if lock_rc == ERROR_SUCCESS && !lock.is_null() {
            let _lock_guard = RegKeyGuard(lock);
        }
    }
}

unsafe fn delete_hklm_value(subkey: &str, value_name: &str) {
    let sub_z = to_wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        sub_z.as_ptr(),
        0,
        KEY_SET_VALUE,
        &mut hkey,
    );
    if rc != ERROR_SUCCESS || hkey.is_null() {
        return;
    }
    let _guard = RegKeyGuard(hkey);
    let val_z = to_wide_z(value_name);
    let _ = RegDeleteValueW(hkey, val_z.as_ptr());
}

/// `WerSysprepCleanup` (`wer.dll` `10.0.10240.18519` ord `#1`, RVA `0x05590`;
/// `10.0.26100.712` ord `#1`, RVA `0x4bb90`; `?WerSysprepCleanup@@YAKXZ`).
///
/// Purges owned guest machine report stores without modifying guest registry
/// state and unconditionally returns `ERROR_SUCCESS` (`0`).
pub unsafe extern "win64" fn WerSysprepCleanup() -> u32 {
    super::purge_owned_machine_reports();
    ERROR_SUCCESS
}

/// `WerSysprepGeneralize` (`wer.dll` `10.0.10240.18519` ord `#2`, RVA `0x052a0`;
/// `10.0.26100.712` ord `#2`, RVA `0x4bc40`; `?WerSysprepGeneralize@@YAKXZ`).
///
/// Performs guest-local Sysprep generalization in retail order:
/// 1. Creates volatile guest `HKLM\Software\Microsoft\Windows\Windows Error
///    Reporting\SysprepLock` (with nonvolatile ancestors when missing).
/// 2. Purges owned guest machine report stores via
///    `super::purge_owned_machine_reports()`.
/// 3. Deletes guest `HKLM\SOFTWARE\Microsoft\SQMClient\MachineID` if the key
///    and value exist (never creating the key).
/// 4. Deletes guest
///    `HKLM\Software\Microsoft\Windows\Windows Error Reporting\Consent\NewUserDefaultConsent`
///    if the key and value exist (never creating the key).
/// 5. Unconditionally returns `ERROR_SUCCESS` (`0`).
pub unsafe extern "win64" fn WerSysprepGeneralize() -> u32 {
    create_volatile_sysprep_lock();
    super::purge_owned_machine_reports();
    delete_hklm_value(SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID);
    delete_hklm_value(WER_CONSENT_SUBKEY, VALUE_NEW_USER_DEFAULT_CONSENT);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::super::{
        WerReportCloseHandle, WerReportCreate, WerSysprepSpecialize, WerUnattendedSetup,
        WerpGetReportConsent, WerpIsDisabled, WER_CONSENT_NOT_ASKED,
        WER_REPORT_APPLICATION_CRASH, WER_REPORT_INFORMATION,
    };
    use super::*;
    use crate::advapi32::{
        RegDeleteKeyW, RegDeleteTreeW, RegOverridePredefKey, RegQueryValueExW, RegSetValueExW,
    };
    use crate::types::err::ERROR_FILE_NOT_FOUND;
    use crate::types::{BOOL, FALSE, S_OK, TRUE};

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;

    const WER_POLICY_CONSENT_SUBKEY: &str =
        "Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting\\Consent";
    const UNATTEND_WER_SUBKEY: &str =
        "Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting";
    const UNATTEND_CONSENT_SUBKEY: &str =
        "Software\\Microsoft\\Windows NT\\CurrentVersion\\UnattendSettings\\Windows Error Reporting\\Consent";

    const VALUE_DEFAULT_CONSENT: &str = "DefaultConsent";
    const VALUE_DISABLE_WER: &str = "DisableWER";
    const VALUE_DISABLED: &str = "Disabled";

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
                "WerSysprep399TestHive_{:x}_{pid}_{seq}",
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

    fn wide_z_bytes(s: &str) -> Vec<u8> {
        to_wide_z(s)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    unsafe fn create_key(root: HANDLE, subkey: &str, options: u32) -> u32 {
        let sub_z = to_wide_z(subkey);
        let mut hkey: HANDLE = ptr::null_mut();
        let rc = RegCreateKeyExW(
            root,
            sub_z.as_ptr(),
            0,
            ptr::null_mut(),
            options,
            KEY_ALL_ACCESS,
            ptr::null_mut(),
            &mut hkey,
            ptr::null_mut(),
        );
        if rc == ERROR_SUCCESS {
            assert!(!hkey.is_null());
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
        } else {
            assert!(hkey.is_null());
        }
        rc
    }

    unsafe fn set_raw_value_with_options(
        root: HANDLE,
        subkey: &str,
        options: u32,
        value: &str,
        ty: u32,
        data: &[u8],
    ) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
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
        let _guard = RegKeyGuard(hkey);
        assert_eq!(
            RegSetValueExW(hkey, val_z.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_dword(root: HANDLE, subkey: &str, value: &str, val: u32) {
        set_raw_value_with_options(
            root,
            subkey,
            REG_OPTION_NON_VOLATILE,
            value,
            REG_DWORD,
            &val.to_le_bytes(),
        );
    }

    unsafe fn set_sz(root: HANDLE, subkey: &str, value: &str, text: &str) {
        let bytes = wide_z_bytes(text);
        set_raw_value_with_options(
            root,
            subkey,
            REG_OPTION_NON_VOLATILE,
            value,
            REG_SZ,
            &bytes,
        );
    }

    unsafe fn key_exists(root: HANDLE, subkey: &str) -> bool {
        let sub_z = to_wide_z(subkey);
        let mut hkey: HANDLE = ptr::null_mut();
        let rc = RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_READ, &mut hkey);
        if rc == ERROR_SUCCESS {
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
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
        for (i, u) in "UnitSysprep399".encode_utf16().enumerate() {
            info.wzConsentKey[i] = u;
        }
        for (i, u) in "C:\\Apps\\unit_sysprep399.exe".encode_utf16().enumerate() {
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
    fn sysprep_cleanup_returns_success_without_mutating_registry() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);

            // Empty HKLM stays untouched: no Software/WER keys created.
            assert_eq!(WerSysprepCleanup(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, "Software"));
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));

            // Populated SQM MachineID and Consent NewUserDefaultConsent are preserved.
            let machine_id = "{11111111-2222-3333-4444-555555555555}";
            set_sz(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID, machine_id);
            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_CONSENT_SUBKEY,
                VALUE_NEW_USER_DEFAULT_CONSENT,
                2,
            );

            assert_eq!(WerSysprepCleanup(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            assert_eq!(
                query_reg_value(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID),
                Some((REG_SZ, wide_z_bytes(machine_id)))
            );
            assert_eq!(
                query_dword(
                    HKEY_LOCAL_MACHINE,
                    WER_CONSENT_SUBKEY,
                    VALUE_NEW_USER_DEFAULT_CONSENT
                ),
                Some(2)
            );
            let mut disabled: BOOL = TRUE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            // Pre-existing SysprepLock is also left untouched by cleanup.
            assert_eq!(
                create_key(
                    HKEY_LOCAL_MACHINE,
                    WER_SYSPREP_LOCK_SUBKEY,
                    REG_OPTION_VOLATILE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(WerSysprepCleanup(), ERROR_SUCCESS);
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
        }
    }

    #[test]
    fn sysprep_generalize_creates_volatile_lock_with_nonvolatile_ancestors_when_missing() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            assert!(!key_exists(HKEY_LOCAL_MACHINE, "Software"));
            assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);

            // SysprepLock exists and blocks WerpIsDisabled globally and per-report.
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            let mut disabled: BOOL = FALSE;
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);

            // Absent SQMClient and Consent keys were NOT created.
            assert!(!key_exists(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY));
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));

            // SysprepLock itself is volatile: nonvolatile child fails, volatile child succeeds.
            let nv_child = format!("{WER_SYSPREP_LOCK_SUBKEY}\\NonVolatileChild");
            assert_eq!(
                create_key(HKEY_LOCAL_MACHINE, &nv_child, REG_OPTION_NON_VOLATILE),
                ERROR_CHILD_MUST_BE_VOLATILE
            );
            assert!(!key_exists(HKEY_LOCAL_MACHINE, &nv_child));

            let vol_child = format!("{WER_SYSPREP_LOCK_SUBKEY}\\VolatileChild");
            assert_eq!(
                create_key(HKEY_LOCAL_MACHINE, &vol_child, REG_OPTION_VOLATILE),
                ERROR_SUCCESS
            );
            assert!(key_exists(HKEY_LOCAL_MACHINE, &vol_child));
            let vol_child_z = to_wide_z(&vol_child);
            assert_eq!(
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, vol_child_z.as_ptr()),
                ERROR_SUCCESS
            );

            // Ancestors up to Windows Error Reporting are nonvolatile, so nonvolatile
            // sibling subkeys and WerUnattendedSetup succeed immediately.
            let nv_sibling = format!("{WER_SETTINGS_SUBKEY}\\NonVolatileSibling");
            assert_eq!(
                create_key(HKEY_LOCAL_MACHINE, &nv_sibling, REG_OPTION_NON_VOLATILE),
                ERROR_SUCCESS
            );
            assert!(key_exists(HKEY_LOCAL_MACHINE, &nv_sibling));

            set_dword(
                HKEY_LOCAL_MACHINE,
                UNATTEND_CONSENT_SUBKEY,
                VALUE_DEFAULT_CONSENT,
                3,
            );
            set_dword(HKEY_LOCAL_MACHINE, UNATTEND_WER_SUBKEY, VALUE_DISABLE_WER, 0);
            WerUnattendedSetup();
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(3)
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(0)
            );

            // WerSysprepSpecialize clears SysprepLock and restores WER enabled state.
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert!(!key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);
        }
    }

    #[test]
    fn sysprep_generalize_deletes_sqm_machine_id_and_new_user_default_consent_only() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);

            let machine_id = "{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}";
            set_sz(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID, machine_id);
            set_dword(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, "CEIPEnable", 1);

            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_CONSENT_SUBKEY,
                VALUE_NEW_USER_DEFAULT_CONSENT,
                2,
            );
            set_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT, 3);
            set_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, "CustomConsentKey", 4);
            set_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED, 0);
            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_POLICY_CONSENT_SUBKEY,
                VALUE_NEW_USER_DEFAULT_CONSENT,
                4,
            );

            // Mirror keys/values in HKCU must never be modified.
            set_sz(HKEY_CURRENT_USER, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID, machine_id);
            set_dword(
                HKEY_CURRENT_USER,
                WER_CONSENT_SUBKEY,
                VALUE_NEW_USER_DEFAULT_CONSENT,
                2,
            );
            assert_eq!(
                create_key(
                    HKEY_CURRENT_USER,
                    WER_SYSPREP_LOCK_SUBKEY,
                    REG_OPTION_NON_VOLATILE
                ),
                ERROR_SUCCESS
            );

            assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);

            // SysprepLock created and volatile.
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
            let nv_child = format!("{WER_SYSPREP_LOCK_SUBKEY}\\Probe");
            assert_eq!(
                create_key(HKEY_LOCAL_MACHINE, &nv_child, REG_OPTION_NON_VOLATILE),
                ERROR_CHILD_MUST_BE_VOLATILE
            );

            // HKLM SQMClient key and sibling preserved; MachineID deleted.
            assert!(key_exists(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY));
            assert_eq!(
                query_reg_value(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID),
                None
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, "CEIPEnable"),
                Some(1)
            );

            // HKLM Consent key and siblings preserved; NewUserDefaultConsent deleted.
            assert!(key_exists(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY));
            assert_eq!(
                query_reg_value(
                    HKEY_LOCAL_MACHINE,
                    WER_CONSENT_SUBKEY,
                    VALUE_NEW_USER_DEFAULT_CONSENT
                ),
                None
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, VALUE_DEFAULT_CONSENT),
                Some(3)
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_CONSENT_SUBKEY, "CustomConsentKey"),
                Some(4)
            );
            assert_eq!(
                query_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_SUBKEY, VALUE_DISABLED),
                Some(0)
            );

            // Policies Consent NewUserDefaultConsent is untouched.
            assert_eq!(
                query_dword(
                    HKEY_LOCAL_MACHINE,
                    WER_POLICY_CONSENT_SUBKEY,
                    VALUE_NEW_USER_DEFAULT_CONSENT
                ),
                Some(4)
            );

            // HKCU remained completely untouched.
            assert_eq!(
                query_reg_value(HKEY_CURRENT_USER, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID),
                Some((REG_SZ, wide_z_bytes(machine_id)))
            );
            assert_eq!(
                query_dword(
                    HKEY_CURRENT_USER,
                    WER_CONSENT_SUBKEY,
                    VALUE_NEW_USER_DEFAULT_CONSENT
                ),
                Some(2)
            );
            assert!(key_exists(HKEY_CURRENT_USER, WER_SYSPREP_LOCK_SUBKEY));

            // Case-insensitive value names are also deleted, and repeated calls are idempotent.
            set_sz(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, "machineid", machine_id);
            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_CONSENT_SUBKEY,
                "newuserdefaultconsent",
                3,
            );
            assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);
            assert_eq!(
                query_reg_value(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID),
                None
            );
            assert_eq!(
                query_reg_value(
                    HKEY_LOCAL_MACHINE,
                    WER_CONSENT_SUBKEY,
                    VALUE_NEW_USER_DEFAULT_CONSENT
                ),
                None
            );
            assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);
        }
    }

    #[test]
    fn sysprep_generalize_clears_new_user_default_consent_fallback_in_werp_get_report_consent() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let report = create_test_report();

            set_dword(
                HKEY_LOCAL_MACHINE,
                WER_CONSENT_SUBKEY,
                VALUE_NEW_USER_DEFAULT_CONSENT,
                2,
            );

            let mut consent: u32 = 0;
            assert_eq!(
                WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 2);

            let mut disabled: BOOL = TRUE;
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);

            assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);

            // Deleting NewUserDefaultConsent reverts WerpGetReportConsent to default (1).
            assert_eq!(
                WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 1);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, TRUE);

            // Specialize clears the lock while consent stays at default (1).
            assert_eq!(WerSysprepSpecialize(), ERROR_SUCCESS);
            assert_eq!(WerpIsDisabled(report.0, &mut disabled), S_OK);
            assert_eq!(disabled, FALSE);
            assert_eq!(
                WerpGetReportConsent(report.0, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 1);
        }
    }

    #[test]
    fn sysprep_generalize_handles_volatile_hklm_root_and_existing_lock() {
        unsafe {
            // Volatile HKLM root falls back cleanly to direct volatile SysprepLock creation
            // while still deleting SQM MachineID and Consent NewUserDefaultConsent.
            {
                let _hklm = IsolatedHive::with_options(HKEY_LOCAL_MACHINE, REG_OPTION_VOLATILE);
                let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);

                let machine_id = "{99999999-8888-7777-6666-555555555555}";
                set_raw_value_with_options(
                    HKEY_LOCAL_MACHINE,
                    SQM_CLIENT_SUBKEY,
                    REG_OPTION_VOLATILE,
                    VALUE_MACHINE_ID,
                    REG_SZ,
                    &wide_z_bytes(machine_id),
                );
                set_raw_value_with_options(
                    HKEY_LOCAL_MACHINE,
                    WER_CONSENT_SUBKEY,
                    REG_OPTION_VOLATILE,
                    VALUE_NEW_USER_DEFAULT_CONSENT,
                    REG_DWORD,
                    &2u32.to_le_bytes(),
                );

                assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);
                assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
                assert_eq!(
                    query_reg_value(HKEY_LOCAL_MACHINE, SQM_CLIENT_SUBKEY, VALUE_MACHINE_ID),
                    None
                );
                assert_eq!(
                    query_reg_value(
                        HKEY_LOCAL_MACHINE,
                        WER_CONSENT_SUBKEY,
                        VALUE_NEW_USER_DEFAULT_CONSENT
                    ),
                    None
                );
                let mut disabled: BOOL = FALSE;
                assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
                assert_eq!(disabled, TRUE);
            }

            // Pre-existing volatile intermediate ancestor falls back cleanly too.
            {
                let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
                assert_eq!(
                    create_key(
                        HKEY_LOCAL_MACHINE,
                        "Software\\Microsoft",
                        REG_OPTION_NON_VOLATILE
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(
                    create_key(
                        HKEY_LOCAL_MACHINE,
                        "Software\\Microsoft\\Windows",
                        REG_OPTION_VOLATILE
                    ),
                    ERROR_SUCCESS
                );

                assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);
                assert!(key_exists(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY));
                let mut disabled: BOOL = FALSE;
                assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut disabled), S_OK);
                assert_eq!(disabled, TRUE);
            }

            // Pre-existing SysprepLock key and values are preserved when reopened.
            {
                let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
                set_dword(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY, "Marker", 7);

                assert_eq!(WerSysprepGeneralize(), ERROR_SUCCESS);
                assert_eq!(
                    query_dword(HKEY_LOCAL_MACHINE, WER_SYSPREP_LOCK_SUBKEY, "Marker"),
                    Some(7)
                );
            }
        }
    }
}
