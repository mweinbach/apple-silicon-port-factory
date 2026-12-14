//! Verified `windows.storage.dll` library-policy exports:
//! - `IsLibraryPolicyEnabled` (ord 315, RVA `0x1abf0`)
//! - `IsLibraryCreatedByPolicy` (ord 314, RVA `0x4bd9a0`)
//!
//! Static read-only ABI evidence:
//! - `windows.storage.dll` `0x18001abf0` (`IsLibraryPolicyEnabled`):
//!   zero-arg `BOOL WINAPI ()`; calls delay-imported `SHCORE.dll!#191`
//!   (`SHWindowsPolicyGetValue`) with GUID `b306baa3-3afa-4664-8cfa-900446d72749`
//!   (`0x1806d3950`), stack `WCHAR[260]` buffer, and `cbData = 0x208` (520 bytes);
//!   returns `TRUE` iff `SUCCEEDED(hr) && (cbData >> 1) != 0`.
//! - `shcore.dll` `0x18009efc8` (table `0x1800c2200`, prefix
//!   `Software\Policies\Microsoft\Windows`): maps GUID
//!   `b306baa3-3afa-4664-8cfa-900446d72749` to subkey `Explorer`, value
//!   `DefaultLibrariesLocation`, type descriptor `0x1800aca90` (`0x00020002`,
//!   `REG_SZ` text; `HKLM` first, `HKCU` fallback on `ERROR_FILE_NOT_FOUND`).
//! - `windows.storage.dll` `0x1804bd9a0` (`IsLibraryCreatedByPolicy`):
//!   `BOOL WINAPI (LPCWSTR pszLibraryName)`, corroborated by callers at
//!   `windows.storage.dll` `0x18001abbc` & `0x1804ba482` and `shell32.dll`
//!   `0x18049d093` (all pass `PathFindFileNameW(pszFileSysPath)`), helper
//!   `0x1804bd294` (rejects `NULL` and empty string `L""` with `E_INVALIDARG`,
//!   compares via `CompareStringOrdinal(..., TRUE)`), and `0x1801275a4`
//!   (`StringCchPrintfW(buf, 0x104, L"%s\\%s",
//!   L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Libraries",
//!   pszLibraryName)`), followed by `RegOpenKeyExW(HKEY_CURRENT_USER, buf, 0,
//!   KEY_QUERY_VALUE, &hkey)` + `RegCloseKey(hkey)`.

use crate::advapi32::{RegCloseKey, RegOpenKeyExW};
use crate::misc::shcore;
use crate::misc::shell32;
use crate::strings::to_wide;
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, TRUE};
use std::ptr::null_mut;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;

/// Registry subkey prefix formatted by `IsLibraryCreatedByPolicy` (`0x1806ea310`).
const LIBRARIES_REG_PREFIX: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Libraries";

/// Stack buffer length in UTF-16 code units passed to `StringCchPrintfW` (`0x104` at `0x1804bda7c`).
const MAX_SUBKEY_CCH: usize = 260;

/// Maximum `library_name` UTF-16 length fitting in `WCHAR[260]` for `"%s\\%s"` + NUL:
/// `260 - 1 (NUL) - 60 (prefix) - 1 ('\\') = 198`.
const MAX_LIBRARY_NAME_CCH: usize = MAX_SUBKEY_CCH - 1 - (LIBRARIES_REG_PREFIX.len() + 1);

/// `BOOL WINAPI IsLibraryPolicyEnabled(void)` (`windows.storage.dll` ord 315, RVA `0x1abf0`).
///
/// Delegates to `crate::misc::shcore::library_policy_enabled()`, which queries
/// `SHCORE!#191` (`SHWindowsPolicyGetValue`) for policy GUID
/// `b306baa3-3afa-4664-8cfa-900446d72749` (`Software\Policies\Microsoft\Windows\Explorer` /
/// `DefaultLibrariesLocation`) into a 520-byte buffer.
pub unsafe extern "win64" fn IsLibraryPolicyEnabled() -> BOOL {
    if shcore::library_policy_enabled() {
        TRUE
    } else {
        FALSE
    }
}

/// `BOOL WINAPI IsLibraryCreatedByPolicy(LPCWSTR pszLibraryName)`
/// (`windows.storage.dll` ord 314, RVA `0x4bd9a0`).
///
/// Gated on `IsLibraryPolicyEnabled()`. Rejects null, inaccessible, empty, or
/// over-length (`>198` UTF-16 code units) names, then checks whether
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Libraries\<pszLibraryName>`
/// exists and opens with `KEY_QUERY_VALUE`.
pub unsafe extern "win64" fn IsLibraryCreatedByPolicy(library_name: LPCWSTR) -> BOOL {
    if IsLibraryPolicyEnabled() == FALSE {
        return FALSE;
    }
    let Ok(units) = shell32::checked_units::<u16>(library_name, MAX_LIBRARY_NAME_CCH + 1) else {
        return FALSE;
    };
    if units.is_empty() || units.len() > MAX_LIBRARY_NAME_CCH {
        return FALSE;
    }

    let mut subkey = to_wide(LIBRARIES_REG_PREFIX);
    subkey.push(b'\\' as u16);
    subkey.extend_from_slice(&units);
    subkey.push(0);

    let mut hkey: HANDLE = null_mut();
    let status = RegOpenKeyExW(HKCU, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey);
    if status == err::ERROR_SUCCESS {
        let _ = RegCloseKey(hkey);
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegQueryValueExW,
        RegSetValueExW,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::strings::to_wide_z;
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    const POLICY_SUBKEY: &str = r"Software\Policies\Microsoft\Windows\Explorer";
    const POLICY_VALUE: &str = "DefaultLibrariesLocation";

    static TEST_SEQ: AtomicU32 = AtomicU32::new(1);

    struct SavedPolicySlot {
        root: HANDLE,
        key_existed: bool,
        prev_value: Option<(u32, Vec<u8>)>,
    }

    impl SavedPolicySlot {
        unsafe fn capture_and_clear(root: HANDLE) -> Self {
            let subkey_w = to_wide_z(POLICY_SUBKEY);
            let value_w = to_wide_z(POLICY_VALUE);
            let mut hkey: HANDLE = null_mut();
            let mut key_existed = false;
            let mut prev_value = None;

            if RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey)
                == err::ERROR_SUCCESS
            {
                key_existed = true;
                let mut ty = 0u32;
                let mut len = 0u32;
                if RegQueryValueExW(
                    hkey,
                    value_w.as_ptr(),
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    &mut len,
                ) == err::ERROR_SUCCESS
                {
                    let mut data = vec![0u8; len as usize];
                    let data_ptr = if len == 0 {
                        null_mut()
                    } else {
                        data.as_mut_ptr()
                    };
                    if RegQueryValueExW(
                        hkey,
                        value_w.as_ptr(),
                        null_mut(),
                        &mut ty,
                        data_ptr,
                        &mut len,
                    ) == err::ERROR_SUCCESS
                    {
                        data.truncate(len as usize);
                        prev_value = Some((ty, data));
                    }
                    let _ = RegDeleteValueW(hkey, value_w.as_ptr());
                }
                let _ = RegCloseKey(hkey);
            }

            Self {
                root,
                key_existed,
                prev_value,
            }
        }

        unsafe fn set_sz(&self, value: &str) {
            let val_w = to_wide_z(value);
            self.set_raw(
                REG_SZ,
                std::slice::from_raw_parts(val_w.as_ptr().cast::<u8>(), val_w.len() * 2),
            );
        }

        unsafe fn set_dword(&self, value: u32) {
            self.set_raw(REG_DWORD, &value.to_le_bytes());
        }

        unsafe fn set_raw(&self, ty: u32, bytes: &[u8]) {
            let subkey_w = to_wide_z(POLICY_SUBKEY);
            let value_w = to_wide_z(POLICY_VALUE);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                self.root,
                subkey_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            let ptr = if bytes.is_empty() {
                null()
            } else {
                bytes.as_ptr()
            };
            let rc = RegSetValueExW(hkey, value_w.as_ptr(), 0, ty, ptr, bytes.len() as u32);
            assert_eq!(rc, err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
        }

        unsafe fn clear(&self) {
            let subkey_w = to_wide_z(POLICY_SUBKEY);
            let value_w = to_wide_z(POLICY_VALUE);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(self.root, subkey_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
                == err::ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(hkey, value_w.as_ptr());
                let _ = RegCloseKey(hkey);
            }
        }
    }

    impl Drop for SavedPolicySlot {
        fn drop(&mut self) {
            unsafe {
                if let Some((ty, ref bytes)) = self.prev_value {
                    self.set_raw(ty, bytes);
                } else {
                    self.clear();
                    if !self.key_existed {
                        let subkey_w = to_wide_z(POLICY_SUBKEY);
                        let _ = RegDeleteKeyW(self.root, subkey_w.as_ptr());
                    }
                }
            }
        }
    }

    struct IsolatedLibraryKeys {
        hkcu_parent_existed: bool,
        hklm_parent_existed: bool,
        created: Vec<(HANDLE, Vec<u16>)>,
    }

    impl IsolatedLibraryKeys {
        unsafe fn new() -> Self {
            Self {
                hkcu_parent_existed: Self::key_exists(HKCU, LIBRARIES_REG_PREFIX),
                hklm_parent_existed: Self::key_exists(HKLM, LIBRARIES_REG_PREFIX),
                created: Vec::new(),
            }
        }

        unsafe fn key_exists(root: HANDLE, subkey: &str) -> bool {
            let subkey_w = to_wide_z(subkey);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey)
                == err::ERROR_SUCCESS
            {
                let _ = RegCloseKey(hkey);
                true
            } else {
                false
            }
        }

        unsafe fn create_library(&mut self, root: HANDLE, name: &str) {
            let full = format!(r"{LIBRARIES_REG_PREFIX}\{name}");
            let full_w = to_wide_z(&full);
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                root,
                full_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(rc, err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
            self.created.push((root, full_w));
        }

        unsafe fn delete_library(&self, root: HANDLE, name: &str) {
            let full = format!(r"{LIBRARIES_REG_PREFIX}\{name}");
            let full_w = to_wide_z(&full);
            let _ = RegDeleteTreeW(root, full_w.as_ptr());
        }
    }

    impl Drop for IsolatedLibraryKeys {
        fn drop(&mut self) {
            unsafe {
                for (root, subkey_w) in &self.created {
                    let _ = RegDeleteTreeW(*root, subkey_w.as_ptr());
                }
                let parent_w = to_wide_z(LIBRARIES_REG_PREFIX);
                if !self.hkcu_parent_existed {
                    let _ = RegDeleteKeyW(HKCU, parent_w.as_ptr());
                }
                if !self.hklm_parent_existed {
                    let _ = RegDeleteKeyW(HKLM, parent_w.as_ptr());
                }
            }
        }
    }

    #[test]
    fn library_policy_enabled_respects_hklm_hkcu_precedence_types_and_buffer_cap() {
        unsafe {
            let hklm = SavedPolicySlot::capture_and_clear(HKLM);
            let hkcu = SavedPolicySlot::capture_and_clear(HKCU);

            // Absent in both hives -> FALSE.
            assert_eq!(IsLibraryPolicyEnabled(), FALSE);

            // Valid REG_SZ in HKCU -> TRUE.
            hkcu.set_sz(r"C:\PolicyLibraries");
            assert_eq!(IsLibraryPolicyEnabled(), TRUE);

            // Exact 259-char REG_SZ (520 bytes incl. NUL == 0x208) -> TRUE.
            let max_ok = "A".repeat(259);
            hkcu.set_sz(&max_ok);
            assert_eq!(IsLibraryPolicyEnabled(), TRUE);

            // 260-char REG_SZ (522 bytes incl. NUL > 0x208) -> ERROR_MORE_DATA -> FALSE.
            let too_long = "B".repeat(260);
            hkcu.set_sz(&too_long);
            assert_eq!(IsLibraryPolicyEnabled(), FALSE);

            // Non-REG_SZ (REG_DWORD) -> type mismatch -> FALSE.
            hkcu.set_dword(1);
            assert_eq!(IsLibraryPolicyEnabled(), FALSE);

            // Valid REG_SZ in HKLM alone -> TRUE.
            hkcu.clear();
            hklm.set_sz(r"D:\OrgLibraries");
            assert_eq!(IsLibraryPolicyEnabled(), TRUE);

            // Malformed HKLM value blocks HKCU fallback (HKLM takes precedence).
            hkcu.set_sz(r"C:\FallbackLibraries");
            hklm.set_dword(1);
            assert_eq!(IsLibraryPolicyEnabled(), FALSE);

            // Removing HKLM value re-exposes valid HKCU policy.
            hklm.clear();
            assert_eq!(IsLibraryPolicyEnabled(), TRUE);

            hkcu.clear();
            assert_eq!(IsLibraryPolicyEnabled(), FALSE);
        }
    }

    #[test]
    fn library_created_by_policy_enforces_gate_hkcu_only_lengths_unaligned_and_guards() {
        unsafe {
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let alpha = format!("lib58_{pid}_{seq}_alpha.library-ms");
            let alpha_upper = alpha.to_ascii_uppercase();
            let missing = format!("lib58_{pid}_{seq}_missing.library-ms");
            let hklm_only = format!("lib58_{pid}_{seq}_hklm.library-ms");

            let base_198 = format!("lib58_{pid}_{seq}_");
            let exact_198 = format!("{base_198}{}", "x".repeat(MAX_LIBRARY_NAME_CCH - base_198.len()));
            assert_eq!(exact_198.len(), MAX_LIBRARY_NAME_CCH);
            let over_199 = format!("{exact_198}y");
            assert_eq!(over_199.len(), MAX_LIBRARY_NAME_CCH + 1);

            let alpha_w = to_wide_z(&alpha);
            let alpha_upper_w = to_wide_z(&alpha_upper);
            let missing_w = to_wide_z(&missing);
            let hklm_only_w = to_wide_z(&hklm_only);
            let exact_198_w = to_wide_z(&exact_198);
            let over_199_w = to_wide_z(&over_199);
            let empty_w = [0u16];

            // Set up PAGE_NOACCESS guard region for boundary checks.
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
                    &mut old_prot,
                ),
                TRUE
            );

            {
                let hklm = SavedPolicySlot::capture_and_clear(HKLM);
                let hkcu = SavedPolicySlot::capture_and_clear(HKCU);
                let mut libs = IsolatedLibraryKeys::new();

                libs.create_library(HKCU, &alpha);
                libs.create_library(HKLM, &hklm_only);
                libs.create_library(HKCU, &exact_198);
                libs.create_library(HKCU, &over_199);

                // Policy disabled: gated FALSE even when key exists, and guard/null never fault.
                assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), FALSE);
                assert_eq!(IsLibraryCreatedByPolicy(null()), FALSE);
                assert_eq!(IsLibraryCreatedByPolicy(empty_w.as_ptr()), FALSE);
                assert_eq!(IsLibraryCreatedByPolicy(guard.cast::<u16>()), FALSE);

                // Enable policy via HKCU.
                hkcu.set_sz(r"C:\PolicyLibraries");
                assert_eq!(IsLibraryPolicyEnabled(), TRUE);

                // Null and empty string rejected (even though parent Libraries key exists).
                assert_eq!(IsLibraryCreatedByPolicy(null()), FALSE);
                assert_eq!(IsLibraryCreatedByPolicy(empty_w.as_ptr()), FALSE);

                // Missing key vs existing HKCU key vs case-insensitive match.
                assert_eq!(IsLibraryCreatedByPolicy(missing_w.as_ptr()), FALSE);
                assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), TRUE);
                assert_eq!(IsLibraryCreatedByPolicy(alpha_upper_w.as_ptr()), TRUE);

                // Unaligned LPCWSTR input.
                let byte_len = alpha_w.len() * 2;
                let mut unaligned_buf = vec![0x5Au8; byte_len + 2];
                std::ptr::copy_nonoverlapping(
                    alpha_w.as_ptr().cast::<u8>(),
                    unaligned_buf.as_mut_ptr().add(1),
                    byte_len,
                );
                assert_eq!(
                    IsLibraryCreatedByPolicy(unaligned_buf.as_ptr().add(1).cast::<u16>()),
                    TRUE
                );
                assert_eq!((unaligned_buf[0], unaligned_buf[byte_len + 1]), (0x5A, 0x5A));

                // HKLM-only library key is not consulted (only HKCU is checked).
                assert_eq!(IsLibraryCreatedByPolicy(hklm_only_w.as_ptr()), FALSE);

                // Exact 198-WCHAR subkey fits WCHAR[260]; 199-WCHAR overflows StringCchPrintfW.
                assert_eq!(IsLibraryCreatedByPolicy(exact_198_w.as_ptr()), TRUE);
                assert_eq!(IsLibraryCreatedByPolicy(over_199_w.as_ptr()), FALSE);

                // Guard-page boundary checks: direct guard and unterminated straddle return FALSE;
                // NUL-terminated name ending right at guard succeeds.
                assert_eq!(IsLibraryCreatedByPolicy(guard.cast::<u16>()), FALSE);
                let straddle = guard.sub(8);
                std::ptr::copy_nonoverlapping(alpha_w.as_ptr().cast::<u8>(), straddle, 8);
                assert_eq!(IsLibraryCreatedByPolicy(straddle.cast::<u16>()), FALSE);

                let flush_end = guard.sub(byte_len);
                std::ptr::copy_nonoverlapping(alpha_w.as_ptr().cast::<u8>(), flush_end, byte_len);
                assert_eq!(IsLibraryCreatedByPolicy(flush_end.cast::<u16>()), TRUE);

                // Live registry mutation: deleting key flips result to FALSE immediately.
                libs.delete_library(HKCU, &alpha);
                assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), FALSE);

                // Recreate key, then disable policy: gate flips result back to FALSE.
                libs.create_library(HKCU, &alpha);
                assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), TRUE);
                let _ = &hklm;
                hkcu.clear();
                assert_eq!(IsLibraryCreatedByPolicy(alpha_w.as_ptr()), FALSE);
            }

            // Confirm RAII cleanup removed our temporary HKCU/HKLM library keys.
            assert!(!IsolatedLibraryKeys::key_exists(
                HKCU,
                &format!(r"{LIBRARIES_REG_PREFIX}\{alpha}")
            ));
            assert!(!IsolatedLibraryKeys::key_exists(
                HKLM,
                &format!(r"{LIBRARIES_REG_PREFIX}\{hklm_only}")
            ));

            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);
        }
    }
}
