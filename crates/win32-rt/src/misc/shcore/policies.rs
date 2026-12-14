//! SHCORE #190 and #191. Policy types, constraints and priority from ReactOS
//! dll/win32/shlwapi/policy.cpp, Copyright 2026 Katayama Hirofumi MZ,
//! and sdk/include/reactos/shlguid_undoc.h. Additional Explorer identifiers
//! and size-query semantics from Geoff Chappell's Windows Policy Identifiers
//! and SHWindowsPolicyGetValue. Only reads the guest registry.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::RegGetValueW;
use crate::com::{guid, Guid};
use crate::misc::shell32::accessible;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null_mut};

const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const SHELL: &str = r"Software\Policies\Microsoft\Windows\Explorer";
const ATTACHMENTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Attachments";
const ASSOCIATIONS: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Associations";
const MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const USER: HANDLE = 0x8000_0001usize as HANDLE;
const UNEXPECTED: HRESULT = 0x8000_ffffu32 as _;
const MISMATCH: HRESULT = 0x8007_065du32 as _;

#[derive(Clone, Copy)]
enum Constraint {
    Boolean,
    Selection,
    Risk,
    Text,
}

#[derive(Clone, Copy)]
struct Rule(Guid, &'static str, &'static str, Constraint);
use Constraint::*;

const DEFAULT_LIBRARIES_LOCATION: Guid = guid("b306baa3-3afa-4664-8cfa-900446d72749");

const RULES: &[Rule] = &[
    Rule(DEFAULT_LIBRARIES_LOCATION, SHELL, "DefaultLibrariesLocation", Text),
    Rule(
        guid("1ff8f603-056a-4f52-89cc-82ad1ca1c19a"),
        EXPLORER,
        "UsePathEnvVarForCommandTemplates",
        Boolean,
    ),
    Rule(
        guid("4fc60822-47af-4bee-a7da-c99a6e8e5d8d"),
        EXPLORER,
        "PreXPSP2ShellProtocolBehavior",
        Boolean,
    ),
    Rule(
        guid("b3ab7d3b-698f-401e-bf89-30023335a267"),
        EXPLORER,
        "CompareJunctionness",
        Boolean,
    ),
    Rule(
        guid("ecf90404-f38c-44fe-9f1b-02a72baf603c"),
        ATTACHMENTS,
        "ScanWithAntiVirus",
        Selection,
    ),
    Rule(
        guid("ecf90405-f38c-44fe-9f1b-02a72baf603c"),
        ATTACHMENTS,
        "SaveZoneInformation",
        Selection,
    ),
    Rule(
        guid("ecf90406-f38c-44fe-9f1b-02a72baf603c"),
        ATTACHMENTS,
        "UseTrustedHandlers",
        Selection,
    ),
    Rule(
        guid("ecf90408-f38c-44fe-9f1b-02a72baf603c"),
        ATTACHMENTS,
        "HideZoneInfoOnProperties",
        Boolean,
    ),
    Rule(
        guid("ecf90409-f38c-44fe-9f1b-02a72baf603c"),
        ASSOCIATIONS,
        "DefaultFileTypeRisk",
        Risk,
    ),
    Rule(
        guid("ecf9040a-f38c-44fe-9f1b-02a72baf603c"),
        ASSOCIATIONS,
        "HighRiskFileTypes",
        Text,
    ),
    Rule(
        guid("ecf9040b-f38c-44fe-9f1b-02a72baf603c"),
        ASSOCIATIONS,
        "ModRiskFileTypes",
        Text,
    ),
    Rule(
        guid("ecf9040c-f38c-44fe-9f1b-02a72baf603c"),
        ASSOCIATIONS,
        "LowRiskFileTypes",
        Text,
    ),
    Rule(
        guid("050efc52-18c2-4903-9a9f-b027f45a1c65"),
        SHELL,
        "NoSystraySystemPromotion",
        Boolean,
    ),
    Rule(
        guid("05278948-270a-43ec-a3db-fa984146cca1"),
        EXPLORER,
        "NoInplaceSharing",
        Boolean,
    ),
    Rule(
        guid("056522bb-b3fa-4b86-9c1d-f2df3bddfb07"),
        SHELL,
        "NoPinningToDestinations",
        Boolean,
    ),
    Rule(
        guid("095e1984-0218-4b38-8dac-5bcfb993c494"),
        EXPLORER,
        "HideSCAVolume",
        Boolean,
    ),
    Rule(
        guid("4bf2c693-2a9a-48f8-89a6-0a778f7b1d7d"),
        SHELL,
        "NoWindowMinimizingShortcuts",
        Boolean,
    ),
    Rule(
        guid("7730f1f5-79f1-4ee9-bf42-3a601bc2214d"),
        EXPLORER,
        "HideSCAPower",
        Boolean,
    ),
    Rule(
        guid("7f439a57-91d5-44ba-8b4d-c53e7a9c4ff3"),
        SHELL,
        "NoRemoteDestinations",
        Boolean,
    ),
    Rule(
        guid("99431419-3869-4970-9aa5-1c5ea306dd79"),
        SHELL,
        "NoPinningToTaskbar",
        Boolean,
    ),
    Rule(
        guid("a9ea41a7-4ea4-4776-8c1e-aa06a25160f9"),
        EXPLORER,
        "NoRun",
        Boolean,
    ),
    Rule(
        guid("e8318a5b-80c3-4bf1-940e-5e04e6c3c8f7"),
        EXPLORER,
        "NoSearchInternetInStartMenu",
        Boolean,
    ),
];

fn status(code: u32) -> HRESULT {
    (0x8007_0000 | (code & 0xffff)) as HRESULT
}

fn valid_value(kind: Constraint, bytes: &[u8]) -> bool {
    if matches!(kind, Text) {
        return bytes.len() >= 2 && bytes.len() & 1 == 0;
    }
    let Ok(raw) = bytes.try_into() else {
        return false;
    };
    let number = u32::from_le_bytes(raw);
    match kind {
        Boolean => number <= 1,
        Selection => (1..=3).contains(&number),
        Risk => (0x1806..=0x1808).contains(&number),
        Text => false,
    }
}

unsafe fn read(rule: &Rule, roots: [HANDLE; 2], data: LPVOID, bytes: *mut DWORD) -> HRESULT {
    if !bytes.is_null() && !accessible(bytes, 1, true) {
        return E_POINTER;
    }
    let capacity = if bytes.is_null() || data.is_null() {
        0
    } else {
        bytes.read_unaligned()
    };
    let path = to_wide_z(rule.1);
    let name = to_wide_z(rule.2);
    let flags = if matches!(rule.3, Text) { 2 } else { 0x18 }; // RRF_RT_REG_SZ / RRF_RT_DWORD
    let get = |key, buffer, size| {
        RegGetValueW(
            key,
            path.as_ptr(),
            name.as_ptr(),
            flags,
            null_mut(),
            buffer,
            size,
        )
    };
    // Only a missing machine setting permits a per-user fallback. A
    // malformed machine setting remains an error, even for a size query.
    let mut need = 0;
    let machine = get(roots[0], null_mut(), &mut need);
    let root = match machine {
        0 => roots[0],
        err::ERROR_FILE_NOT_FOUND => {
            let result = get(roots[1], null_mut(), &mut need);
            if result != 0 {
                return status(result);
            }
            roots[1]
        }
        code => return status(code),
    };
    if !bytes.is_null() {
        bytes.write_unaligned(need);
    }
    if data.is_null() {
        return S_OK;
    }
    if capacity < need {
        return status(err::ERROR_MORE_DATA);
    }
    if !accessible(data.cast::<u8>(), need as usize, true) {
        return E_POINTER;
    }
    // A registry write may race the first size query. Stage the result so
    // a changed value or invalid range cannot overrun the caller's buffer.
    let mut staged = Vec::<u8>::new();
    if staged.try_reserve_exact(need as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    staged.resize(need as usize, 0);
    let result = get(root, staged.as_mut_ptr().cast(), &mut need);
    if !bytes.is_null() {
        bytes.write_unaligned(need);
    }
    if result != 0 {
        return status(result);
    }
    staged.truncate(need as usize);
    if !valid_value(rule.3, &staged) {
        return MISMATCH;
    }
    copy_nonoverlapping(staged.as_ptr(), data.cast(), staged.len());
    S_OK
}

pub(super) unsafe extern "win64" fn SHWindowsPolicyGetValue(
    id: *const Guid,
    data: LPVOID,
    bytes: *mut DWORD,
) -> HRESULT {
    if !accessible(id, 1, false) {
        return E_POINTER;
    }
    let id = id.read_unaligned();
    let Some(rule) = RULES.iter().find(|r| r.0 == id) else {
        return UNEXPECTED;
    };
    read(rule, [MACHINE, USER], data, bytes)
}

pub(crate) fn library_policy_enabled() -> bool {
    let mut path = [0u16; 260];
    let mut size = std::mem::size_of_val(&path) as DWORD;
    let hr = unsafe {
        SHWindowsPolicyGetValue(&DEFAULT_LIBRARIES_LOCATION, path.as_mut_ptr().cast(), &mut size)
    };
    hr >= 0 && size >= 2
}

pub(super) unsafe extern "win64" fn SHWindowsPolicy(id: *const Guid) -> BOOL {
    let mut value = 0u32;
    let mut len = 4;
    let hr = SHWindowsPolicyGetValue(id, (&raw mut value).cast(), &mut len);
    (hr == S_OK && len == 4 && value != 0) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32 as reg;

    struct TempKey {
        name: Vec<u16>,
        handle: HANDLE,
    }
    impl TempKey {
        unsafe fn new(suffix: &str) -> Self {
            let name = to_wide_z(&format!(
                r"Software\ShellPolicyTest{}-{suffix}",
                std::process::id()
            ));
            let mut handle = null_mut();
            let mut disposition = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    USER,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut handle,
                    &mut disposition
                ),
                0
            );
            assert_eq!(disposition, 1);
            Self { name, handle }
        }

        unsafe fn set(&self, kind: u32, bytes: &[u8]) {
            assert_eq!(
                reg::RegSetValueExW(
                    self.handle,
                    to_wide_z("Enabled").as_ptr(),
                    0,
                    kind,
                    bytes.as_ptr(),
                    bytes.len() as u32
                ),
                0
            );
        }
    }
    impl Drop for TempKey {
        fn drop(&mut self) {
            unsafe {
                reg::RegCloseKey(self.handle);
                reg::RegDeleteTreeW(USER, self.name.as_ptr());
            }
        }
    }

    #[test]
    fn shell_policy_precedence_size_queries_and_invalid_ranges() {
        unsafe {
            let first = TempKey::new("machine");
            let second = TempKey::new("user");
            let roots = [first.handle, second.handle];
            let rule = Rule(Guid::ZERO, "", "Enabled", Boolean);
            let mut raw = [0xaau8; 7];
            let out = raw.as_mut_ptr().add(1).cast();
            let mut size = 4u32;
            assert_eq!(
                read(&rule, roots, out, &mut size),
                status(err::ERROR_FILE_NOT_FOUND)
            );
            second.set(4, &1u32.to_le_bytes());
            assert_eq!(read(&rule, roots, null_mut(), &mut size), S_OK);
            assert_eq!(size, 4);
            size = 2;
            assert_eq!(
                read(&rule, roots, out, &mut size),
                status(err::ERROR_MORE_DATA)
            );
            assert_eq!(size, 4);
            assert_eq!(
                read(&rule, roots, out, null_mut()),
                status(err::ERROR_MORE_DATA)
            );
            assert_eq!(raw, [0xaa; 7]);
            assert_eq!(read(&rule, roots, out, &mut size), S_OK);
            assert_eq!(raw, [0xaa, 1, 0, 0, 0, 0xaa, 0xaa]);
            first.set(4, &2u32.to_le_bytes());
            assert_eq!(read(&rule, roots, out, &mut size), MISMATCH);
            assert_eq!(raw[1], 1);
            first.set(4, &0u32.to_le_bytes());
            assert_eq!(read(&rule, roots, out, &mut size), S_OK);
            assert_eq!(raw[1], 0);
            assert_eq!(
                SHWindowsPolicyGetValue(&Guid::ZERO, out, &mut size),
                UNEXPECTED
            );
            assert_eq!(SHWindowsPolicy(&Guid::ZERO), FALSE);
        }
    }

    #[test]
    fn shell_policy_constrains_only_declared_types() {
        assert!(valid_value(Selection, &3u32.to_le_bytes()));
        assert!(!valid_value(Selection, &[0; 4]));
        assert!(valid_value(Risk, &0x1806u32.to_le_bytes()));
        assert!(!valid_value(Risk, &0x1809u32.to_le_bytes()));
        assert!(valid_value(Text, &[65, 0, 0, 0]));
        assert!(!valid_value(Text, &[65]));
        for (i, rule) in RULES.iter().enumerate() {
            assert!(!RULES[..i].iter().any(|r| r.0 == rule.0));
        }
    }
}
