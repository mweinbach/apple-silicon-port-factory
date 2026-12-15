//! Retail-verified guest-local `apphelp.dll!ApphelpUpdateCacheEntry` provider.
//!
//! # Static factual ABI & behavioral evidence
//! Verified read-only via PE export tables, CodeView RSDS GUID/age matching,
//! PDB `S_PUB32` public symbols, and `llvm-objdump -d --x86-asm-syntax=intel`
//! against Microsoft retail binaries in isolated scratch storage:
//!
//! 1. **Windows 11 24H2 x64 `apphelp.dll` `10.0.26100.712`**
//!    (`reference-3qhdqws8/apphelp.dll`, Machine `0x8664`, TimeDateStamp
//!    `0x8F2BC02F`, SizeOfImage `0xA0000`, ImageBase `0x180000000`, SHA-256
//!    `a322063c041e93490b4a0c37e358866b0b6181e672b47653e65a17e5e09aacf9`) with
//!    matching **`apphelp.pdb`** (`{8F1E9F98-0DAB-4A9E-7C39-1EF6A9F3681C}`,
//!    Age `1`):
//!    - `ApphelpUpdateCacheEntry` (ordinal `#61`, RVA `0x3c070`):
//!      `BOOL WINAPI ApphelpUpdateCacheEntry(LPCWSTR lpszPath, HANDLE hFile, BOOL bRemove, BOOL bNtPath)`.
//!      - `0x18003c074`: `test r9d, r9d; je 0x18003c07d; xor eax, eax; jmp 0x18003c087`
//!        — immediately returns `FALSE` (`0`) whenever the 4th parameter (`r9d`)
//!        is non-zero, without opening files, touching the AppCompat cache, or
//!        modifying Win32 `LastError`.
//!      - `0x18003c07d`: invokes `CompatCacheRemoveExe(lpszPath, hFile)`
//!        (`0x4096c`), ignoring the 3rd parameter (`r8d`, overwritten with
//!        `0x188` at `0x40993`).
//!      - `0x18003c082..0x18003c084`: `not eax; shr eax, 0x1f` — returns `TRUE`
//!        (`1`) iff `NT_SUCCESS(status)` (`status >= 0`), `FALSE` (`0`)
//!        otherwise, preserving Win32 `LastError`.
//!    - `CompatCacheRemoveExe` (RVA `0x4096c`):
//!      - Initializes `COMPAT_CACHE_AUTO_EXE` via `COMPAT_CACHE_AUTO_EXE::Init`
//!        (`0x25970`), invokes `g_CompatCacheServiceApi` (`0x5d710` -> `0x3a4e0`
//!        -> `ntdll!NtApphelpCacheControl`) with service class `1`
//!        (`ApphelpCacheServiceRemove`), and tears down `COMPAT_CACHE_AUTO_EXE`
//!        via `0x1064c` (closing the handle via `AslFileClose` `0x3345c` iff
//!        `bOwnHandle != 0`).
//!    - `COMPAT_CACHE_AUTO_EXE::Init` (RVA `0x25970`):
//!      - Treats `hFile == NULL` and `hFile == INVALID_HANDLE_VALUE` (`-1`) as
//!        absent (`0x180025989..0x180025999`) and opens the target executable via
//!        `AslFileOpen` (`0x38fa8` -> `ZwCreateFile` with `GENERIC_READ |
//!        SYNCHRONIZE | FILE_READ_ATTRIBUTES`, `FILE_OPEN`,
//!        `FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE`), recording
//!        `bOwnHandle = 1` and failing with negative `NTSTATUS` when the file is
//!        absent, a directory, or inaccessible.
//!      - When a caller handle is supplied (`hFile != NULL && hFile !=
//!        INVALID_HANDLE_VALUE`), borrows `hFile` (`bOwnHandle = 0`, never closed
//!        by callee) and builds the normalized long-path signature via
//!        `AslPathBuildSignatureLongpath` (`0x0ec6c`) and
//!        `RtlInitUnicodeStringEx` (`0x3a406`).
//!    - Callers in `apphelp.dll`: `SetPermLayerStateEx` (`0x3c0e0`, invoked by
//!      `SetPermLayerState` `0x3c0b0`) and `SetPermLayers` (`0x3c130`) both call
//!      `ApphelpUpdateCacheEntry(pszPath, INVALID_HANDLE_VALUE, TRUE, FALSE)`
//!      after updating permanent layers and discard its return value.
//!
//! 2. Corroborated identically across **Windows 10 1809 x64**
//!    (`reference-u9q4ak09/apphelp.dll`, ord `#58`, RVA `0x22ab0` ->
//!    `CompatCacheRemoveExe` `0x2ada4`) and **Windows 10 1507 x64**
//!    (`reference-jyweb3fp/apphelp.dll`, ord `#57`, RVA `0x215c0` -> `0x2844c`),
//!    with 4-argument ABI (`_ApphelpUpdateCacheEntry@16`) also corroborated on
//!    Windows 7 SP1 x86 (`0x278ee`), Vista x86 (`0x192ae`), and Windows Server
//!    2003 SP2 x64 (`0x19d60`).
//!
//! All state remains strictly process-local inside the live guest `kernel32`
//! AppCompat cache (`crate::kernel32::appcompat_cache`); no host files or
//! registries are modified.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::os::unix::fs::MetadataExt;

use crate::kernel32::appcompat_cache::nt::NtApphelpCacheControl;
use crate::kernel32::file::{get_file, CreateFileW, FileKind};
use crate::kernel32::guest;
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, NULL, TRUE};

/// `APPHELPCACHESERVICECLASS::ApphelpCacheServiceRemove` (retail `0x1800409e0`).
const APPHELP_CACHE_SERVICE_REMOVE: u32 = 1;

/// Matches `MAX_IMAGE_NAME_BYTES` (65,534 bytes = 32,767 UTF-16 code units) in
/// `crate::kernel32::appcompat_cache`.
const MAX_APPCOMPAT_PATH_UNITS: usize = 32_767;

const GENERIC_READ: u32 = 0x8000_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;

struct LastErrorGuard(u32);

impl LastErrorGuard {
    fn save() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for LastErrorGuard {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

/// RAII equivalent of retail `COMPAT_CACHE_AUTO_EXE` (`0x25970` + `0x1064c`):
/// closes an internally opened handle on drop while never closing a
/// caller-supplied handle.
struct VerifiedExeHandle {
    handle: HANDLE,
    owned: bool,
}

impl VerifiedExeHandle {
    unsafe fn init(canonical_win: &str, caller_handle: HANDLE) -> Option<Self> {
        let target_host = crate::path::to_host(canonical_win)?;
        let root = crate::path::fixed_mount_root(canonical_win)?
            .canonicalize()
            .ok()?;
        let target = target_host.canonicalize().ok()?;
        if !target.starts_with(root) {
            return None;
        }
        let target_meta = std::fs::metadata(target).ok()?;
        if !target_meta.is_file() {
            return None;
        }
        let target_id = (target_meta.dev(), target_meta.ino());

        if caller_handle.is_null() || caller_handle == INVALID_HANDLE_VALUE {
            let wide_win = to_wide_z(canonical_win);
            let opened = CreateFileW(
                wide_win.as_ptr(),
                GENERIC_READ | SYNCHRONIZE | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                NULL,
            );
            if opened == INVALID_HANDLE_VALUE || opened.is_null() {
                return None;
            }
            let guard = Self {
                handle: opened,
                owned: true,
            };
            let fobj = get_file(opened)?;
            if fobj.kind != FileKind::Disk {
                return None;
            }
            let fd_meta = fobj.file().metadata().ok()?;
            if !fd_meta.is_file() || (fd_meta.dev(), fd_meta.ino()) != target_id {
                return None;
            }
            Some(guard)
        } else {
            let fobj = get_file(caller_handle)?;
            if fobj.kind != FileKind::Disk {
                return None;
            }
            let fd_meta = fobj.file().metadata().ok()?;
            if !fd_meta.is_file() || (fd_meta.dev(), fd_meta.ino()) != target_id {
                return None;
            }
            Some(Self {
                handle: caller_handle,
                owned: false,
            })
        }
    }
}

impl Drop for VerifiedExeHandle {
    fn drop(&mut self) {
        if self.owned && !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Normalizes a guest executable path (`DOS`, `\??\`, `\\?\`, `\DosDevices\`,
/// `\Device\HarddiskVolumeN\`, or relative path) to its canonical absolute DOS
/// path without expanding `%ENV%` tokens, rejecting raw device namespaces,
/// volume GUIDs, reserved device names, and trailing directory separators.
fn canonicalize_guest_file_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.trim().is_empty() {
        return None;
    }
    let slash = raw.replace('/', "\\");
    if slash.ends_with('\\')
        || slash.starts_with(r"\\.\")
        || crate::path::is_volume_guid_path(&slash)
        || crate::path::device_name(&slash).is_some()
    {
        return None;
    }

    let full = if crate::path::is_unc_path(&slash) {
        crate::path::normalize(&slash)
    } else {
        let norm = crate::path::normalize(&slash);
        let b = norm.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            norm
        } else if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            let c = crate::path::cwd();
            if c.get(..2)
                .is_some_and(|d| d.eq_ignore_ascii_case(&norm[..2]))
            {
                crate::path::normalize(&format!("{}\\{}", c, &norm[2..]))
            } else {
                crate::path::normalize(&format!("{}\\{}", &norm[..2], &norm[2..]))
            }
        } else if norm.starts_with('\\') {
            let c = crate::path::cwd();
            if c.len() >= 2 && c.as_bytes()[1] == b':' {
                crate::path::normalize(&format!("{}{}", &c[..2], norm))
            } else {
                return None;
            }
        } else {
            let c = crate::path::cwd();
            if c.is_empty() {
                return None;
            }
            crate::path::normalize(&format!("{}\\{}", c, norm))
        }
    };

    if full.is_empty()
        || full.ends_with('\\')
        || crate::path::is_volume_guid_path(&full)
        || crate::path::device_name(&full).is_some()
    {
        return None;
    }
    // Retail `AslFileOpen` uses `RtlGetFullPathName_UEx` and never expands `%VAR%`.
    if full.contains('%') && crate::path::absolute(&full) != full {
        return None;
    }
    Some(full)
}

/// Retail `apphelp.dll` ordinal `#61` (`ApphelpUpdateCacheEntry`, Win11 24H2
/// RVA `0x3c070` -> `CompatCacheRemoveExe` `0x4096c` ->
/// `COMPAT_CACHE_AUTO_EXE::Init` `0x25970`).
///
/// Rejects any non-zero `nt_path` (4th parameter, `r9d`) immediately with
/// `FALSE` without touching the filesystem, cache, or `LastError`. When
/// `nt_path == FALSE`, ignores `_remove` (`r8d`, matching retail Win10/11),
/// verifies genuine regular-file identity for `(path_name, file_handle)`
/// (opening `path_name` via `CreateFileW` and closing it before return when
/// `file_handle` is `NULL` or `INVALID_HANDLE_VALUE`), and removes the matching
/// entry from the live guest `kernel32` AppCompat cache via
/// `NtApphelpCacheControl(ApphelpCacheServiceRemove, ...)`, returning `TRUE`
/// iff an entry was removed while preserving Win32 `LastError`.
pub unsafe extern "win64" fn ApphelpUpdateCacheEntry(
    path_name: LPCWSTR,
    file_handle: HANDLE,
    _remove: BOOL,
    nt_path: BOOL,
) -> BOOL {
    if nt_path != FALSE {
        return FALSE;
    }

    let _last_error = LastErrorGuard::save();

    let units = match guest::wide(path_name, MAX_APPCOMPAT_PATH_UNITS) {
        Ok(u) if !u.is_empty() => u,
        _ => return FALSE,
    };
    let Ok(raw) = String::from_utf16(&units) else {
        return FALSE;
    };
    let Some(canonical_win) = canonicalize_guest_file_path(&raw) else {
        return FALSE;
    };

    let Some(verified) = VerifiedExeHandle::init(&canonical_win, file_handle) else {
        return FALSE;
    };

    let canonical_units: Vec<u16> = canonical_win.encode_utf16().collect();
    let Some(byte_len) = canonical_units
        .len()
        .checked_mul(2)
        .filter(|&n| n > 0 && n <= MAX_APPCOMPAT_PATH_UNITS * 2)
    else {
        return FALSE;
    };
    let byte_len = byte_len as u16;

    // Win64 `APPHELP_CACHE_SERVICE_LOOKUP` (24 bytes):
    // [0..2] Length, [2..4] MaximumLength, [8..16] Buffer, [16..24] ImageHandle.
    let mut lookup = [0u8; 24];
    lookup[0..2].copy_from_slice(&byte_len.to_le_bytes());
    lookup[2..4].copy_from_slice(&byte_len.to_le_bytes());
    lookup[8..16].copy_from_slice(&(canonical_units.as_ptr() as usize).to_le_bytes());
    lookup[16..24].copy_from_slice(&(verified.handle as usize).to_le_bytes());

    let status = NtApphelpCacheControl(APPHELP_CACHE_SERVICE_REMOVE, lookup.as_mut_ptr().cast());
    if status >= 0 {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::appcompat_cache::{snapshot_for_test, BaseCheckAppcompatCache};
    use crate::kernel32::file::{DeleteFileW, GetFileSizeEx, WriteFile};
    use crate::kernel32::legacy::BaseFlushAppcompatCache;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CreateEventW;
    use crate::ntdll::STATUS_SUCCESS;
    use crate::types::NTSTATUS;

    const APPHELP_CACHE_SERVICE_LOOKUP: u32 = 0;
    const APPHELP_CACHE_SERVICE_UPDATE: u32 = 2;
    const APPHELP_CACHE_SERVICE_FLUSH: u32 = 3;
    const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as i32;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    struct CwdGuard(String);

    impl CwdGuard {
        fn enter(dir: &str) -> Self {
            let prev = crate::path::cwd();
            crate::path::set_cwd(dir);
            Self(prev)
        }
    }

    impl Drop for CwdGuard {
        fn drop(&mut self) {
            crate::path::set_cwd(&self.0);
        }
    }

    fn pack_lookup(units: &[u16], handle: HANDLE) -> [u8; 24] {
        let len_bytes = (units.len() * 2) as u16;
        let max_bytes = ((units.len() + 1) * 2) as u16;
        let mut out = [0u8; 24];
        out[0..2].copy_from_slice(&len_bytes.to_le_bytes());
        out[2..4].copy_from_slice(&max_bytes.to_le_bytes());
        out[8..16].copy_from_slice(&(units.as_ptr() as usize).to_le_bytes());
        out[16..24].copy_from_slice(&(handle as usize).to_le_bytes());
        out
    }

    unsafe fn create_sample_file(win_path: &str, share: u32, payload: &[u8]) -> HANDLE {
        let w = to_wide_z(win_path);
        let h = CreateFileW(
            w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            share,
            std::ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            NULL,
        );
        assert_ne!(h, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_eq!(
            WriteFile(
                h,
                payload.as_ptr().cast(),
                payload.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(written as usize, payload.len());
        h
    }

    #[test]
    fn apphelp_update_cache_entry_positive_negative_identity_and_consumers() {
        let dir = std::env::temp_dir().join(format!("apphelp_cache383_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\apphelp-c383", &dir);

        let exe_a = r"Q:\apphelp-c383\alpha.exe";
        let exe_a_nt = r"\??\q:/apphelp-c383/ALPHA.EXE";
        let exe_a_ext = r"\\?\Q:\apphelp-c383\alpha.exe";
        let exe_a_dotdot = r"Q:\apphelp-c383\sub\..\alpha.exe";
        let exe_b = r"Q:\apphelp-c383\beta.exe";
        let exe_excl = r"Q:\apphelp-c383\exclusive.exe";
        let exe_missing = r"Q:\apphelp-c383\missing.exe";
        let dir_win = r"Q:\apphelp-c383";

        let a_w = to_wide_z(exe_a);
        let a_nt_w = to_wide_z(exe_a_nt);
        let a_ext_w = to_wide_z(exe_a_ext);
        let a_dotdot_w = to_wide_z(exe_a_dotdot);
        let b_w = to_wide_z(exe_b);
        let excl_w = to_wide_z(exe_excl);
        let missing_w = to_wide_z(exe_missing);
        let dir_w = to_wide_z(dir_win);

        let a_nt_units: Vec<u16> = exe_a_nt.encode_utf16().collect();
        let b_units: Vec<u16> = exe_b.encode_utf16().collect();
        let excl_units: Vec<u16> = exe_excl.encode_utf16().collect();
        let missing_units: Vec<u16> = exe_missing.encode_utf16().collect();

        unsafe {
            let _: unsafe extern "win64" fn(LPCWSTR, HANDLE, BOOL, BOOL) -> BOOL =
                ApphelpUpdateCacheEntry;

            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_FLUSH, std::ptr::null_mut()),
                STATUS_SUCCESS
            );

            let fh_a = create_sample_file(exe_a, FILE_SHARE_READ | FILE_SHARE_WRITE, b"MZ-alpha");
            let fh_b = create_sample_file(exe_b, FILE_SHARE_READ | FILE_SHARE_WRITE, b"MZ-beta-2");
            let fh_excl = create_sample_file(exe_excl, 0, b"MZ-excl");

            // Populate live kernel32 AppCompat cache with alpha and beta.
            let mut req_a = pack_lookup(&a_nt_units, fh_a);
            let mut req_b = pack_lookup(&b_units, fh_b);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_b.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );

            let mut reason = 99u32;
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(reason, 0);
            assert_eq!(
                BaseCheckAppcompatCache(b_w.as_ptr(), fh_b, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(reason, 0);

            let (dumps_0, entries_0) = snapshot_for_test();
            assert_eq!(entries_0.len(), 2);
            assert_eq!(
                super::super::ShimDumpCache(NULL, NULL, std::ptr::null(), 0),
                TRUE
            );
            assert_eq!(snapshot_for_test().0, dumps_0 + 1);

            // 1. Flag verification: 4th parameter (nt_path / r9d != 0) immediately returns FALSE
            //    without evicting or clobbering LastError, even with bad paths/handles.
            teb::set_last_error(0x1122);
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), fh_a, TRUE, TRUE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), fh_a, FALSE, TRUE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE, 7),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(std::ptr::null(), NULL, TRUE, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x1122);
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                TRUE
            );

            // 2. Negative path / memory / handle / identity checks leave live entries intact.
            let pages = VirtualAlloc(
                std::ptr::null_mut(),
                0x8000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    pages.add(0x4000).cast(),
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                TRUE
            );
            // Unterminated UTF-16 prefix flush against PAGE_NOACCESS.
            for i in 0..4usize {
                let off = 0x4000 - (i + 1) * 2;
                pages.add(off).write(b'A');
                pages.add(off + 1).write(0);
            }
            let straddle_ptr = pages.add(0x4000 - 8).cast::<u16>();

            let empty = [0u16];
            let spaces = to_wide_z("   ");
            let trail_slash = to_wide_z(r"Q:\apphelp-c383\alpha.exe\");
            let raw_dev = to_wide_z(r"\\.\PhysicalDrive0");
            let nul_dev = to_wide_z("NUL");

            teb::set_last_error(0x3344);
            assert_eq!(
                ApphelpUpdateCacheEntry(std::ptr::null(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(empty.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(spaces.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(trail_slash.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(raw_dev.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(nul_dev.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(pages.add(0x4000).cast(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(straddle_ptr, fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(pages.add(0x4000).cast(), fh_a, TRUE, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3344);

            // Invalid, non-file, directory, and mismatched-file handles must fail without evicting.
            let h_event = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!h_event.is_null());
            let h_dir = CreateFileW(
                dir_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                NULL,
            );
            assert_ne!(h_dir, INVALID_HANDLE_VALUE);

            teb::set_last_error(0x3344);
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), 0xDEADusize as HANDLE, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), h_event, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), h_dir, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(dir_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                FALSE
            );
            // Cross-file identity mismatch: alpha path + beta handle must NOT evict alpha or beta.
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), fh_b, TRUE, FALSE),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3344);

            assert_eq!(CloseHandle(h_dir), TRUE);
            assert_eq!(CloseHandle(h_event), TRUE);
            assert_eq!(VirtualFree(pages.cast(), 0, MEM_RELEASE), TRUE);

            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(b_w.as_ptr(), fh_b, std::ptr::null(), &mut reason),
                TRUE
            );

            // 3. Name-only cache entry for a non-existent file cannot be evicted because
            //    AslFileOpen (`0x38fa8`) fails when the file does not genuinely exist.
            let mut req_missing = pack_lookup(&missing_units, INVALID_HANDLE_VALUE);
            assert_eq!(
                NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_UPDATE,
                    req_missing.as_mut_ptr().cast(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                BaseCheckAppcompatCache(
                    missing_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(missing_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(missing_w.as_ptr(), NULL, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(missing_w.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                BaseCheckAppcompatCache(
                    missing_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );

            // 4. Positive removal with odd-aligned `\??\...` path and caller handle:
            //    evicts alpha, preserves LastError, keeps fh_a open, leaves beta intact.
            let mut odd_nt = vec![0xAAu8; a_nt_w.len() * 2 + 2];
            for (i, &u) in a_nt_w.iter().enumerate() {
                odd_nt[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            teb::set_last_error(0x5566);
            assert_eq!(
                ApphelpUpdateCacheEntry(odd_nt.as_ptr().add(1).cast(), fh_a, TRUE, FALSE),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x5566);
            assert_eq!((odd_nt[0], *odd_nt.last().unwrap()), (0xAA, 0xAA));

            // Caller handle was borrowed (`bOwnHandle = 0`) and must still be usable.
            let mut fsize = 0i64;
            assert_eq!(GetFileSizeEx(fh_a, &mut fsize), TRUE);
            assert_eq!(fsize, 8);

            // Observed by BaseCheckAppcompatCache, NtApphelpCacheControl(LOOKUP), and ShimDumpCache.
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                FALSE
            );
            assert_eq!(reason, 1);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_LOOKUP, req_a.as_mut_ptr().cast()),
                STATUS_NOT_FOUND
            );
            // Second removal of already-evicted entry returns FALSE (STATUS_NOT_FOUND).
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                BaseCheckAppcompatCache(b_w.as_ptr(), fh_b, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(reason, 0);

            // 5. Flag verification: 3rd parameter (r8d == FALSE) is ignored on Win10/11
            //    (`0x3c070` -> `0x4096c`), so `(path, fh, FALSE, FALSE)` still removes.
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_w.as_ptr(), fh_a, FALSE, FALSE),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                FALSE
            );
            assert_eq!(reason, 1);

            // 6. Sentinel handles (INVALID_HANDLE_VALUE and NULL) open the genuine file,
            //    remove across `\\?\`, `sub\..\`, and relative paths, and close their own handle.
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_ext_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                FALSE
            );

            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(a_dotdot_w.as_ptr(), NULL, FALSE, FALSE),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                FALSE
            );

            {
                let _cwd = CwdGuard::enter(dir_win);
                let rel_a = to_wide_z("alpha.exe");
                assert_eq!(
                    NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    ApphelpUpdateCacheEntry(rel_a.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                    TRUE
                );
                assert_eq!(
                    BaseCheckAppcompatCache(a_w.as_ptr(), fh_a, std::ptr::null(), &mut reason),
                    FALSE
                );
            }

            // 7. Sharing-conflict vs borrowed-handle identity on an exclusively opened file.
            let mut req_excl = pack_lookup(&excl_units, fh_excl);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_excl.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(excl_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                BaseCheckAppcompatCache(excl_w.as_ptr(), fh_excl, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(excl_w.as_ptr(), fh_excl, TRUE, FALSE),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(excl_w.as_ptr(), fh_excl, std::ptr::null(), &mut reason),
                FALSE
            );

            // 8. Closed handle fails without evicting beta, then valid handle evicts beta.
            assert_eq!(CloseHandle(fh_a), TRUE);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_a.as_mut_ptr().cast()),
                crate::ntdll::STATUS_INVALID_HANDLE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(b_w.as_ptr(), fh_a, TRUE, FALSE),
                FALSE
            );
            assert_eq!(
                BaseCheckAppcompatCache(b_w.as_ptr(), fh_b, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(
                ApphelpUpdateCacheEntry(b_w.as_ptr(), fh_b, TRUE, FALSE),
                TRUE
            );
            assert_eq!(
                BaseCheckAppcompatCache(b_w.as_ptr(), fh_b, std::ptr::null(), &mut reason),
                FALSE
            );

            // Final dump & cleanup.
            let (dumps_end, entries_end) = snapshot_for_test();
            // Only the un-evictable `missing.exe` entry remains before flush.
            assert_eq!(entries_end.len(), 1);
            assert_eq!(
                super::super::ShimDumpCache(NULL, NULL, std::ptr::null(), 0),
                TRUE
            );
            assert_eq!(snapshot_for_test().0, dumps_end + 1);
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(snapshot_for_test().1.len(), 0);

            assert_eq!(CloseHandle(fh_b), TRUE);
            assert_eq!(CloseHandle(fh_excl), TRUE);
            assert_eq!(DeleteFileW(a_w.as_ptr()), TRUE);
            assert_eq!(DeleteFileW(b_w.as_ptr()), TRUE);
            assert_eq!(DeleteFileW(excl_w.as_ptr()), TRUE);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
