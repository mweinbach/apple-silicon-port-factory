//! Verified `mscoree.dll` guest managed startup, path, policy-shim, and
//! read-only vtable-target exports.
//!
//! Corroborated against Windows SDK `mscoree.h` / SSCLI / CoreCLR contracts
//! and static Win64 ABI verification of the Microsoft `mscoree.dll` shim:
//! - `GetCORRootDirectory(LPWSTR, DWORD, DWORD*) -> HRESULT`
//! - `GetStartupFlags() -> DWORD`
//! - `GetHostConfigurationFile(LPWSTR, SIZE_T*) -> HRESULT`
//! - `CorBindToRuntimeByPath(LPCWSTR, BOOL*) -> HRESULT`
//! - `CorBindToRuntimeByPathEx(LPCWSTR, BOOL*, DWORD) -> HRESULT`
//! - `CorDllMainWorker(HINSTANCE, DWORD, LPVOID) -> BOOL`
//! - `LoadLibraryWithPolicyShim(LPCWSTR, LPCWSTR, BOOL, HMODULE*) -> HRESULT`
//! - `GetTargetForVTableEntry(HINSTANCE, LPVOID*) -> LPVOID`
//! - `SetTargetForVTableEntry(HINSTANCE, LPVOID*, LPVOID)` for writable guest data

use super::runtime::{file_error, load_framework_library, parse_version};
use crate::kernel32::{
    memory::{inaccessible, read_terminated_text},
    sysinfo::GetWindowsDirectoryW,
};
use crate::misc::clr;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HOST_E_INVALIDOPERATION: HRESULT = 0x8013_1022u32 as i32;
const CLR_E_SHIM_RUNTIME: HRESULT = 0x8013_1700u32 as i32;

const STARTUP_CONCURRENT_GC: u32 = 0x1;
const STARTUP_LOADER_OPTIMIZATION_MULTI_DOMAIN_HOST: u32 = 0x6;

const DLL_PROCESS_DETACH: u32 = 0;
const DLL_THREAD_DETACH: u32 = 3;

const MAX_RUNTIME_PATH_CHARS: usize = 260;

static RUNTIME_BOUND_BY_PATH: AtomicBool = AtomicBool::new(false);

fn regions_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    let Some(a_end) = a.0.checked_add(a.1) else {
        return true;
    };
    let Some(b_end) = b.0.checked_add(b.1) else {
        return true;
    };
    a.0 < b_end && b.0 < a_end
}

fn validate_runtime_path(path: &str) -> Result<(), HRESULT> {
    if path.is_empty()
        || path.encode_utf16().count() >= MAX_RUNTIME_PATH_CHARS
        || path.chars().any(char::is_control)
        || path.contains(['*', '?', '"', '<', '>', '|'])
    {
        return Err(E_INVALIDARG);
    }
    let Some((dir_part, file_name)) = path.rsplit_once(['\\', '/']) else {
        return Err(E_INVALIDARG);
    };
    if file_name.is_empty() || dir_part.is_empty() {
        return Err(E_INVALIDARG);
    }
    let parent = dir_part
        .trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    if parent.len() >= 4
        && (parent[..4].eq_ignore_ascii_case("v1.0") || parent[..4].eq_ignore_ascii_case("v1.1"))
    {
        return Err(HOST_E_INVALIDOPERATION);
    }
    let (_, installed_ver) = clr::embedded_runtime_dir_and_version();
    let installed = parse_version(&installed_ver).ok_or(CLR_E_SHIM_RUNTIME)?;
    let requested = parse_version(parent).ok_or(CLR_E_SHIM_RUNTIME)?;
    if requested != installed {
        return Err(CLR_E_SHIM_RUNTIME);
    }
    let known_engine = file_name.eq_ignore_ascii_case("clr.dll")
        || file_name.eq_ignore_ascii_case("mscorwks.dll")
        || file_name.eq_ignore_ascii_case("mscorsvr.dll")
        || file_name.eq_ignore_ascii_case("coreclr.dll");
    if !known_engine && !crate::path::to_host(path).is_some_and(|p| p.is_file()) {
        return Err(CLR_E_SHIM_RUNTIME);
    }
    Ok(())
}

unsafe fn bind_by_path_impl(
    swz_full_path: LPCWSTR,
    p_bind_success: *mut BOOL,
    effective_flags: u32,
    bound_state: &AtomicBool,
    already_started: bool,
) -> HRESULT {
    if !p_bind_success.is_null() {
        if inaccessible(p_bind_success as usize, size_of::<BOOL>(), true).is_some() {
            return E_POINTER;
        }
        p_bind_success.write_unaligned(FALSE);
    }
    if already_started || bound_state.load(Ordering::Acquire) {
        return S_OK;
    }
    if !swz_full_path.is_null() {
        let Ok(path) = read_terminated_text(swz_full_path as usize, true, 32768) else {
            return E_POINTER;
        };
        if let Err(hr) = validate_runtime_path(&path) {
            return hr;
        }
    }
    if let Err(hr) = super::legacy::bind() {
        return hr;
    }
    super::DEFAULT_STARTUP_FLAGS.store(effective_flags, Ordering::Release);
    bound_state.store(true, Ordering::Release);
    if !p_bind_success.is_null() {
        p_bind_success.write_unaligned(TRUE);
    }
    S_OK
}

unsafe fn dll_main_worker_impl(
    hinst: usize,
    reason: u32,
    reserved: *mut c_void,
    runtime_loaded: bool,
) -> BOOL {
    if reason > DLL_THREAD_DETACH {
        return FALSE;
    }
    if reason == DLL_PROCESS_DETACH && !runtime_loaded {
        return FALSE;
    }
    super::_CorDllMain(hinst, reason, reserved)
}

fn resolve_policy_version(requested: Option<&str>, safe_mode: bool) -> Result<Option<String>, ()> {
    let Some(ver) = requested else {
        return Ok(None);
    };
    let req_parsed = parse_version(ver).ok_or(())?;
    let (_, installed_str) = clr::embedded_runtime_dir_and_version();
    let inst_parsed = parse_version(&installed_str).ok_or(())?;
    if !safe_mode && req_parsed <= inst_parsed {
        Ok(Some(installed_str))
    } else {
        Ok(Some(ver.to_string()))
    }
}

/// `HRESULT STDAPICALLTYPE GetCORRootDirectory(LPWSTR pbuffer, DWORD cchBuffer, DWORD *dwLength)`
pub unsafe extern "win64" fn GetCORRootDirectory(
    pbuffer: LPWSTR,
    cch_buffer: u32,
    dw_length: *mut u32,
) -> HRESULT {
    if dw_length.is_null() || inaccessible(dw_length as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let mut win_buf = [0u16; MAX_RUNTIME_PATH_CHARS];
    let n = GetWindowsDirectoryW(win_buf.as_mut_ptr(), win_buf.len() as u32) as usize;
    if n == 0 || n >= win_buf.len() {
        return file_error(crate::teb::last_error());
    }
    let win_dir = String::from_utf16_lossy(&win_buf[..n]);
    let trimmed = win_dir.trim_end_matches('\\');
    let root = format!(r"{trimmed}\Microsoft.NET");
    let wide = to_wide_z(&root);
    let need = wide.len();
    let bytes = need * 2;
    if !pbuffer.is_null()
        && (cch_buffer as usize) >= need
        && regions_overlap(
            (pbuffer as usize, bytes),
            (dw_length as usize, size_of::<u32>()),
        )
    {
        return E_INVALIDARG;
    }
    dw_length.write_unaligned(need as u32);
    if pbuffer.is_null() || (cch_buffer as usize) < need {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    if inaccessible(pbuffer as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), pbuffer.cast::<u8>(), bytes);
    S_OK
}

/// `DWORD STDAPICALLTYPE GetStartupFlags(void)`
pub unsafe extern "win64" fn GetStartupFlags() -> u32 {
    super::DEFAULT_STARTUP_FLAGS.load(Ordering::Acquire)
}

/// `HRESULT STDAPICALLTYPE GetHostConfigurationFile(LPWSTR wzConfigFile, SIZE_T *pdwLength)`
pub unsafe extern "win64" fn GetHostConfigurationFile(
    wz_config_file: LPWSTR,
    pdw_length: *mut usize,
) -> HRESULT {
    if pdw_length.is_null() || inaccessible(pdw_length as usize, size_of::<usize>(), true).is_some()
    {
        return E_POINTER;
    }
    let cfg = super::default_startup_config()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if cfg.is_empty() {
        return S_OK;
    }
    let wide = to_wide_z(&cfg);
    let need = wide.len();
    let bytes = need * 2;
    let cap = pdw_length.read_unaligned();
    if cap < need {
        pdw_length.write_unaligned(need);
        return E_NOT_SUFFICIENT_BUFFER;
    }
    if wz_config_file.is_null() {
        return E_POINTER;
    }
    if regions_overlap(
        (wz_config_file as usize, bytes),
        (pdw_length as usize, size_of::<usize>()),
    ) {
        return E_INVALIDARG;
    }
    if inaccessible(wz_config_file as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), wz_config_file.cast::<u8>(), bytes);
    pdw_length.write_unaligned(need);
    S_OK
}

/// `HRESULT STDAPICALLTYPE CorBindToRuntimeByPath(LPCWSTR swzFullPath, BOOL *pBindSuccess)`
pub unsafe extern "win64" fn CorBindToRuntimeByPath(
    swz_full_path: LPCWSTR,
    p_bind_success: *mut BOOL,
) -> HRESULT {
    bind_by_path_impl(
        swz_full_path,
        p_bind_success,
        STARTUP_LOADER_OPTIMIZATION_MULTI_DOMAIN_HOST,
        &RUNTIME_BOUND_BY_PATH,
        super::runtime_started(),
    )
}

/// `HRESULT STDAPICALLTYPE CorBindToRuntimeByPathEx(LPCWSTR swzFullPath, BOOL *pBindSuccess, DWORD dwFlags)`
pub unsafe extern "win64" fn CorBindToRuntimeByPathEx(
    swz_full_path: LPCWSTR,
    p_bind_success: *mut BOOL,
    dw_flags: u32,
) -> HRESULT {
    let flags = if dw_flags == 0 {
        STARTUP_CONCURRENT_GC
    } else {
        dw_flags
    };
    bind_by_path_impl(
        swz_full_path,
        p_bind_success,
        flags,
        &RUNTIME_BOUND_BY_PATH,
        super::runtime_started(),
    )
}

/// `BOOL WINAPI CorDllMainWorker(HINSTANCE hInst, DWORD dwReason, LPVOID lpReserved)`
pub unsafe extern "win64" fn CorDllMainWorker(
    hinst: usize,
    reason: u32,
    reserved: *mut c_void,
) -> BOOL {
    let loaded = super::runtime_started() || RUNTIME_BOUND_BY_PATH.load(Ordering::Acquire);
    dll_main_worker_impl(hinst, reason, reserved, loaded)
}

/// `HRESULT STDAPICALLTYPE LoadLibraryWithPolicyShim(LPCWSTR szDllName, LPCWSTR szVersion, BOOL bSafeMode, HMODULE *phModDll)`
pub unsafe extern "win64" fn LoadLibraryWithPolicyShim(
    sz_dll_name: LPCWSTR,
    sz_version: LPCWSTR,
    b_safe_mode: BOOL,
    ph_mod_dll: *mut HMODULE,
) -> HRESULT {
    if ph_mod_dll.is_null()
        || inaccessible(ph_mod_dll as usize, size_of::<HMODULE>(), true).is_some()
    {
        return E_POINTER;
    }
    if sz_dll_name.is_null() {
        return E_POINTER;
    }
    let Ok(name) = read_terminated_text(sz_dll_name as usize, true, 32768) else {
        return E_POINTER;
    };
    let requested = if sz_version.is_null() {
        None
    } else {
        let Ok(ver) = read_terminated_text(sz_version as usize, true, 32768) else {
            return E_POINTER;
        };
        Some(ver)
    };
    let effective_version = match resolve_policy_version(requested.as_deref(), b_safe_mode != FALSE)
    {
        Ok(ver) => ver,
        Err(()) => {
            ph_mod_dll.write_unaligned(null_mut());
            crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
            return E_HANDLE;
        }
    };
    match load_framework_library(&name, effective_version.as_deref()) {
        Ok(module) => {
            ph_mod_dll.write_unaligned(module as HMODULE);
            S_OK
        }
        Err(error) => {
            ph_mod_dll.write_unaligned(null_mut());
            crate::teb::set_last_error(error);
            E_HANDLE
        }
    }
}

/// `LPVOID WINAPI GetTargetForVTableEntry(HINSTANCE hInst, LPVOID *pEntry)` (read-only)
pub unsafe extern "win64" fn GetTargetForVTableEntry(
    _hinst: usize,
    entry: *const *const c_void,
) -> *mut c_void {
    use crate::kernel32::memory;
    let mut bytes = [0; size_of::<usize>()];
    if !memory::guest_io_accessible(entry as usize, bytes.len(), false)
        || memory::read_guest_io_bytes(entry.cast(), &mut bytes).is_err()
    {
        return null_mut();
    }
    usize::from_ne_bytes(bytes) as *mut c_void
}

/// `mscoreei` x64 RVA 0x39940 writes R8 to the slot in RDX. The caller
/// type in mscorwks.pdb is `void(HINSTANCE, BYTE **, BYTE *)`. Only accept
/// slots already writable in one guest data region. Never make code writable.
pub unsafe extern "win64" fn SetTargetForVTableEntry(
    _hinst: usize,
    entry: *mut *mut c_void,
    target: *mut c_void,
) {
    use crate::kernel32::memory;
    // Pin the private mapping through the store so VirtualFree or a
    // protection change cannot replace the validated slot under us.
    let _ = memory::with_private_rw_ranges(&[(entry as usize, size_of::<usize>())], || {
        entry.write_unaligned(target);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;
    use std::ptr::null;

    #[test]
    fn vtable_fixup_updates_only_writable_guest_slots() {
        use crate::kernel32::memory::*;
        unsafe {
            let mem = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!mem.is_null());
            let slot = mem.cast::<u8>().add(1).cast();
            SetTargetForVTableEntry(0, slot, mem);
            assert_eq!(GetTargetForVTableEntry(0, slot.cast()), mem);
            let mut old = 0;
            assert_eq!(VirtualProtect(mem, 0x4000, PAGE_READONLY, &mut old), TRUE);
            SetTargetForVTableEntry(0, slot, null_mut());
            assert_eq!(GetTargetForVTableEntry(0, slot.cast()), mem);
            assert_eq!(query(mem as usize).unwrap().protect, PAGE_READONLY);
            assert_eq!(VirtualFree(mem, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn get_cor_root_directory_sizing_unaligned_and_errors() {
        unsafe {
            assert_eq!(GetCORRootDirectory(null_mut(), 0, null_mut()), E_POINTER);

            let mut raw = [0xa5u8; 80];
            let len_ptr = raw.as_mut_ptr().add(1).cast::<u32>();
            let buf_ptr = raw.as_mut_ptr().add(7).cast::<u16>();

            assert_eq!(
                GetCORRootDirectory(null_mut(), 0, len_ptr),
                E_NOT_SUFFICIENT_BUFFER
            );
            let need = len_ptr.read_unaligned();
            assert_eq!(need, 25); // "C:\\Windows\\Microsoft.NET" + NUL
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));

            assert_eq!(
                GetCORRootDirectory(buf_ptr, need - 1, len_ptr),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(len_ptr.read_unaligned(), need);
            assert_eq!(buf_ptr.read_unaligned(), 0xa5a5);

            // Overlapping output buffer and length pointer rejected cleanly.
            assert_eq!(
                GetCORRootDirectory(raw.as_mut_ptr().add(1).cast::<u16>(), need, len_ptr),
                E_INVALIDARG
            );

            assert_eq!(GetCORRootDirectory(buf_ptr, need, len_ptr), S_OK);
            assert_eq!(len_ptr.read_unaligned(), need);
            assert_eq!(from_wide(buf_ptr), r"C:\Windows\Microsoft.NET");
            assert_eq!((raw[0], raw[5], raw[6], raw[7 + (need as usize) * 2]), (0xa5, 0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn startup_flags_and_host_config_file_roundtrip() {
        let saved_flags = super::super::DEFAULT_STARTUP_FLAGS.load(Ordering::Acquire);
        let saved_cfg = super::super::default_startup_config()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        unsafe {
            assert_eq!(GetHostConfigurationFile(null_mut(), null_mut()), E_POINTER);

            // Unset host config returns S_OK without modifying caller length.
            super::super::default_startup_config()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            let mut raw = [0x5au8; 96];
            let len_ptr = raw.as_mut_ptr().add(1).cast::<usize>();
            len_ptr.write_unaligned(77);
            assert_eq!(GetHostConfigurationFile(null_mut(), len_ptr), S_OK);
            assert_eq!(len_ptr.read_unaligned(), 77);
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));

            // Configure flags + host config path and verify 64-bit SIZE_T sizing & copy.
            super::super::DEFAULT_STARTUP_FLAGS.store(0x0000_0015, Ordering::Release);
            assert_eq!(GetStartupFlags(), 0x0000_0015);

            let cfg_text = r"C:\Apps\Demo\app.exe.config";
            *super::super::default_startup_config()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = cfg_text.to_string();
            let need = cfg_text.encode_utf16().count() + 1;

            len_ptr.write_unaligned(0);
            assert_eq!(
                GetHostConfigurationFile(null_mut(), len_ptr),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(len_ptr.read_unaligned(), need);

            // Sufficient capacity with NULL destination buffer fails with E_POINTER.
            assert_eq!(GetHostConfigurationFile(null_mut(), len_ptr), E_POINTER);

            // Overlapping buffer and length fails with E_INVALIDARG.
            let overlap_buf = raw.as_mut_ptr().add(1).cast::<u16>();
            len_ptr.write_unaligned(need);
            assert_eq!(GetHostConfigurationFile(overlap_buf, len_ptr), E_INVALIDARG);

            // Unaligned destination buffer and unaligned SIZE_T length succeed.
            let buf_ptr = raw.as_mut_ptr().add(11).cast::<u16>();
            len_ptr.write_unaligned(need + 4);
            assert_eq!(GetHostConfigurationFile(buf_ptr, len_ptr), S_OK);
            assert_eq!(len_ptr.read_unaligned(), need);
            assert_eq!(from_wide(buf_ptr), cfg_text);
            assert_eq!(
                (raw[0], raw[9], raw[10], raw[11 + need * 2]),
                (0x5a, 0x5a, 0x5a, 0x5a)
            );
        }

        super::super::DEFAULT_STARTUP_FLAGS.store(saved_flags, Ordering::Release);
        *super::super::default_startup_config()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = saved_cfg;
    }

    #[test]
    fn bind_by_path_validation_flags_and_idempotency() {
        let saved_flags = super::super::DEFAULT_STARTUP_FLAGS.load(Ordering::Acquire);
        let saved_bound = RUNTIME_BOUND_BY_PATH.load(Ordering::Acquire);

        assert_eq!(validate_runtime_path(""), Err(E_INVALIDARG));
        assert_eq!(validate_runtime_path("clr.dll"), Err(E_INVALIDARG));
        assert_eq!(
            validate_runtime_path(&format!(r"C:\{}\clr.dll", "a".repeat(260))),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            validate_runtime_path(r"C:\Windows\Microsoft.NET\Framework64\v1.1.4322\mscorwks.dll"),
            Err(HOST_E_INVALIDOPERATION)
        );
        assert_eq!(
            validate_runtime_path(r"C:\Windows\Microsoft.NET\Framework64\v2.0.50727\mscorwks.dll"),
            Err(CLR_E_SHIM_RUNTIME)
        );
        assert_eq!(
            validate_runtime_path(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\unknown.bin"),
            Err(CLR_E_SHIM_RUNTIME)
        );
        assert_eq!(
            validate_runtime_path(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\clr.dll"),
            Ok(())
        );
        assert_eq!(
            validate_runtime_path(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\mscorwks.dll"),
            Ok(())
        );

        unsafe {
            let local_bound = AtomicBool::new(false);
            let mut raw = [0x33u8; 8];
            let ok_ptr = raw.as_mut_ptr().add(1).cast::<BOOL>();
            ok_ptr.write_unaligned(TRUE);

            let bad_path = to_wide_z(r"C:\Windows\Microsoft.NET\Framework64\v2.0.50727\mscorwks.dll");
            assert_eq!(
                bind_by_path_impl(bad_path.as_ptr(), ok_ptr, 0x10, &local_bound, false),
                CLR_E_SHIM_RUNTIME
            );
            assert_eq!(ok_ptr.read_unaligned(), FALSE);
            assert!(!local_bound.load(Ordering::Acquire));

            let good_path = to_wide_z(r"C:\Windows\Microsoft.NET\Framework64\v4.0.30319\clr.dll");
            assert_eq!(
                bind_by_path_impl(good_path.as_ptr(), ok_ptr, 0x0000_0007, &local_bound, false),
                S_OK
            );
            assert_eq!(ok_ptr.read_unaligned(), TRUE);
            assert_eq!((raw[0], raw[5]), (0x33, 0x33));
            assert_eq!(GetStartupFlags(), 0x0000_0007);

            // Second bind is idempotent: returns S_OK, *pBindSuccess = FALSE, flags unchanged.
            assert_eq!(
                bind_by_path_impl(good_path.as_ptr(), ok_ptr, 0x0000_0010, &local_bound, false),
                S_OK
            );
            assert_eq!(ok_ptr.read_unaligned(), FALSE);
            assert_eq!(GetStartupFlags(), 0x0000_0007);

            // Default flag mapping for CorBindToRuntimeByPathEx(dwFlags=0) -> STARTUP_CONCURRENT_GC.
            let local_bound2 = AtomicBool::new(false);
            assert_eq!(
                bind_by_path_impl(null(), null_mut(), STARTUP_CONCURRENT_GC, &local_bound2, false),
                S_OK
            );
            assert_eq!(GetStartupFlags(), STARTUP_CONCURRENT_GC);

            // Direct exported entry points also succeed on valid/already-bound state.
            let mut bound_out = TRUE;
            assert_eq!(CorBindToRuntimeByPath(good_path.as_ptr(), &raw mut bound_out), S_OK);
            assert_eq!(
                CorBindToRuntimeByPathEx(good_path.as_ptr(), &raw mut bound_out, 0),
                S_OK
            );
            assert_eq!(bound_out, FALSE);
        }

        super::super::DEFAULT_STARTUP_FLAGS.store(saved_flags, Ordering::Release);
        RUNTIME_BOUND_BY_PATH.store(saved_bound, Ordering::Release);
    }

    #[test]
    fn cor_dll_main_worker_and_vtable_target_query() {
        unsafe {
            assert_eq!(dll_main_worker_impl(0, 4, null_mut(), true), FALSE);
            assert_eq!(dll_main_worker_impl(0, DLL_PROCESS_DETACH, null_mut(), false), FALSE);
            assert_eq!(dll_main_worker_impl(0, 1, null_mut(), false), TRUE);
            assert_eq!(dll_main_worker_impl(0, 2, null_mut(), true), TRUE);
            assert_eq!(dll_main_worker_impl(0, DLL_THREAD_DETACH, null_mut(), true), TRUE);
            assert_eq!(dll_main_worker_impl(0, DLL_PROCESS_DETACH, null_mut(), true), TRUE);
            assert_eq!(CorDllMainWorker(0, 2, null_mut()), TRUE);

            assert!(GetTargetForVTableEntry(0, null()).is_null());
            let mut slot_bytes = [0x99u8; 12];
            let unaligned_slot = slot_bytes.as_mut_ptr().add(3).cast::<*const c_void>();
            let sentinel = 0x0000_1234_5678_9ABCu64 as usize as *const c_void;
            unaligned_slot.write_unaligned(sentinel);
            assert_eq!(
                GetTargetForVTableEntry(0x1000_0000, unaligned_slot),
                sentinel as *mut c_void
            );
            assert_eq!(slot_bytes[0], 0x99);
            assert_eq!(slot_bytes[2], 0x99);
            assert_eq!(slot_bytes[11], 0x99);
        }
    }

    #[test]
    fn load_library_with_policy_shim_validation_and_policy_resolution() {
        assert_eq!(resolve_policy_version(None, false), Ok(None));
        assert_eq!(resolve_policy_version(None, true), Ok(None));
        assert_eq!(
            resolve_policy_version(Some("v2.0.50727"), false),
            Ok(Some("v4.0.30319".to_string()))
        );
        assert_eq!(
            resolve_policy_version(Some("v2.0.50727"), true),
            Ok(Some("v2.0.50727".to_string()))
        );
        assert_eq!(
            resolve_policy_version(Some("v5.0.0"), false),
            Ok(Some("v5.0.0".to_string()))
        );
        assert!(resolve_policy_version(Some(r"..\v4.0.30319"), false).is_err());

        unsafe {
            let mut raw = [0xc3u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<HMODULE>();
            let name = to_wide_z("clr54_missing_framework_lib.dll");

            assert_eq!(LoadLibraryWithPolicyShim(null(), null(), FALSE, out), E_POINTER);
            assert_eq!(raw, [0xc3; 10]);
            assert_eq!(
                LoadLibraryWithPolicyShim(name.as_ptr(), null(), FALSE, null_mut()),
                E_POINTER
            );

            for (ver, safe) in [
                ("v4.0.30319", FALSE),
                ("v2.0.50727", TRUE),
                (r"..\v4.0.30319", FALSE),
            ] {
                let ver_w = to_wide_z(ver);
                out.write_unaligned(1usize as HMODULE);
                assert_eq!(
                    LoadLibraryWithPolicyShim(name.as_ptr(), ver_w.as_ptr(), safe, out),
                    E_HANDLE
                );
                assert!(out.read_unaligned().is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            }
            assert_eq!((raw[0], raw[9]), (0xc3, 0xc3));
        }
    }
}
