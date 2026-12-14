//! Guest-local `kernelbase.dll` process DLL/EXE search-path cache exports
//! replacing Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `BaseGetProcessDllPath`
//! - `BaseGetProcessExePath`
//! - `BaseReleaseProcessDllPath`
//! - `BaseReleaseProcessExePath`
//! - `BaseInvalidateDllSearchPathCache`
//! - `BaseInvalidateProcessSearchPathCache`
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and PE/CodeView inspection against Microsoft Windows 7 SP1 x64 `kernelbase.dll`
//! (`6.1.7601.17514`, MSDL key `4CE7C78C6b000`, SHA-256
//! `21aa4779fc21e762178517268c95467238c92851ad9160bffc36b2379c58337f`; removed
//! in Windows 8+ where callers migrated to `ntdll!RtlGetSearchPath`,
//! `ntdll!RtlGetExePath`, and `ntdll!RtlReleasePath`):
//!
//! - `BaseGetProcessDllPath` (ordinal `#30`, RVA `0xee00`):
//!   `LPWSTR WINAPI BaseGetProcessDllPath(LPCWSTR lpModuleName, LPVOID lpEnvironment, PULONG_PTR pCookie)`.
//!   Extracts the application directory from `lpModuleName` when non-NULL and
//!   containing `'\\'` (retaining the trailing `'\\'` when only a single `'\\'`
//!   is present, e.g. `C:\foo.dll` -> `C:\`; otherwise stripping the final `'\\'`),
//!   falling back to the current process executable directory. Treats
//!   `lpEnvironment == NULL` or equal to `PEB->ProcessParameters->Environment`
//!   as the live process environment (cache-eligible). Builds the semicolon-joined
//!   UTF-16 DLL search path using:
//!   - `AppDir;DllDir;System32;System;Windows;PATH` when `SetDllDirectoryW` is active
//!     (omitting `.`, and omitting `DllDir` when set to `""`);
//!   - `AppDir;System32;System;Windows;.;PATH` when `SafeDllSearchMode != 0` (default);
//!   - `AppDir;.;System32;System;Windows;PATH` when guest registry
//!     `HKLM\System\CurrentControlSet\Control\Session Manager\SafeDllSearchMode` is `0`.
//!   Writes a non-zero cache cookie (or `usize::MAX` for uncached custom-dir /
//!   custom-environment allocations) to `*pCookie` and returns a runtime-owned
//!   NUL-terminated UTF-16 buffer owned until `BaseReleaseProcessDllPath`.
//!   Preserves LastError.
//!
//! - `BaseGetProcessExePath` (ordinal `#31`, RVA `0x164d0`):
//!   `LPWSTR WINAPI BaseGetProcessExePath(LPCWSTR lpExeName, PULONG_PTR pCookie)`.
//!   Uses the current process executable directory and queries
//!   `NeedCurrentDirectoryForExePathW(lpExeName)` semantics (`lpExeName == NULL`,
//!   contains `'\\'`, or `NoDefaultCurrentDirectoryInExePath` absent => include `.`).
//!   Builds `AppDir;.;System32;System;Windows;PATH` (with `.`) or
//!   `AppDir;System32;System;Windows;PATH` (without `.`). Returns a cached entry
//!   and its cookie when matching, or a standalone uncached buffer (`*pCookie = usize::MAX`)
//!   when the cached `has_cwd` sense differs. Preserves LastError.
//!
//! - `BaseReleaseProcessDllPath` (ordinal `#34`, RVA `0xee70`) and
//!   `BaseReleaseProcessExePath` (ordinal `#35`, RVA `0x16530`):
//!   `NTSTATUS WINAPI BaseReleaseProcess{Dll,Exe}Path(LPWSTR lpPath, ULONG_PTR ulCookie)`.
//!   `ulCookie == 0` is a `STATUS_SUCCESS` no-op; `ulCookie == usize::MAX` frees an
//!   owned uncached runtime-owned allocation for that domain; otherwise decrements the
//!   reference count on the domain's cache entry and frees its runtime-owned buffer
//!   once retired and unreferenced. Unknown, cross-domain, or double-released
//!   cookies/pointers return `STATUS_INVALID_PARAMETER` without heap corruption.
//!   Preserves LastError.
//!
//! - `BaseInvalidateDllSearchPathCache` (ordinal `#32`, RVA `0x3f990`) and
//!   `BaseInvalidateProcessSearchPathCache` (ordinal `#33`, RVA `0x3f970`):
//!   `NTSTATUS WINAPI BaseInvalidate{Dll,Process}SearchPathCache(void)`.
//!   Retires the active cached entry (`DllSearchPath` and `ExeSearchPath`
//!   respectively; `SearchPathW` in `kernel32::file` computes uncached live paths),
//!   deferring buffer deallocation until all active readers release their cookies,
//!   and returns `STATUS_SUCCESS` while preserving LastError.
//!
//! # Limitations
//! - All caches, environment queries, and heap allocations are strictly local to
//!   the guest process; no host environment, host loader, or cross-process state
//!   is mutated.
//! - `kernel32::file::SearchPathW` computes default search paths live without an
//!   internal cache, so `BaseInvalidateProcessSearchPathCache` retires the active
//!   `ExeSearchPath` cache entry to ensure genuine observable invalidation with
//!   zero unused state.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::advapi32;
use crate::kernel32::guest;
use crate::kernel32::module;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::ntdll::{self, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::process;
use crate::strings::{to_wide, to_wide_z};
use crate::teb;
use crate::types::{err, HANDLE, LPCWSTR, LPWSTR, NTSTATUS};

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const SEMICOLON: u16 = b';' as u16;
const EQUALS: u16 = b'=' as u16;
const DOT: [u16; 1] = [b'.' as u16];
const PATH_KEY_UPPER: [u16; 4] = [b'P' as u16, b'A' as u16, b'T' as u16, b'H' as u16];

const UNCACHED_COOKIE: usize = usize::MAX;
const MAX_PATH_UNITS: usize = 32_768;
const MAX_ENV_UNITS: usize = 1024 * 1024;
const PEB_PROCESS_PARAMETERS_OFFSET: usize = 0x20;
const PROCESS_PARAMS_ENVIRONMENT_OFFSET: usize = 0x80;

#[derive(PartialEq)]
struct PathKey {
    exe_path: String,
    dll_dir: Option<Vec<u16>>,
    safe_dll_mode: bool,
    env_gen: u32,
}

struct CachedEntry {
    cookie: usize,
    key: PathKey,
    has_cwd: bool,
    readers: usize,
    path: Box<[u16]>,
}

#[derive(Default)]
struct PathCacheDomain {
    active: Option<CachedEntry>,
    retired: BTreeMap<usize, CachedEntry>,
    uncached: BTreeMap<usize, Box<[u16]>>,
}

impl PathCacheDomain {
    fn retire_active(&mut self) {
        if let Some(old) = self.active.take().filter(|entry| entry.readers != 0) {
            self.retired.insert(old.cookie, old);
        }
    }
}

static NEXT_COOKIE: AtomicUsize = AtomicUsize::new(1);
static DLL_CACHE: OnceLock<Mutex<PathCacheDomain>> = OnceLock::new();
static EXE_CACHE: OnceLock<Mutex<PathCacheDomain>> = OnceLock::new();

fn dll_cache() -> &'static Mutex<PathCacheDomain> {
    DLL_CACHE.get_or_init(|| Mutex::new(PathCacheDomain::default()))
}

fn exe_cache() -> &'static Mutex<PathCacheDomain> {
    EXE_CACHE.get_or_init(|| Mutex::new(PathCacheDomain::default()))
}

fn next_cookie() -> usize {
    loop {
        let c = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
        if c != 0 && c != UNCACHED_COOKIE {
            return c;
        }
    }
}

fn process_exe_path() -> String {
    crate::try_loader()
        .and_then(|loader| loader.module_path(None))
        .or_else(|| process::try_config().map(|config| config.exe_path.clone()))
        .unwrap_or_default()
}

/// Retail `BasepGetAppPath` (`0xe620` + `0x2042b`) backslash directory rule:
/// - Requires at least one `'\\'` in `lpModuleName` (returns `None` otherwise so
///   caller falls back to the process executable directory).
/// - If there is only a single `'\\'` (e.g. `C:\foo.dll`), keeps the trailing `'\\'`.
/// - If there are multiple `'\\'` separators (e.g. `C:\dir\foo.dll`), strips the final `'\\'`.
fn app_dir_from_module(units: &[u16]) -> Option<Vec<u16>> {
    let first = units.iter().position(|&c| c == BACKSLASH)?;
    let last = units.iter().rposition(|&c| c == BACKSLASH)?;
    if first == last {
        Some(units[..=last].to_vec())
    } else {
        Some(units[..last].to_vec())
    }
}

fn app_dir_from_exe(exe: &str) -> Vec<u16> {
    let units = to_wide(exe);
    let Some(first) = units.iter().position(|&c| c == BACKSLASH || c == SLASH) else {
        return Vec::new();
    };
    let Some(last) = units.iter().rposition(|&c| c == BACKSLASH || c == SLASH) else {
        return Vec::new();
    };
    if first == last {
        units[..=last].to_vec()
    } else {
        units[..last].to_vec()
    }
}

unsafe fn peb_environment_ptr() -> usize {
    let peb = teb::peb();
    if peb.is_null() {
        return 0;
    }
    let Ok(pp) = guest::read(peb.cast::<u8>().wrapping_add(PEB_PROCESS_PARAMETERS_OFFSET)) else {
        return 0;
    };
    let params = usize::from_le_bytes(pp) as *const u8;
    guest::read(params.wrapping_add(PROCESS_PARAMS_ENVIRONMENT_OFFSET))
        .map(usize::from_le_bytes)
        .unwrap_or(0)
}

/// Safely scan a guest UTF-16 double-NUL environment block (supporting odd/unaligned
/// pointers) and extract the `PATH` value if present.
unsafe fn read_custom_env_path(env_ptr: *const c_void) -> Result<Option<Vec<u16>>, ()> {
    let mut cursor = env_ptr as usize;
    let mut consumed = 0usize;
    while consumed < MAX_ENV_UNITS {
        let remaining = MAX_ENV_UNITS - consumed;
        let row = guest::wide(cursor as *const u16, remaining).map_err(|_| ())?;
        if row.is_empty() {
            return Ok(None);
        }
        if row.len() >= PATH_KEY_UPPER.len() + 1
            && row[PATH_KEY_UPPER.len()] == EQUALS
            && row[..PATH_KEY_UPPER.len()]
                .iter()
                .copied()
                .map(ntdll::upcase_unit)
                .eq(PATH_KEY_UPPER.iter().copied())
        {
            return Ok(Some(row[PATH_KEY_UPPER.len() + 1..].to_vec()));
        }
        let step_units = row.len().checked_add(1).ok_or(())?;
        let step_bytes = step_units.checked_mul(2).ok_or(())?;
        cursor = cursor.checked_add(step_bytes).ok_or(())?;
        consumed = consumed.checked_add(step_units).ok_or(())?;
    }
    Err(())
}

/// Query guest `HKLM\System\CurrentControlSet\Control\Session Manager\SafeDllSearchMode`.
/// Defaults to `true` (Windows Vista/7+ default) unless explicitly set to `REG_DWORD 0`.
fn query_safe_dll_search_mode() -> bool {
    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    let sub = to_wide_z(r"System\CurrentControlSet\Control\Session Manager");
    let val_name = to_wide_z("SafeDllSearchMode");
    let mut val = 1u32;
    let mut len = size_of::<u32>() as u32;
    let saved = teb::last_error();
    let rc = unsafe {
        advapi32::RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            val_name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut val as *mut u32).cast(),
            &mut len,
        )
    };
    teb::set_last_error(saved);
    if rc == err::ERROR_SUCCESS && len == size_of::<u32>() as u32 {
        val != 0
    } else {
        true
    }
}

fn push_segment(out: &mut Vec<u16>, seg: &[u16]) {
    if seg.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(SEMICOLON);
    }
    out.extend_from_slice(seg);
}

fn push_default_system_dirs(out: &mut Vec<u16>) {
    push_segment(out, &to_wide(SYSTEM_DIR));
    push_segment(out, &to_wide(&format!(r"{WINDOWS_DIR}\system")));
    push_segment(out, &to_wide(WINDOWS_DIR));
}

fn build_dll_search_path(
    app_dir: &[u16],
    legacy_dll_dir: Option<&[u16]>,
    safe_dll_mode: bool,
    path_env: Option<&[u16]>,
) -> Vec<u16> {
    let mut out = Vec::new();
    push_segment(&mut out, app_dir);
    if let Some(dir) = legacy_dll_dir {
        push_segment(&mut out, dir);
        push_default_system_dirs(&mut out);
    } else if safe_dll_mode {
        push_default_system_dirs(&mut out);
        push_segment(&mut out, &DOT);
    } else {
        push_segment(&mut out, &DOT);
        push_default_system_dirs(&mut out);
    }
    if let Some(env_path) = path_env {
        push_segment(&mut out, env_path);
    }
    out
}

fn build_exe_search_path(app_dir: &[u16], need_cwd: bool, path_env: Option<&[u16]>) -> Vec<u16> {
    let mut out = Vec::new();
    push_segment(&mut out, app_dir);
    if need_cwd {
        push_segment(&mut out, &DOT);
    }
    push_default_system_dirs(&mut out);
    if let Some(env_path) = path_env {
        push_segment(&mut out, env_path);
    }
    out
}

unsafe fn write_cookie(out: *mut usize, cookie: usize) -> Result<(), ()> {
    guest::write(out, &cookie.to_le_bytes()).map_err(|_| ())
}

// Windows exposes borrowed writable buffers. Keep ownership outside the guest
// heap so an invalid HeapFree cannot retire another reader's path.
unsafe fn issue_path(
    domain: &Mutex<PathCacheDomain>,
    mut units: Vec<u16>,
    key: Option<PathKey>,
    has_cwd: bool,
    out: *mut usize,
) -> LPWSTR {
    units.push(0);
    let mut path = units.into_boxed_slice();
    let (ptr, cookie) = {
        let mut cache = domain.lock().unwrap_or_else(|e| e.into_inner());
        let active = cache
            .active
            .as_mut()
            .filter(|entry| Some(&entry.key) == key.as_ref());
        if let Some(entry) = active.filter(|entry| entry.has_cwd == has_cwd) {
            entry.readers += 1;
            (entry.path.as_mut_ptr(), entry.cookie)
        } else {
            let ptr = path.as_mut_ptr();
            // An EXE request with different CWD policy doesn't displace
            // an otherwise matching entry. Explicit environments never cache.
            if let Some(key) =
                key.filter(|k| !cache.active.as_ref().is_some_and(|entry| &entry.key == k))
            {
                cache.retire_active();
                let cookie = next_cookie();
                cache.active = Some(CachedEntry {
                    cookie,
                    key,
                    has_cwd,
                    readers: 1,
                    path,
                });
                (ptr, cookie)
            } else {
                cache.uncached.insert(ptr as usize, path);
                (ptr, UNCACHED_COOKIE)
            }
        }
    };
    if write_cookie(out, cookie).is_err() {
        release_path_in(domain, ptr, cookie);
        return null_mut();
    }
    ptr
}

fn release_path_in(domain: &Mutex<PathCacheDomain>, path: LPWSTR, cookie: usize) -> NTSTATUS {
    if cookie == 0 {
        return STATUS_SUCCESS;
    }
    let mut cache = domain.lock().unwrap_or_else(|e| e.into_inner());
    if cookie == UNCACHED_COOKIE {
        return if cache.uncached.remove(&(path as usize)).is_some() {
            STATUS_SUCCESS
        } else {
            STATUS_INVALID_PARAMETER
        };
    }
    let PathCacheDomain {
        active, retired, ..
    } = &mut *cache;
    let Some(entry) = active
        .as_mut()
        .filter(|entry| entry.cookie == cookie)
        .or_else(|| retired.get_mut(&cookie))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    if entry.readers == 0 || entry.path.as_ptr() != path {
        return STATUS_INVALID_PARAMETER;
    }
    entry.readers -= 1;
    if entry.readers == 0 {
        retired.remove(&cookie);
    }
    STATUS_SUCCESS
}

fn invalidate_domain(domain: &Mutex<PathCacheDomain>) -> NTSTATUS {
    domain
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retire_active();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn BaseGetProcessDllPath(
    module_name: LPCWSTR,
    environment: *const c_void,
    release_cookie: *mut usize,
) -> LPWSTR {
    if release_cookie.is_null() || !guest::writable(release_cookie, size_of::<usize>()) {
        return null_mut();
    }

    let module_units = if module_name.is_null() {
        None
    } else {
        match guest::wide(module_name, MAX_PATH_UNITS) {
            Ok(units) => Some(units),
            Err(_) => return null_mut(),
        }
    };

    let custom_env_path = if environment.is_null() {
        None
    } else {
        let peb_env = peb_environment_ptr();
        if peb_env != 0 && environment as usize == peb_env {
            None
        } else {
            match read_custom_env_path(environment) {
                Ok(path_val) => Some(path_val),
                Err(()) => return null_mut(),
            }
        }
    };

    let exe_path = process_exe_path();
    let exe_app_dir = app_dir_from_exe(&exe_path);
    let requested_app_dir = module_units.as_deref().and_then(app_dir_from_module);
    let (_, legacy_dll_dir, _) = module::dll_search_paths();
    let safe_dll_mode = query_safe_dll_search_mode();
    let env_gen = process::ENV_GEN.load(Ordering::Acquire);

    let effective_app_dir = requested_app_dir.as_deref().unwrap_or(&exe_app_dir);
    let custom_dir_differs = effective_app_dir != exe_app_dir.as_slice();

    let cacheable = custom_env_path.is_none() && !custom_dir_differs;
    let env_path = custom_env_path.unwrap_or_else(|| process::get_env("PATH").map(|s| to_wide(&s)));
    let units = build_dll_search_path(
        effective_app_dir,
        legacy_dll_dir.as_deref(),
        safe_dll_mode,
        env_path.as_deref(),
    );
    let has_cwd = legacy_dll_dir.is_none();
    let key = cacheable.then_some(PathKey {
        exe_path,
        dll_dir: legacy_dll_dir,
        safe_dll_mode,
        env_gen,
    });
    issue_path(dll_cache(), units, key, has_cwd, release_cookie)
}

pub unsafe extern "win64" fn BaseGetProcessExePath(
    exe_name: LPCWSTR,
    release_cookie: *mut usize,
) -> LPWSTR {
    if release_cookie.is_null() || !guest::writable(release_cookie, size_of::<usize>()) {
        return null_mut();
    }

    let exe_name_units = if exe_name.is_null() {
        None
    } else {
        match guest::wide(exe_name, MAX_PATH_UNITS) {
            Ok(units) => Some(units),
            Err(_) => return null_mut(),
        }
    };

    let need_cwd = match exe_name_units.as_deref() {
        None => true,
        Some(units) => {
            units.contains(&BACKSLASH)
                || process::get_env("NoDefaultCurrentDirectoryInExePath").is_none()
        }
    };

    let exe_path = process_exe_path();
    let exe_app_dir = app_dir_from_exe(&exe_path);
    let env_gen = process::ENV_GEN.load(Ordering::Acquire);

    let env_path = process::get_env("PATH").map(|s| to_wide(&s));
    let units = build_exe_search_path(&exe_app_dir, need_cwd, env_path.as_deref());
    let key = PathKey {
        exe_path,
        dll_dir: None,
        safe_dll_mode: false,
        env_gen,
    };
    issue_path(exe_cache(), units, Some(key), need_cwd, release_cookie)
}

pub unsafe extern "win64" fn BaseReleaseProcessDllPath(
    path: LPWSTR,
    release_cookie: usize,
) -> NTSTATUS {
    release_path_in(dll_cache(), path, release_cookie)
}

pub unsafe extern "win64" fn BaseReleaseProcessExePath(
    path: LPWSTR,
    release_cookie: usize,
) -> NTSTATUS {
    release_path_in(exe_cache(), path, release_cookie)
}

pub unsafe extern "win64" fn BaseInvalidateDllSearchPathCache() -> NTSTATUS {
    invalidate_domain(dll_cache())
}

pub unsafe extern "win64" fn BaseInvalidateProcessSearchPathCache() -> NTSTATUS {
    invalidate_domain(exe_cache())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::module::{reset_dll_search_state, SetDllDirectoryW};
    use std::ptr::null;

    struct RestoreState {
        orig_path: Option<String>,
        orig_no_cwd: Option<String>,
    }

    impl RestoreState {
        fn capture() -> Self {
            Self {
                orig_path: process::get_env("PATH"),
                orig_no_cwd: process::get_env("NoDefaultCurrentDirectoryInExePath"),
            }
        }
    }

    impl Drop for RestoreState {
        fn drop(&mut self) {
            process::set_env("PATH", self.orig_path.as_deref());
            process::set_env(
                "NoDefaultCurrentDirectoryInExePath",
                self.orig_no_cwd.as_deref(),
            );
            reset_dll_search_state();
            unsafe {
                let _ = BaseInvalidateDllSearchPathCache();
                let _ = BaseInvalidateProcessSearchPathCache();
            }
        }
    }

    unsafe fn read_wide_string(ptr: LPCWSTR) -> String {
        let units = guest::wide(ptr, MAX_PATH_UNITS).expect("valid guest UTF-16 string");
        String::from_utf16_lossy(&units)
    }

    fn pack_odd_wide(s: &str) -> Vec<u8> {
        let units = to_wide_z(s);
        let mut raw = vec![0xA5u8; 1 + units.len() * 2 + 1];
        for (i, u) in units.iter().enumerate() {
            raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        raw
    }

    fn pack_odd_env_block(entries: &[&str]) -> Vec<u8> {
        let mut units = Vec::new();
        for entry in entries {
            units.extend(entry.encode_utf16());
            units.push(0);
        }
        units.push(0);
        let mut raw = vec![0x5Au8; 1 + units.len() * 2 + 1];
        for (i, u) in units.iter().enumerate() {
            raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        raw
    }

    #[test]
    fn dll_path_cache_custom_module_env_and_invalidation() {
        let _restore = RestoreState::capture();
        let _: unsafe extern "win64" fn(LPCWSTR, *const c_void, *mut usize) -> LPWSTR =
            BaseGetProcessDllPath;
        let _: unsafe extern "win64" fn(LPWSTR, usize) -> NTSTATUS = BaseReleaseProcessDllPath;
        let _: unsafe extern "win64" fn() -> NTSTATUS = BaseInvalidateDllSearchPathCache;

        unsafe {
            reset_dll_search_state();
            process::set_env("PATH", Some(r"C:\Tools;C:\Extra"));
            assert_eq!(BaseInvalidateDllSearchPathCache(), STATUS_SUCCESS);

            teb::set_last_error(0x1234);

            // Invalid / unwritable cookie, module, or environment pointers fail cleanly
            // without mutating LastError or *pCookie.
            assert!(BaseGetProcessDllPath(null(), null(), null_mut()).is_null());
            assert!(BaseGetProcessDllPath(null(), null(), 1usize as *mut usize).is_null());
            let mut sentinel_cookie = 0xDEAD_BEEFusize;
            assert!(
                BaseGetProcessDllPath(1usize as LPCWSTR, null(), &mut sentinel_cookie).is_null()
            );
            assert_eq!(sentinel_cookie, 0xDEAD_BEEFusize);
            assert!(
                BaseGetProcessDllPath(null(), 1usize as *const c_void, &mut sentinel_cookie)
                    .is_null()
            );
            assert_eq!(sentinel_cookie, 0xDEAD_BEEFusize);
            assert_eq!(teb::last_error(), 0x1234);

            // Unaligned cookie slot receives cached pointer + cache cookie.
            let mut raw_cookie = [0xCCu8; 10];
            let odd_cookie = raw_cookie.as_mut_ptr().add(1).cast::<usize>();
            let p1 = BaseGetProcessDllPath(null(), null(), odd_cookie);
            assert!(!p1.is_null());
            let c1 = odd_cookie.read_unaligned();
            assert_ne!(c1, 0);
            assert_ne!(c1, UNCACHED_COOKIE);
            assert_eq!((raw_cookie[0], raw_cookie[9]), (0xCC, 0xCC));
            let s1 = read_wide_string(p1);
            assert!(s1
                .contains(r"C:\Windows\system32;C:\Windows\system;C:\Windows;.;C:\Tools;C:\Extra"));

            // Second call with no state change hits the active cache entry.
            let mut c2 = 0usize;
            let p2 = BaseGetProcessDllPath(null(), null(), &mut c2);
            assert_eq!(p2, p1);
            assert_eq!(c2, c1);

            // Invalidation retires the entry without freeing while readers hold it;
            // next call builds a distinct cache entry with a new cookie.
            assert_eq!(BaseInvalidateDllSearchPathCache(), STATUS_SUCCESS);
            assert_eq!(read_wide_string(p1), s1);

            let mut c3 = 0usize;
            let p3 = BaseGetProcessDllPath(null(), null(), &mut c3);
            assert!(!p3.is_null());
            assert_ne!(p3, p1);
            assert_ne!(c3, c1);
            assert_eq!(read_wide_string(p3), s1);

            // Release both readers on retired entry + active entry; double-release fails cleanly.
            assert_eq!(BaseReleaseProcessDllPath(p1, c1), STATUS_SUCCESS);
            assert_eq!(read_wide_string(p2), s1);
            assert_eq!(BaseReleaseProcessDllPath(p2, c2), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessDllPath(p2, c2), STATUS_INVALID_PARAMETER);
            assert_eq!(BaseReleaseProcessDllPath(p3, c3), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessDllPath(null_mut(), 0), STATUS_SUCCESS);

            // SetDllDirectoryW replaces '.' before System32; empty "" removes '.' altogether.
            let custom_dir = to_wide_z(r"C:\MyDlls");
            assert_ne!(SetDllDirectoryW(custom_dir.as_ptr()), 0);
            teb::set_last_error(0x1234);
            let mut c_dir = 0usize;
            let p_dir = BaseGetProcessDllPath(null(), null(), &mut c_dir);
            assert!(!p_dir.is_null());
            let s_dir = read_wide_string(p_dir);
            assert!(s_dir.contains(
                r"C:\MyDlls;C:\Windows\system32;C:\Windows\system;C:\Windows;C:\Tools;C:\Extra"
            ));
            assert!(!s_dir.contains(";.;"));
            assert_eq!(BaseReleaseProcessDllPath(p_dir, c_dir), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1234);

            let empty_dir = [0u16];
            assert_ne!(SetDllDirectoryW(empty_dir.as_ptr()), 0);
            teb::set_last_error(0x1234);
            let mut c_empty = 0usize;
            let p_empty = BaseGetProcessDllPath(null(), null(), &mut c_empty);
            assert!(!p_empty.is_null());
            let s_empty = read_wide_string(p_empty);
            assert!(s_empty
                .contains(r"C:\Windows\system32;C:\Windows\system;C:\Windows;C:\Tools;C:\Extra"));
            assert!(!s_empty.contains(";.;"));
            assert_eq!(BaseReleaseProcessDllPath(p_empty, c_empty), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1234);

            assert_ne!(SetDllDirectoryW(null()), 0);
            teb::set_last_error(0x1234);

            // Custom module path (unaligned): nested dir strips trailing '\'; root keeps '\'.
            let mod_nested = pack_odd_wide(r"C:\Plugins\Sub\widget.dll");
            let mut c_mod = 0usize;
            let p_mod =
                BaseGetProcessDllPath(mod_nested.as_ptr().add(1).cast(), null(), &mut c_mod);
            assert!(!p_mod.is_null());
            assert_eq!(c_mod, UNCACHED_COOKIE);
            let s_mod = read_wide_string(p_mod);
            assert!(s_mod.starts_with(r"C:\Plugins\Sub;C:\Windows\system32;"));
            assert_eq!(BaseReleaseProcessDllPath(p_mod, c_mod), STATUS_SUCCESS);
            assert_eq!(
                BaseReleaseProcessDllPath(p_mod, c_mod),
                STATUS_INVALID_PARAMETER
            );

            let mod_root = pack_odd_wide(r"D:\single.dll");
            let mut c_root = 0usize;
            let p_root =
                BaseGetProcessDllPath(mod_root.as_ptr().add(1).cast(), null(), &mut c_root);
            assert!(!p_root.is_null());
            assert_eq!(c_root, UNCACHED_COOKIE);
            assert!(read_wide_string(p_root).starts_with(r"D:\;C:\Windows\system32;"));
            assert_eq!(BaseReleaseProcessDllPath(p_root, c_root), STATUS_SUCCESS);

            // Custom unaligned environment block overrides PATH and returns uncached cookie.
            let custom_env = pack_odd_env_block(&["FOO=bar", "pAtH=E:\\CustomBin"]);
            let mut c_env = 0usize;
            let p_env =
                BaseGetProcessDllPath(null(), custom_env.as_ptr().add(1).cast(), &mut c_env);
            assert!(!p_env.is_null());
            assert_eq!(c_env, UNCACHED_COOKIE);
            let s_env = read_wide_string(p_env);
            assert!(s_env.ends_with(r";.;E:\CustomBin"));
            assert_eq!(BaseReleaseProcessDllPath(p_env, c_env), STATUS_SUCCESS);

            // Custom environment without PATH omits trailing semicolon.
            let no_path_env = pack_odd_env_block(&["ONLY=1"]);
            let mut c_nopath = 0usize;
            let p_nopath =
                BaseGetProcessDllPath(null(), no_path_env.as_ptr().add(1).cast(), &mut c_nopath);
            assert!(!p_nopath.is_null());
            assert_eq!(c_nopath, UNCACHED_COOKIE);
            let s_nopath = read_wide_string(p_nopath);
            assert!(s_nopath.ends_with(";."));
            assert!(!s_nopath.ends_with(';'));
            assert_eq!(
                BaseReleaseProcessDllPath(p_nopath, c_nopath),
                STATUS_SUCCESS
            );

            assert_eq!(teb::last_error(), 0x1234);
        }
    }

    #[test]
    fn exe_path_cwd_policy_cross_domain_and_readonly_rejection() {
        let _restore = RestoreState::capture();
        let _: unsafe extern "win64" fn(LPCWSTR, *mut usize) -> LPWSTR = BaseGetProcessExePath;
        let _: unsafe extern "win64" fn(LPWSTR, usize) -> NTSTATUS = BaseReleaseProcessExePath;
        let _: unsafe extern "win64" fn() -> NTSTATUS = BaseInvalidateProcessSearchPathCache;

        unsafe {
            process::set_env("PATH", Some(r"C:\Bin"));
            process::set_env("NoDefaultCurrentDirectoryInExePath", None);
            assert_eq!(BaseInvalidateProcessSearchPathCache(), STATUS_SUCCESS);
            assert_eq!(BaseInvalidateDllSearchPathCache(), STATUS_SUCCESS);

            // Read-only and straddling cookie pages must be rejected cleanly.
            let pages = VirtualAlloc(null_mut(), 32_768, 0x3000, 0x04).cast::<u8>();
            assert!(!pages.is_null());
            let ro = pages.add(16_384);
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(ro.cast(), 16_384, 0x02, &mut old_prot), 0);

            teb::set_last_error(0x5678);
            assert!(BaseGetProcessExePath(null(), ro.cast()).is_null());
            assert!(BaseGetProcessExePath(null(), ro.sub(4).cast()).is_null());
            assert!(BaseGetProcessDllPath(null(), null(), ro.cast()).is_null());
            assert!(BaseGetProcessDllPath(null(), null(), ro.sub(4).cast()).is_null());
            assert!(BaseGetProcessExePath(1usize as LPCWSTR, null_mut()).is_null());
            assert_eq!(teb::last_error(), 0x5678);

            assert_ne!(VirtualFree(pages.cast(), 0, 0x8000), 0);
            teb::set_last_error(0x5678);

            // Default ExePath includes '.' before System32.
            let mut c_exe = 0usize;
            let p_exe = BaseGetProcessExePath(to_wide_z("cmd.exe").as_ptr(), &mut c_exe);
            assert!(!p_exe.is_null());
            assert_ne!(c_exe, 0);
            assert_ne!(c_exe, UNCACHED_COOKIE);
            let s_exe = read_wide_string(p_exe);
            assert!(s_exe.contains(r".;C:\Windows\system32;C:\Windows\system;C:\Windows;C:\Bin"));

            // Cross-domain release must fail with STATUS_INVALID_PARAMETER.
            assert_eq!(
                BaseReleaseProcessDllPath(p_exe, c_exe),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(BaseReleaseProcessExePath(p_exe, c_exe), STATUS_SUCCESS);

            // With NoDefaultCurrentDirectoryInExePath set:
            // - Bare name omits '.' (and installs cached no-cwd entry).
            // - Name containing '\' still includes '.' (standalone uncached entry).
            process::set_env("NoDefaultCurrentDirectoryInExePath", Some("1"));
            let bare = pack_odd_wide("tool.exe");
            let mut c_bare = 0usize;
            let p_bare = BaseGetProcessExePath(bare.as_ptr().add(1).cast(), &mut c_bare);
            assert!(!p_bare.is_null());
            assert_ne!(c_bare, UNCACHED_COOKIE);
            let s_bare = read_wide_string(p_bare);
            assert!(!s_bare.contains(".;"));
            assert!(s_bare.contains(r"C:\Windows\system32;C:\Windows\system;C:\Windows;C:\Bin"));

            let qualified = pack_odd_wide(r"sub\tool.exe");
            let mut c_qual = 0usize;
            let p_qual = BaseGetProcessExePath(qualified.as_ptr().add(1).cast(), &mut c_qual);
            assert!(!p_qual.is_null());
            assert_eq!(c_qual, UNCACHED_COOKIE);
            let s_qual = read_wide_string(p_qual);
            assert!(s_qual.contains(r".;C:\Windows\system32;C:\Windows\system;C:\Windows;C:\Bin"));

            // BaseInvalidateProcessSearchPathCache retires active Exe cache without touching Dll cache.
            let mut c_dll = 0usize;
            let p_dll = BaseGetProcessDllPath(null(), null(), &mut c_dll);
            assert!(!p_dll.is_null());
            assert_eq!(BaseInvalidateProcessSearchPathCache(), STATUS_SUCCESS);

            let mut c_dll2 = 0usize;
            let p_dll2 = BaseGetProcessDllPath(null(), null(), &mut c_dll2);
            assert_eq!(p_dll2, p_dll);
            assert_eq!(c_dll2, c_dll);

            let mut c_bare2 = 0usize;
            let p_bare2 = BaseGetProcessExePath(bare.as_ptr().add(1).cast(), &mut c_bare2);
            assert!(!p_bare2.is_null());
            assert_ne!(p_bare2, p_bare);
            assert_ne!(c_bare2, c_bare);

            assert_eq!(BaseReleaseProcessExePath(p_bare, c_bare), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessExePath(p_qual, c_qual), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessExePath(p_bare2, c_bare2), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessDllPath(p_dll, c_dll), STATUS_SUCCESS);
            assert_eq!(BaseReleaseProcessDllPath(p_dll2, c_dll2), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x5678);
        }
    }
}
