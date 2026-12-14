//! Retail-verified guest-local `kernel32.dll` exports covering the remaining
//! Wine 12 AppcompatCache, VDM, and console exceptions in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p` and `-d --x86-asm-syntax=intel`
//! against Microsoft x64 `kernel32.dll`
//! (SHA-256 `c81c6fb1fcb852c5f0c8660097362b41914d51eee512c4c284dbf7dbd4f729c3`):
//!
//! ## Implemented positive guest-local routes (5 exports)
//! - `BaseUpdateAppcompatCache` (retail ordinal `#75`, RVA `0x5ace0` ->
//!   `api-ms-win-core-appcompat-l1-1-0!BaseUpdateAppcompatCache`; worker
//!   `BaseUpdateAppcompatCacheWorker`, `#76`, RVA `0x77f90` -> helper `0x783dc`):
//!   `BOOL WINAPI BaseUpdateAppcompatCache(LPCWSTR lpszPathName, HANDLE hFile, BOOL bRemove)`.
//!   - Tests `bRemove` (`r8d`) first (`0x180077f94`); when `FALSE`, immediately
//!     returns `FALSE` (`0`) without mutating cache or Win32 `LastError`.
//!   - When `bRemove != FALSE`, normalizes `lpszPathName` and invokes
//!     `ntdll!NtApphelpCacheControl` (`0x180086168`) with service class `1`
//!     (`APPHELP_CACHE_SERVICE_REMOVE`, `0x180078450`), returning `TRUE` (`1`)
//!     iff `NT_SUCCESS(status)` (`not eax; shr eax, 31`), preserving `LastError`.
//!   - Backed by the existing process-local provider
//!     `crate::kernel32::appcompat_cache::nt::NtApphelpCacheControl`.
//! - `SetVDMCurrentDirectories` (retail ordinal `#1460`, RVA `0x600d0`):
//!   `BOOL WINAPI SetVDMCurrentDirectories(DWORD cch, LPSTR lpszz)`.
//!   - Checks console attachment via `BaseGetConsoleReference` (`0x180045c40`);
//!     if unattached (`-1`), calls `BaseSetLastNTError(STATUS_INVALID_PARAMETER)`
//!     (`ERROR_INVALID_PARAMETER = 87`) and returns `FALSE`.
//!   - When `cch == 0 || lpszz == NULL` (`0x18006012c..0x180060137`), returns
//!     `TRUE` immediately without altering stored directories.
//!   - Otherwise stages `cch` bytes (checked unaligned guest read; `ERROR_NOACCESS`
//!     on bad memory, `ERROR_NOT_ENOUGH_MEMORY` on oversize) and stores them for
//!     the attached console session (`BasepSetVDMCurDirs`, `0x1001000e`).
//! - `GetVDMCurrentDirectories` (retail ordinal `#842`, RVA `0x5fab0`):
//!   `DWORD WINAPI GetVDMCurrentDirectories(DWORD cch, LPSTR lpszz)`.
//!   - Checks console attachment (`0x18005faf1`); unattached sets
//!     `ERROR_INVALID_PARAMETER` and returns `0`.
//!   - Queries stored directories (`BasepGetVDMCurDirs`, `0x1001000f`): returns
//!     `0` when empty; when `cch == 0 || lpszz == NULL || cch < stored.len()`,
//!     sets `ERROR_INSUFFICIENT_BUFFER` (`122`, from `STATUS_BUFFER_TOO_SMALL`)
//!     and returns the required byte length (`0x18005fc07..0x18005fc0e`); when
//!     sufficient, performs a checked unaligned guest write and returns the byte
//!     count (`0` with `ERROR_NOACCESS` on unwritable destination per SEH
//!     `0x18005fbf8`).
//! - `ExitVDM` (retail ordinal `#387`, RVA `0x54470`):
//!   `VOID WINAPI ExitVDM(BOOL IsWow, ULONG iWowTask)`.
//!   - Queries console attachment (`0x1800544a5`), encodes `IsWow ? iWowTask : 0`,
//!     and sends `BasepExitVDM` (`0x10010008`), preserving `LastError`.
//!   - In guest-local state, exiting the DOS VDM (`IsWow == FALSE`) clears the
//!     attached console's stored VDM current directories (observable via
//!     `GetVDMCurrentDirectories`), while `IsWow != FALSE` leaves DOS VDM
//!     directories untouched.
//! - `RegisterWowBaseHandlers` (retail ordinal `#1245`, RVA `0x59650`):
//!   `VOID WINAPI RegisterWowBaseHandlers(PFNWOWGLOBALFREENOTIFY lpfn)`.
//!   - Stores `rcx` into process-global `g_pfnWowGlobalFreeNotify` (`0x1800bca90`),
//!     consulted by retail `GlobalFree` (RVA `0x279a0..0x279db`): when non-null,
//!     calls `lpfn(hMem) -> BOOL`; if `0`, `GlobalFree` returns `NULL` without
//!     freeing `hMem`; if non-zero, `GlobalFree` proceeds to `LocalFree(hMem)`.
//!   - Validates executable callback slots via `crate::kernel32::threadpool::valid_callback`
//!     on registration AND immediately prior to invocation (atomically retiring
//!     callbacks whose pages were de-executed, freed, or unloaded).
//!
//! ## Withheld Wine 12 exceptions
//! - Absent from retail x64 `kernel32.dll`: `ConsoleSubst`.
//! - Console APIs with no corresponding guest-visible backend:
//!   `InvalidateConsoleDIBits` (`#926`, RVA `0x73630`, requires unsupported
//!   `CONSOLE_GRAPHICS_BUFFER`), `RegisterConsoleOS2` (`#1239`, RVA `0x72f80`),
//!   `SetConsoleCursor` (`#1321`, RVA `0x72860`), `SetConsoleLocalEUDC` (`#1333`,
//!   RVA `0x730a0`), `SetConsoleOS2OemFormat` (`#1340`, RVA `0x73220`).
//! - CSRSS `basesrv` 16-bit NTVDM/WOW process-launch RPCs with no 16-bit VDM
//!   task launcher in this runtime (3): `GetNextVDMCommand` (`#687`, RVA `0x5f140`),
//!   `RegisterWowExec` (`#1246`, RVA `0x60050`, raw `NTSTATUS` return),
//!   `VDMOperationStarted` (`#1541`, RVA `0x60370` -> `BaseUpdateVDMEntry`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::kernel32::appcompat_cache::nt::NtApphelpCacheControl;
use crate::kernel32::file::{console_session, get_file};
use crate::kernel32::guest;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::kernel32::threadpool::valid_callback;
use crate::teb;
use crate::types::{err, BOOL, DWORD, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPSTR, TRUE};

/// `APPHELPCACHESERVICECLASS::ApphelpCacheServiceRemove` (retail `0x180078450`).
const APPHELP_CACHE_SERVICE_REMOVE: u32 = 1;

/// Matches `MAX_IMAGE_NAME_BYTES` (65,534 bytes = 32,767 UTF-16 code units) in
/// `crate::kernel32::appcompat_cache`.
const MAX_APPCOMPAT_PATH_UNITS: usize = 32_767;

/// Upper bound on process-local VDM current-directories buffer (1 MiB).
const MAX_VDM_CURDIR_BYTES: usize = 1024 * 1024;

static WOW_GLOBAL_FREE_NOTIFY: AtomicUsize = AtomicUsize::new(0);

/// Retail `kernel32.dll` ordinal `#75` (`BaseUpdateAppcompatCache`, RVA `0x5ace0`,
/// worker RVA `0x77f90` -> `0x783dc`).
///
/// When `remove == FALSE`, returns `FALSE` without modifying the AppCompat cache
/// or `LastError`. When `remove != FALSE`, validates `path_name` (checked
/// unaligned UTF-16 read) and any non-sentinel `file_handle`, then invokes
/// `NtApphelpCacheControl(ApphelpCacheServiceRemove, ...)` against the live
/// process-local AppCompat cache, returning `TRUE` iff the entry was removed.
pub unsafe extern "win64" fn BaseUpdateAppcompatCache(
    path_name: LPCWSTR,
    file_handle: HANDLE,
    remove: BOOL,
) -> BOOL {
    if remove == FALSE {
        return FALSE;
    }
    let saved = teb::last_error();
    let units = match guest::wide(path_name, MAX_APPCOMPAT_PATH_UNITS) {
        Ok(u) if !u.is_empty() => u,
        _ => {
            teb::set_last_error(saved);
            return FALSE;
        }
    };
    if !file_handle.is_null()
        && file_handle != INVALID_HANDLE_VALUE
        && get_file(file_handle).is_none()
    {
        teb::set_last_error(saved);
        return FALSE;
    }
    let Some(byte_len) = units
        .len()
        .checked_mul(2)
        .filter(|&n| n > 0 && n <= MAX_APPCOMPAT_PATH_UNITS * 2)
    else {
        teb::set_last_error(saved);
        return FALSE;
    };
    let byte_len = byte_len as u16;
    // Pack Win64 `APPHELP_CACHE_SERVICE_LOOKUP` (24 bytes):
    // [0..2] Length, [2..4] MaximumLength, [8..16] Buffer, [16..24] ImageHandle.
    let mut lookup = [0u8; 24];
    lookup[0..2].copy_from_slice(&byte_len.to_le_bytes());
    lookup[2..4].copy_from_slice(&byte_len.to_le_bytes());
    lookup[8..16].copy_from_slice(&(units.as_ptr() as usize).to_le_bytes());
    lookup[16..24].copy_from_slice(&(file_handle as usize).to_le_bytes());
    let status = NtApphelpCacheControl(APPHELP_CACHE_SERVICE_REMOVE, lookup.as_mut_ptr().cast());
    teb::set_last_error(saved);
    if status >= 0 {
        TRUE
    } else {
        FALSE
    }
}

/// Retail `kernel32.dll` ordinal `#1460` (`SetVDMCurrentDirectories`, RVA `0x600d0`).
///
/// Stores the raw byte-counted VDM current-directory block for the attached
/// console session. Fails with `ERROR_INVALID_PARAMETER` when detached, succeeds
/// without modifying stored state when `cch == 0 || lpszz == NULL`, and stages
/// guest memory via checked unaligned reads before taking the state lock.
pub unsafe extern "win64" fn SetVDMCurrentDirectories(cch: DWORD, lpszz: LPSTR) -> BOOL {
    let lifetime = {
        let session = console_session().lock().unwrap();
        if !session.attached {
            return guest::fail(err::ERROR_INVALID_PARAMETER);
        }
        session.data.lifetime.clone()
    };
    if cch == 0 || lpszz.is_null() {
        return TRUE;
    }
    let len = cch as usize;
    if len > MAX_VDM_CURDIR_BYTES {
        return guest::fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    if !guest_io_accessible(lpszz as usize, len, false) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mut staged = vec![0u8; len];
    if read_guest_io_bytes(lpszz.cast(), &mut staged).is_err() {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mut session = console_session().lock().unwrap();
    if !session.attached || !Arc::ptr_eq(&session.data.lifetime, &lifetime) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    session.data.vdm_dirs = staged;
    TRUE
}

/// Retail `kernel32.dll` ordinal `#842` (`GetVDMCurrentDirectories`, RVA `0x5fab0`).
///
/// Retrieves the stored VDM current-directory block for the attached console
/// session. Returns `0` with `ERROR_INVALID_PARAMETER` when detached; returns
/// `0` when empty; sets `ERROR_INSUFFICIENT_BUFFER` and returns the required
/// byte length when `cch == 0 || lpszz == NULL || cch < stored.len()`; copies
/// via checked unaligned guest write and returns the byte length when sufficient
/// (`0` with `ERROR_NOACCESS` if destination is unwritable).
pub unsafe extern "win64" fn GetVDMCurrentDirectories(cch: DWORD, lpszz: LPSTR) -> DWORD {
    let snapshot = {
        let session = console_session().lock().unwrap();
        if !session.attached {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        let dirs = &session.data.vdm_dirs;
        if dirs.is_empty() {
            return 0;
        }
        dirs.clone()
    };
    let required = snapshot.len() as DWORD;
    if cch == 0 || lpszz.is_null() || (cch as usize) < snapshot.len() {
        teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return required;
    }
    if guest::write(lpszz, &snapshot).is_err() {
        teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    required
}

/// Retail `kernel32.dll` ordinal `#387` (`ExitVDM`, RVA `0x54470`).
///
/// Preserves `LastError`. When attached to a console and `is_wow == FALSE`,
/// tears down the console's stored DOS VDM current directories; when
/// `is_wow != FALSE`, leaves DOS VDM directories intact.
pub unsafe extern "win64" fn ExitVDM(is_wow: BOOL, _wow_task: u32) {
    let mut session = console_session().lock().unwrap();
    if session.attached && is_wow == FALSE {
        session.data.vdm_dirs.clear();
    }
}

/// Retail `kernel32.dll` ordinal `#1245` (`RegisterWowBaseHandlers`, RVA `0x59650`).
///
/// Installs or clears (`NULL`) the process-local WOW `GlobalFree` notification
/// callback (`BOOL (WINAPI *)(HGLOBAL)`). Non-null pointers must refer to a
/// live, committed, executable code slot; non-executable or unmapped pointers
/// are rejected with `ERROR_INVALID_PARAMETER` without replacing the active slot.
pub unsafe extern "win64" fn RegisterWowBaseHandlers(handler: *const c_void) {
    let addr = handler as usize;
    if addr == 0 {
        WOW_GLOBAL_FREE_NOTIFY.store(0, Ordering::Release);
        return;
    }
    if !valid_callback(addr) {
        log::warn!(
            "RegisterWowBaseHandlers: rejecting non-executable or unmapped callback {addr:#x}"
        );
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return;
    }
    WOW_GLOBAL_FREE_NOTIFY.store(addr, Ordering::Release);
}

/// Pre-free hook for `crate::kernel32::memory::GlobalFree` (matching retail
/// `kernel32.dll` RVA `0x279a0..0x279db`).
///
/// Returns `true` when `GlobalFree` should proceed with `LocalFree(handle)`, or
/// `false` when the registered WOW callback claimed `handle` (returned `0`), in
/// which case `GlobalFree` returns `NULL` without freeing `handle`.
///
/// Re-validates the executable slot before every dispatch so callbacks whose
/// page was de-executed, freed, or unloaded are atomically retired instead of
/// executed.
pub(crate) unsafe fn notify_wow_global_free(handle: HANDLE) -> bool {
    let cb = WOW_GLOBAL_FREE_NOTIFY.load(Ordering::Acquire);
    if cb == 0 {
        return true;
    }
    if !valid_callback(cb) {
        let _ = WOW_GLOBAL_FREE_NOTIFY.compare_exchange(cb, 0, Ordering::AcqRel, Ordering::Acquire);
        log::warn!("GlobalFree: retiring stale WOW callback {cb:#x} (no longer executable)");
        return true;
    }
    let proceed = (crate::call_guest8(cb, handle as u64, 0, 0, 0, 0, 0, 0, 0) as u32) != 0;
    proceed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::appcompat_cache::BaseCheckAppcompatCache;
    use crate::kernel32::console::tests::Session;
    use crate::kernel32::file::{AllocConsole, CreateFileW, DeleteFileW, FreeConsole, WriteFile};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_EXECUTE_READ, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::ntdll::STATUS_SUCCESS;
    use crate::strings::to_wide_z;

    const APPHELP_CACHE_SERVICE_UPDATE: u32 = 2;
    const APPHELP_CACHE_SERVICE_FLUSH: u32 = 3;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

    struct WowHandlerGuard;
    impl Drop for WowHandlerGuard {
        fn drop(&mut self) {
            unsafe { RegisterWowBaseHandlers(std::ptr::null()) };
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

    #[test]
    fn base_update_appcompat_cache_removes_live_entries_and_validates_inputs() {
        let dir = std::env::temp_dir().join(format!("k32_retail50_appc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\retail50-appc", &dir);

        let win_dos = r"Q:\retail50-appc\target.exe";
        let win_nt = r"\??\q:/retail50-appc/TARGET.EXE";
        let dos_w = to_wide_z(win_dos);
        let nt_w = to_wide_z(win_nt);
        let nt_units: Vec<u16> = win_nt.encode_utf16().collect();

        unsafe {
            let _: unsafe extern "win64" fn(LPCWSTR, HANDLE, BOOL) -> BOOL =
                BaseUpdateAppcompatCache;

            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_FLUSH, std::ptr::null_mut()),
                STATUS_SUCCESS
            );

            let fh = CreateFileW(
                dos_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            let payload = b"MZ-retail50";
            assert_eq!(
                WriteFile(
                    fh,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                ),
                TRUE
            );

            // Insert into live Appcompat cache via NtApphelpCacheControl(UPDATE).
            let mut req = pack_lookup(&nt_units, fh);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            let mut reason = 99u32;
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), fh, std::ptr::null(), &mut reason),
                TRUE
            );
            assert_eq!(reason, 0);

            // remove == FALSE returns FALSE without evicting or clobbering LastError.
            teb::set_last_error(0x1234);
            assert_eq!(BaseUpdateAppcompatCache(dos_w.as_ptr(), fh, FALSE), FALSE);
            assert_eq!(teb::last_error(), 0x1234);
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), fh, std::ptr::null(), &mut reason),
                TRUE
            );

            // Invalid non-sentinel handle fails without evicting.
            assert_eq!(
                BaseUpdateAppcompatCache(dos_w.as_ptr(), 0xDEADusize as HANDLE, TRUE),
                FALSE
            );
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), fh, std::ptr::null(), &mut reason),
                TRUE
            );

            // Odd-aligned UTF-16 path with remove == TRUE removes the live entry.
            let mut odd_path = vec![0xAAu8; nt_w.len() * 2 + 2];
            for (i, &u) in nt_w.iter().enumerate() {
                odd_path[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            teb::set_last_error(0x5678);
            assert_eq!(
                BaseUpdateAppcompatCache(odd_path.as_ptr().add(1).cast(), fh, TRUE),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x5678);
            assert_eq!(odd_path[0], 0xAA);
            assert_eq!(*odd_path.last().unwrap(), 0xAA);

            // Entry is now absent; second removal returns FALSE.
            assert_eq!(
                BaseCheckAppcompatCache(dos_w.as_ptr(), fh, std::ptr::null(), &mut reason),
                FALSE
            );
            assert_eq!(BaseUpdateAppcompatCache(dos_w.as_ptr(), fh, TRUE), FALSE);

            // Name-only entry removed with INVALID_HANDLE_VALUE.
            let mut name_req = pack_lookup(&nt_units, INVALID_HANDLE_VALUE);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, name_req.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                BaseUpdateAppcompatCache(dos_w.as_ptr(), INVALID_HANDLE_VALUE, TRUE),
                TRUE
            );

            // Null, empty, and PAGE_NOACCESS paths return FALSE safely.
            let empty = [0u16];
            assert_eq!(BaseUpdateAppcompatCache(std::ptr::null(), fh, TRUE), FALSE);
            assert_eq!(BaseUpdateAppcompatCache(empty.as_ptr(), fh, TRUE), FALSE);
            let noacc = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_NOACCESS,
            );
            assert!(!noacc.is_null());
            assert_eq!(BaseUpdateAppcompatCache(noacc.cast(), fh, TRUE), FALSE);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            assert_eq!(CloseHandle(fh), TRUE);
            assert_eq!(DeleteFileW(dos_w.as_ptr()), TRUE);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdm_current_directories_and_exit_vdm_roundtrip_and_memory_guards() {
        let _session = Session::new();

        unsafe {
            let _: unsafe extern "win64" fn(DWORD, LPSTR) -> BOOL = SetVDMCurrentDirectories;
            let _: unsafe extern "win64" fn(DWORD, LPSTR) -> DWORD = GetVDMCurrentDirectories;
            let _: unsafe extern "win64" fn(BOOL, u32) = ExitVDM;

            // Unattached console rejects Set/Get with ERROR_INVALID_PARAMETER.
            assert_eq!(FreeConsole(), TRUE);
            let mut probe = [0u8; 16];
            assert_eq!(SetVDMCurrentDirectories(4, probe.as_mut_ptr()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetVDMCurrentDirectories(16, probe.as_mut_ptr()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Attach console: initially empty.
            assert_eq!(AllocConsole(), TRUE);
            assert_eq!(GetVDMCurrentDirectories(0, std::ptr::null_mut()), 0);
            assert_eq!(GetVDMCurrentDirectories(16, probe.as_mut_ptr()), 0);

            // Zero length or null pointer is a TRUE no-op (retail 0x18006012c).
            assert_eq!(SetVDMCurrentDirectories(0, probe.as_mut_ptr()), TRUE);
            assert_eq!(SetVDMCurrentDirectories(8, std::ptr::null_mut()), TRUE);
            assert_eq!(GetVDMCurrentDirectories(0, std::ptr::null_mut()), 0);

            // Store odd-aligned multi-drive directory block.
            let payload = b"C=C:\\DOS\0D=D:\\BIN\0\0";
            let mut odd_in = vec![0x55u8; payload.len() + 2];
            odd_in[1..1 + payload.len()].copy_from_slice(payload);
            assert_eq!(
                SetVDMCurrentDirectories(payload.len() as DWORD, odd_in.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(odd_in[0], 0x55);
            assert_eq!(*odd_in.last().unwrap(), 0x55);

            // Zero/null SetVDMCurrentDirectories preserves existing stored block.
            assert_eq!(
                SetVDMCurrentDirectories(0, odd_in.as_mut_ptr().add(1)),
                TRUE
            );
            assert_eq!(SetVDMCurrentDirectories(4, std::ptr::null_mut()), TRUE);

            // Insufficient buffer & size-query return required length + ERROR_INSUFFICIENT_BUFFER.
            teb::set_last_error(0);
            assert_eq!(
                GetVDMCurrentDirectories(0, std::ptr::null_mut()),
                payload.len() as DWORD
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            let mut short_out = [0xCCu8; 8];
            teb::set_last_error(0);
            assert_eq!(
                GetVDMCurrentDirectories(short_out.len() as DWORD, short_out.as_mut_ptr()),
                payload.len() as DWORD
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(short_out, [0xCCu8; 8]);

            // Sufficient odd-aligned output copies exact bytes and preserves sentinels.
            let mut odd_out = vec![0xBBu8; payload.len() + 2];
            assert_eq!(
                GetVDMCurrentDirectories(payload.len() as DWORD, odd_out.as_mut_ptr().add(1)),
                payload.len() as DWORD
            );
            assert_eq!(&odd_out[1..1 + payload.len()], payload);
            assert_eq!(odd_out[0], 0xBB);
            assert_eq!(*odd_out.last().unwrap(), 0xBB);

            // Memory protection & oversize guards.
            let ro = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READONLY,
            );
            let noacc = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_NOACCESS,
            );
            assert!(!ro.is_null() && !noacc.is_null());
            assert_eq!(
                GetVDMCurrentDirectories(payload.len() as DWORD, ro.cast()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                GetVDMCurrentDirectories(payload.len() as DWORD, noacc.cast()),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(SetVDMCurrentDirectories(16, noacc.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                SetVDMCurrentDirectories((MAX_VDM_CURDIR_BYTES + 1) as DWORD, odd_in.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            // ExitVDM(TRUE, task) preserves DOS VDM dirs and LastError; ExitVDM(FALSE, 0) clears.
            teb::set_last_error(0x4321);
            ExitVDM(TRUE, 1);
            assert_eq!(teb::last_error(), 0x4321);
            assert_eq!(
                GetVDMCurrentDirectories(0, std::ptr::null_mut()),
                payload.len() as DWORD
            );

            teb::set_last_error(0x8765);
            ExitVDM(FALSE, 0);
            assert_eq!(teb::last_error(), 0x8765);
            assert_eq!(GetVDMCurrentDirectories(0, std::ptr::null_mut()), 0);
        }
    }

    #[test]
    fn register_wow_base_handlers_validates_exec_slots_and_retires_stale_callbacks() {
        static HITS: AtomicUsize = AtomicUsize::new(0);
        static LAST_HANDLE: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "win64" fn cb_suppress(h: HANDLE) -> BOOL {
            HITS.fetch_add(1, Ordering::AcqRel);
            LAST_HANDLE.store(h as usize, Ordering::Release);
            FALSE
        }
        unsafe extern "win64" fn cb_allow(h: HANDLE) -> BOOL {
            HITS.fetch_add(1, Ordering::AcqRel);
            LAST_HANDLE.store(h as usize, Ordering::Release);
            TRUE
        }

        let _guard = WowHandlerGuard;
        HITS.store(0, Ordering::Release);
        LAST_HANDLE.store(0, Ordering::Release);

        unsafe {
            let _: unsafe extern "win64" fn(*const c_void) = RegisterWowBaseHandlers;

            // Default (unregistered) allows GlobalFree to proceed.
            let fake_h = 0x1234usize as HANDLE;
            assert!(notify_wow_global_free(fake_h));
            assert_eq!(HITS.load(Ordering::Acquire), 0);

            // Register suppressing callback (returns FALSE => GlobalFree skips free).
            RegisterWowBaseHandlers(cb_suppress as *const c_void);
            assert!(!notify_wow_global_free(fake_h));
            assert_eq!(HITS.load(Ordering::Acquire), 1);
            assert_eq!(LAST_HANDLE.load(Ordering::Acquire), fake_h as usize);

            // Reject non-executable stack buffer without overwriting active handler.
            let rw_buf = [0x90u8; 16];
            teb::set_last_error(0);
            RegisterWowBaseHandlers(rw_buf.as_ptr().cast());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(!notify_wow_global_free(fake_h));
            assert_eq!(HITS.load(Ordering::Acquire), 2);

            // Replace with allowing callback (returns TRUE => GlobalFree proceeds).
            RegisterWowBaseHandlers(cb_allow as *const c_void);
            assert!(notify_wow_global_free(0x5678usize as HANDLE));
            assert_eq!(HITS.load(Ordering::Acquire), 3);
            assert_eq!(LAST_HANDLE.load(Ordering::Acquire), 0x5678);

            // Clear via NULL.
            RegisterWowBaseHandlers(std::ptr::null());
            assert!(notify_wow_global_free(fake_h));
            assert_eq!(HITS.load(Ordering::Acquire), 3);

            // Executable VirtualAlloc slot accepted, then retired safely once unprotected/freed.
            let exec_slot = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            );
            assert!(!exec_slot.is_null());
            teb::set_last_error(0);
            RegisterWowBaseHandlers(exec_slot);
            assert_eq!(teb::last_error(), 0);
            assert_eq!(
                WOW_GLOBAL_FREE_NOTIFY.load(Ordering::Acquire),
                exec_slot as usize
            );

            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(exec_slot, 0x4000, PAGE_READWRITE, &mut old),
                TRUE
            );
            assert!(notify_wow_global_free(fake_h));
            assert_eq!(WOW_GLOBAL_FREE_NOTIFY.load(Ordering::Acquire), 0);
            assert_eq!(VirtualFree(exec_slot, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn retail_kernel32_50_exports_bound_and_withheld_stay_stubs() {
        for name in [
            "BaseUpdateAppcompatCache",
            "ExitVDM",
            "GetVDMCurrentDirectories",
            "RegisterWowBaseHandlers",
            "SetVDMCurrentDirectories",
        ] {
            let ptr = crate::lookup("kernel32.dll", name).expect(name);
            assert!(
                !crate::is_wine_stub(ptr),
                "kernel32.dll!{name} must not be a wine stub"
            );
        }
        for withheld in [
            "ConsoleSubst",
            "GetNextVDMCommand",
            "InvalidateConsoleDIBits",
            "RegisterConsoleOS2",
            "RegisterWowExec",
            "SetConsoleCursor",
            "SetConsoleLocalEUDC",
            "SetConsoleOS2OemFormat",
            "VDMOperationStarted",
        ] {
            let ptr = crate::lookup("kernel32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(ptr),
                "kernel32.dll!{withheld} must remain a wine stub"
            );
        }
    }
}
