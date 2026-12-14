//! Verified `windows.storage.dll` item-classification, junction-interface,
//! and registry-verb multi-select exports:
//! - `CFSFolder_IsCommonItem` (ord 110, RVA `0x24a310`)
//! - `NeverProvidedByJunction` (ord 332, RVA `0x182e0`)
//! - `RegistryVerbs_GetHandlerMultiSelectModel` (ord 377, RVA `0x2882e0`)
//!
//! ABI and semantics verified read-only via `llvm-objdump -p/-d` against the
//! Windows x64 `windows.storage.dll` reference and Microsoft Shell documentation
//! (`MultiSelectModel` verb registry value).
//!
//! Library policy queries live in `lib58`.

use crate::advapi32::RegGetValueW;
use crate::com::{guid, Guid};
use crate::misc::shell32;
use crate::misc::shlwapi::StrCmpICW;
use crate::strings::to_wide_z;
use crate::types::{err, BOOL, DWORD, FALSE, HANDLE, TRUE};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

/// Retail #609, RVA 0x2b04a0. The helper at 0x2b04d0 checks local removable
/// media, excludes special volumes (0x2f2a74), then tests WPSystem ancestry.
/// Only ordinary, explicitly configured guest data drives qualify here.
pub unsafe extern "win64" fn StorageItemHelpers_IsSupportedRemovablePath(
    path: *const u16,
    supported: *mut BOOL,
) -> crate::types::HRESULT {
    if !shell32::accessible(supported, 1, true) {
        return crate::types::E_POINTER;
    }
    let Ok(units) = shell32::checked_units(path, 32768) else {
        return crate::types::E_POINTER;
    };
    if units.len() == 32768 {
        return crate::types::E_INVALIDARG;
    }
    let full = crate::path::normalize(&String::from_utf16_lossy(&units));
    let allowed = matches!(full.as_bytes(), [b'C'..=b'Z', b':', b'\\', ..])
        && crate::path::is_removable(&full)
        && !full[3..].split('\\').next().unwrap_or_default()
            .trim_end_matches([' ', '.']).eq_ignore_ascii_case("WPSystem");
    supported.write_unaligned(allowed as BOOL);
    crate::types::S_OK
}

/// `SHID_FS | SHID_FS_COMMONITEM` mask/tag (`0x30 | 0x08`) in `SHITEMID.abID[0]`.
const SHID_FS_COMMON_MASK: u8 = 0x78;
const SHID_FS_COMMON_VALUE: u8 = 0x38;

/// `RRF_RT_REG_SZ` passed to `RegGetValueW` at `0x180288327`.
const RRF_RT_REG_SZ: DWORD = 0x0000_0002;
/// Stack buffer byte length (`0x30` = 24 UTF-16 code units) at `0x180288302`.
const MULTISELECT_BUF_BYTES: DWORD = 0x30;

const MSM_SINGLE: i32 = 0;
const MSM_DOCUMENT: i32 = 1;
const MSM_PLAYER: i32 = 2;

/// Exact 13 interface GUIDs compared in `NeverProvidedByJunction` (`0x1800182e0..0x180018473`),
/// in comparison order with their `.rdata` VAs from x64 `windows.storage.dll`.
const NEVER_PROVIDED_BY_JUNCTION_IIDS: [Guid; 13] = [
    guid("3017056d-9a91-4e90-937d-746c72abbf4f"), // 0x1806d7aa0 (IID_IPropertyStoreCache)
    guid("a39ee748-6a27-4817-a6f2-13914bef5890"), // 0x1806b95c8
    guid("10df43c8-1dbe-11d3-8b34-006097df5bd4"), // 0x1806d59d0
    guid("9d264146-a94f-4195-9f9f-3bb12ce0c955"), // 0x1806bb6d8
    guid("388eed6a-df36-4009-b5ea-609d3309cc5d"), // 0x1806bb6e8
    guid("36149969-0a8f-49c8-8b00-4aecb20222fb"), // 0x1806bb6f8
    guid("973810ae-9599-4b88-9e4d-6ee98c9552da"), // 0x1806d5b10
    guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99"), // 0x1806d7a70 (IID_IPropertyStore)
    guid("bc110b6d-57e8-4148-a9c6-91015ab2f3a5"), // 0x1806d7ab0 (IID_IPropertyStoreFactory)
    guid("0000000c-0000-0000-c000-000000000046"), // 0x1806d7a00 (IID_IStream)
    guid("86187c37-e662-4d1e-a122-7478676d7e6e"), // 0x1806d4478 (IID_ILibraryDescription)
    guid("d774a009-5a9a-4b52-80b9-daa2deaf9bb3"), // 0x1806d4398
    guid("f8bc0f33-bd7c-4872-a6fe-8dab9ed2cf44"), // 0x1806bb708
];

/// `BOOL WINAPI CFSFolder_IsCommonItem(PCUITEMID_CHILD pidl)` (`windows.storage.dll` RVA `0x24a310`).
///
/// Returns `TRUE` when `pidl` is a non-empty `SHITEMID` whose `abID[0]` type
/// byte satisfies `(b & 0x78) == 0x38` (`SHID_FS_COMMONITEM`).
pub unsafe extern "win64" fn CFSFolder_IsCommonItem(pidl: *const u8) -> BOOL {
    if pidl.is_null() || !shell32::accessible(pidl, 2, false) {
        return FALSE;
    }
    let cb = pidl.cast::<u16>().read_unaligned();
    if cb < 3 || !shell32::accessible(pidl, 3, false) {
        return FALSE;
    }
    let flags = pidl.add(2).read();
    if (flags & SHID_FS_COMMON_MASK) == SHID_FS_COMMON_VALUE {
        TRUE
    } else {
        FALSE
    }
}

/// `BOOL WINAPI NeverProvidedByJunction(REFIID riid)` (`windows.storage.dll` RVA `0x182e0`).
///
/// Returns `TRUE` if `*riid` is one of the 13 interface IIDs that a shell
/// folder junction must never provide directly.
pub unsafe extern "win64" fn NeverProvidedByJunction(riid: *const Guid) -> BOOL {
    if riid.is_null() || !shell32::accessible(riid, 1, false) {
        return FALSE;
    }
    let target = riid.read_unaligned();
    if NEVER_PROVIDED_BY_JUNCTION_IIDS.contains(&target) {
        TRUE
    } else {
        FALSE
    }
}

/// `int WINAPI RegistryVerbs_GetHandlerMultiSelectModel(HKEY hkey, int default_type)`
/// (`windows.storage.dll` RVA `0x2882e0`).
///
/// Reads `REG_SZ` value `"MultiSelectModel"` (up to 48 bytes / 24 UTF-16 units)
/// from `hkey`:
/// - `"Single"` (case-insensitive) -> `0` (`MSM_SINGLE`)
/// - `"Player"` (case-insensitive) -> `2` (`MSM_PLAYER`)
/// - any other `REG_SZ` value      -> `1` (`MSM_DOCUMENT`)
/// - missing / wrong type / >48B / invalid `hkey`: `2` if `default_type == 1`, else `1`.
pub unsafe extern "win64" fn RegistryVerbs_GetHandlerMultiSelectModel(
    hkey: HANDLE,
    default_type: i32,
) -> i32 {
    let mut buf = [0u16; 25];
    let mut cb = MULTISELECT_BUF_BYTES;
    let value_name = to_wide_z("MultiSelectModel");
    let status = RegGetValueW(
        hkey,
        null(),
        value_name.as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        buf.as_mut_ptr().cast::<c_void>(),
        &mut cb,
    );
    if status == err::ERROR_SUCCESS {
        let single = to_wide_z("Single");
        if StrCmpICW(buf.as_ptr(), single.as_ptr()) == 0 {
            return MSM_SINGLE;
        }
        let player = to_wide_z("Player");
        if StrCmpICW(buf.as_ptr(), player.as_ptr()) == 0 {
            return MSM_PLAYER;
        }
        return MSM_DOCUMENT;
    }
    if default_type == 1 {
        MSM_PLAYER
    } else {
        MSM_DOCUMENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::com::{IID_IShellItem, IID_IShellItem2, IID_IUnknown};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::shell32::{ILFindLastID, ILFree, SHParseDisplayName};
    use crate::types::S_OK;
    use std::sync::atomic::{AtomicU32, Ordering};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    static TEST_SEQ: AtomicU32 = AtomicU32::new(1);

    #[test]
    fn removable_path_uses_live_mount_and_component_boundaries() {
        use crate::kernel32::file::{GetDriveTypeA, GetDriveTypeW};
        let media = crate::path::tests::temp_mount("R:\\");
        let _fixed = crate::path::tests::temp_mount("R:\\Fixed");
        let mount = |prefix: &str| crate::path::add_mount_spec(
            &format!("removable:{prefix}={}", media.root.display())
        );
        assert!(mount("R:\\Folder").is_err());
        mount("R:\\").unwrap();
        unsafe {
            let check = |name: &str, expected| {
                let mut out = -1;
                assert_eq!(StorageItemHelpers_IsSupportedRemovablePath(
                    to_wide_z(name).as_ptr(), &mut out), S_OK);
                assert_eq!(out, expected, "{name}");
            };
            assert_eq!(GetDriveTypeA(c"r:\\".as_ptr().cast()), 2);
            assert_eq!(GetDriveTypeW(to_wide_z("R:\\").as_ptr()), 2);
            check("r:/Music", TRUE);
            check("R:\\Fixed\\Music", FALSE);
            check("R:\\Music\\..\\wpSYSTEM\\data", FALSE);
            check("R:\\WPSystem2", TRUE);
            crate::path::add_mount("R:\\", &media.root);
            check("R:\\Music", FALSE);
            assert_eq!(GetDriveTypeW(to_wide_z("R:\\").as_ptr()), 3);
        }
    }

    struct TempRegKey {
        subkey_w: Vec<u16>,
        handle: HANDLE,
    }

    impl TempRegKey {
        unsafe fn new(tag: &str) -> Self {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let subkey = format!(
                r"Software\PortFactoryTest\StoragePolicy\{tag}_{}_{}",
                std::process::id(),
                seq
            );
            let subkey_w = to_wide_z(&subkey);
            let mut handle: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                HKCU,
                subkey_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut handle,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            assert!(!handle.is_null());
            Self { subkey_w, handle }
        }

        unsafe fn set_sz(&self, name: &str, value: &str) {
            let name_w = to_wide_z(name);
            let val_w = to_wide_z(value);
            let rc = RegSetValueExW(
                self.handle,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast::<u8>(),
                (val_w.len() * 2) as u32,
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
        }

        unsafe fn set_dword(&self, name: &str, value: u32) {
            let name_w = to_wide_z(name);
            let bytes = value.to_le_bytes();
            let rc = RegSetValueExW(
                self.handle,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                bytes.len() as u32,
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
        }
    }

    impl Drop for TempRegKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.handle);
                let _ = RegDeleteTreeW(HKCU, self.subkey_w.as_ptr());
            }
        }
    }

    #[test]
    fn common_item_classifies_real_and_unaligned_pidls_with_guard_bounds() {
        unsafe {
            // Isolate guest filesystem path via temp_mount and parse a real shell PIDL.
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let win_dir = format!(r"C:\windows\temp\ws_pol_ci_{}_{}", std::process::id(), seq);
            let mount = crate::path::tests::temp_mount(&win_dir);
            let host_file = mount.root.join("sample.txt");
            std::fs::write(&host_file, b"ok").unwrap();

            let file_w = to_wide_z(&format!(r"{win_dir}\sample.txt"));
            let mut pidl: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(file_w.as_ptr(), null_mut(), &mut pidl, 0, null_mut()),
                S_OK
            );
            assert!(!pidl.is_null());
            let last = ILFindLastID(pidl);
            assert_eq!(CFSFolder_IsCommonItem(last), FALSE);
            ILFree(pidl);

            // Positive SHID_FS_COMMONITEM variants (including high bit 0x80 and unaligned address).
            for flags in [0x38u8, 0x39, 0x3a, 0x3d, 0x3e, 0x3f, 0xb8, 0xb9, 0xba, 0xbf] {
                let mut raw = [0xAAu8; 8];
                let unaligned = raw.as_mut_ptr().add(1);
                unaligned.cast::<u16>().write_unaligned(4);
                unaligned.add(2).write(flags);
                unaligned.add(3).write(0);
                assert_eq!(
                    CFSFolder_IsCommonItem(unaligned),
                    TRUE,
                    "expected TRUE for flags={flags:#04x}"
                );
            }

            // Negative tags: normal FS dir/file (0x31/0x32), root (0x1f), drive (0x2f), cb==0, cb==2, null.
            for flags in [
                0x00u8, 0x1f, 0x2f, 0x30, 0x31, 0x32, 0x34, 0x48, 0x78, 0xb1, 0xb2,
            ] {
                let buf = [4u8, 0, flags, 0];
                assert_eq!(
                    CFSFolder_IsCommonItem(buf.as_ptr()),
                    FALSE,
                    "expected FALSE for flags={flags:#04x}"
                );
            }
            let empty_pidl = [0u8, 0, 0x39, 0];
            assert_eq!(CFSFolder_IsCommonItem(empty_pidl.as_ptr()), FALSE);
            let short_pidl = [2u8, 0, 0x39, 0];
            assert_eq!(CFSFolder_IsCommonItem(short_pidl.as_ptr()), FALSE);
            assert_eq!(CFSFolder_IsCommonItem(null()), FALSE);

            // Checked boundary against a PAGE_NOACCESS guard page: must not fault.
            let region = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let mut old_prot = 0u32;
            let guard = region.cast::<u8>().add(GUARD_STRIDE);
            assert_eq!(
                VirtualProtect(
                    guard.cast::<c_void>(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            // 2-byte empty terminator right before guard -> valid read of cb==0, returns FALSE safely.
            let at_minus_2 = guard.sub(2);
            at_minus_2.cast::<u16>().write_unaligned(0);
            assert_eq!(CFSFolder_IsCommonItem(at_minus_2), FALSE);
            // Non-zero cb at -2 would need byte +2 in PAGE_NOACCESS -> rejected safely.
            at_minus_2.cast::<u16>().write_unaligned(6);
            assert_eq!(CFSFolder_IsCommonItem(at_minus_2), FALSE);
            // 3-byte common item ending right at guard boundary -> succeeds.
            let at_minus_3 = guard.sub(3);
            at_minus_3.cast::<u16>().write_unaligned(3);
            at_minus_3.add(2).write(0x3a);
            assert_eq!(CFSFolder_IsCommonItem(at_minus_3), TRUE);
            assert_eq!(CFSFolder_IsCommonItem(guard), FALSE);
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn never_provided_by_junction_matches_exact_table_unaligned_and_guarded() {
        unsafe {
            assert_eq!(NeverProvidedByJunction(null()), FALSE);

            // Every IID in the corroborated 13-entry table must return TRUE, including unaligned.
            for &expected in &NEVER_PROVIDED_BY_JUNCTION_IIDS {
                let mut raw = [0x5Au8; 18];
                let unaligned = raw.as_mut_ptr().add(1).cast::<Guid>();
                unaligned.write_unaligned(expected);
                assert_eq!(NeverProvidedByJunction(unaligned), TRUE);
                assert_eq!((raw[0], raw[17]), (0x5A, 0x5A));
            }

            // Standard shell/COM IIDs outside the 13-entry table must return FALSE.
            let iid_ishellfolder = guid("000214e6-0000-0000-c000-000000000046");
            for other in [
                Guid::ZERO,
                IID_IUnknown,
                iid_ishellfolder,
                IID_IShellItem,
                IID_IShellItem2,
            ] {
                assert_eq!(NeverProvidedByJunction(&other), FALSE);
            }

            // Guard-page straddle check: 16-byte GUID straddling PAGE_NOACCESS must return FALSE.
            let region = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let mut old_prot = 0u32;
            let guard = region.cast::<u8>().add(GUARD_STRIDE);
            assert_eq!(
                VirtualProtect(
                    guard.cast::<c_void>(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            assert_eq!(NeverProvidedByJunction(guard.sub(8).cast::<Guid>()), FALSE);
            let at_minus_16 = guard.sub(16).cast::<Guid>();
            at_minus_16.write_unaligned(NEVER_PROVIDED_BY_JUNCTION_IIDS[9]); // IID_IStream
            assert_eq!(NeverProvidedByJunction(at_minus_16), TRUE);
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn registry_verbs_multiselect_model_handles_values_case_types_lengths_and_defaults() {
        unsafe {
            // Invalid / null HKEY uses fallback: default_type == 1 -> Player (2), else Document (1).
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(null_mut(), 0),
                MSM_DOCUMENT
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(null_mut(), 1),
                MSM_PLAYER
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(null_mut(), 2),
                MSM_DOCUMENT
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(null_mut(), -1),
                MSM_DOCUMENT
            );

            let key = TempRegKey::new("msm");

            // Missing MultiSelectModel value -> fallback.
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 0),
                MSM_DOCUMENT
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_PLAYER
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 2),
                MSM_DOCUMENT
            );

            // Exact & mixed-case REG_SZ values override default_type.
            key.set_sz("MultiSelectModel", "Single");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_SINGLE
            );
            key.set_sz("MultiSelectModel", "sInGlE");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_SINGLE
            );

            key.set_sz("MultiSelectModel", "Player");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 0),
                MSM_PLAYER
            );
            key.set_sz("MultiSelectModel", "PLAYER");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 0),
                MSM_PLAYER
            );

            key.set_sz("MultiSelectModel", "Document");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_DOCUMENT
            );
            key.set_sz("MultiSelectModel", "UnrecognizedModel");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_DOCUMENT
            );

            // String exceeding 48 bytes (24 UTF-16 units including NUL) fails RegGetValueW with
            // ERROR_MORE_DATA and falls back to default_type.
            key.set_sz("MultiSelectModel", "TooLongMultiSelectModelName");
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 0),
                MSM_DOCUMENT
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_PLAYER
            );

            // Non-REG_SZ value (REG_DWORD) fails RRF_RT_REG_SZ and falls back to default_type.
            key.set_dword("MultiSelectModel", 0);
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 0),
                MSM_DOCUMENT
            );
            assert_eq!(
                RegistryVerbs_GetHandlerMultiSelectModel(key.handle, 1),
                MSM_PLAYER
            );
        }
    }
}
