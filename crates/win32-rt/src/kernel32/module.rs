//! Modules: LoadLibrary / GetModuleHandle / GetProcAddress / resources.

use crate::strings::*;
use crate::types::*;
use crate::ProcName;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::RwLock;

mod activation;
// @exports FindActCtxSectionGuid FindActCtxSectionStringW QueryActCtxW QueryActCtxSettingsW
// @exports ZombifyActCtx FindActCtxSectionStringA
pub use activation::{
    FindActCtxSectionGuid, FindActCtxSectionStringW, QueryActCtxW, QueryActCtxSettingsW,
    ZombifyActCtx, FindActCtxSectionStringA,
};

mod buffers;

// ---------------------------------------------------------------------------
// LoadLibraryEx / DLL search path flags & process-wide search state
// ---------------------------------------------------------------------------

pub const DONT_RESOLVE_DLL_REFERENCES: u32 = 0x0000_0001;
pub const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x0000_0002;
pub const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
pub const LOAD_IGNORE_CODE_AUTHZ_LEVEL: u32 = 0x0000_0010;
pub const LOAD_LIBRARY_AS_IMAGE_RESOURCE: u32 = 0x0000_0020;
pub const LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE: u32 = 0x0000_0040;
pub const LOAD_LIBRARY_REQUIRE_SIGNED_TARGET: u32 = 0x0000_0080;
pub const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
pub const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x0000_0200;
pub const LOAD_LIBRARY_SEARCH_USER_DIRS: u32 = 0x0000_0400;
pub const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
pub const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
pub const LOAD_LIBRARY_SAFE_CURRENT_DIRS: u32 = 0x0000_2000;

/// Valid flags accepted by `SetDefaultDllDirectories`.
pub const VALID_DEFAULT_DLL_DIRECTORIES_MASK: u32 = LOAD_LIBRARY_SEARCH_APPLICATION_DIR
    | LOAD_LIBRARY_SEARCH_USER_DIRS
    | LOAD_LIBRARY_SEARCH_SYSTEM32
    | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

/// Search-directory override flags accepted by `LoadLibraryExW`.
pub const LOAD_LIBRARY_SEARCH_FLAGS_MASK: u32 = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
    | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
    | LOAD_LIBRARY_SEARCH_USER_DIRS
    | LOAD_LIBRARY_SEARCH_SYSTEM32
    | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

/// Datafile / image-resource mapping flags (skip imports, TLS, and DllMain).
pub const DATAFILE_LOAD_FLAGS_MASK: u32 =
    LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE | LOAD_LIBRARY_AS_IMAGE_RESOURCE;

/// Snapshot of the process-wide Win32 DLL search-path state configured via
/// `SetDefaultDllDirectories`, `AddDllDirectory`, `RemoveDllDirectory`, and
/// `SetDllDirectoryW/A`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DllSearchConfig {
    /// Non-zero `LOAD_LIBRARY_SEARCH_*` mask set by `SetDefaultDllDirectories`, if any.
    pub default_dirs_mask: Option<u32>,
    /// Legacy `SetDllDirectoryW/A` state:
    /// - `None`: default (CWD is included in standard legacy search order)
    /// - `Some(None)`: `SetDllDirectory("")` removed CWD from standard search order
    /// - `Some(Some(win_dir))`: `SetDllDirectory(dir)` replaced CWD with `win_dir`
    pub legacy_dll_dir: Option<Option<String>>,
    /// User directories added via `AddDllDirectory` (normalized Windows paths).
    pub added_dirs: Vec<String>,
}

struct DllSearchState {
    default_dirs_mask: Option<u32>,
    legacy_dll_dir: Option<Option<String>>,
    // The loader consumes a normalized absolute path. GetDllDirectory and
    // LdrGetDllDirectory return the exact input, including trailing separators.
    legacy_dll_text: Vec<u16>,
    added_dirs: Vec<(usize, String)>,
}

impl DllSearchState {
    const fn new() -> Self {
        Self {
            default_dirs_mask: None,
            legacy_dll_dir: None,
            legacy_dll_text: Vec::new(),
            added_dirs: Vec::new(),
        }
    }
}

static DLL_SEARCH_STATE: RwLock<DllSearchState> = RwLock::new(DllSearchState::new());
static NEXT_DLL_DIR_COOKIE: AtomicUsize = AtomicUsize::new(0x1_0000);

/// Snapshot current process-wide DLL search configuration for the PE loader.
pub fn dll_search_config() -> DllSearchConfig {
    let st = DLL_SEARCH_STATE.read().unwrap();
    DllSearchConfig {
        default_dirs_mask: st.default_dirs_mask,
        legacy_dll_dir: st.legacy_dll_dir.clone(),
        added_dirs: st.added_dirs.iter().map(|(_, dir)| dir.clone()).collect(),
    }
}

/// One snapshot for the native loader APIs. Preserve the spelling supplied to
/// SetDllDirectory and distinguish a removed current directory from a reset.
pub(crate) fn dll_search_paths() -> (Option<u32>, Option<Vec<u16>>, Vec<String>) {
    let st = DLL_SEARCH_STATE.read().unwrap();
    (
        st.default_dirs_mask,
        st.legacy_dll_dir.as_ref().map(|_| st.legacy_dll_text.clone()),
        st.added_dirs.iter().map(|(_, dir)| dir.clone()).collect(),
    )
}

/// Reset process-wide DLL search-path state to Windows startup defaults (for tests).
pub fn reset_dll_search_state() {
    let mut st = DLL_SEARCH_STATE.write().unwrap();
    st.default_dirs_mask = None;
    st.legacy_dll_dir = None;
    st.legacy_dll_text.clear();
    st.added_dirs.clear();
}

/// True if `p` is a syntactically absolute Windows path (`C:\...`, `\\server\...`,
/// or `\\?\C:\...` / `\??\C:\...` / `\Device\HarddiskVolume...\...`).
pub fn is_absolute_win_path(p: &str) -> bool {
    let trimmed = p.trim();
    if trimmed.is_empty() {
        return false;
    }
    let norm = crate::path::normalize(trimmed);
    let b = norm.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\')
        || norm.starts_with("\\\\")
}

/// Validate `LoadLibraryExW` flag combinations against documented Windows rules.
pub fn validate_load_library_flags(name: &str, flags: u32) -> Result<(), u32> {
    // LOAD_WITH_ALTERED_SEARCH_PATH cannot be combined with any LOAD_LIBRARY_SEARCH_* flag.
    if (flags & LOAD_WITH_ALTERED_SEARCH_PATH) != 0
        && (flags & LOAD_LIBRARY_SEARCH_FLAGS_MASK) != 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR requires a fully qualified path.
    if (flags & LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR) != 0 && !is_absolute_win_path(name) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn set_err(e: u32) {
    crate::teb::set_last_error(e);
}

pub unsafe fn load_library(name: &str, flags: u32) -> HMODULE {
    load_library_with_search_path(name, flags, None)
}

pub unsafe fn load_library_with_search_path(
    name: &str,
    flags: u32,
    search_path: Option<&str>,
) -> HMODULE {
    if name.is_empty() {
        set_err(err::ERROR_MOD_NOT_FOUND);
        return std::ptr::null_mut();
    }
    if let Err(e) = validate_load_library_flags(name, flags) {
        log::warn!("LoadLibraryEx({name:?}, 0x{flags:x}) invalid flags: error {e}");
        set_err(e);
        return std::ptr::null_mut();
    }
    match crate::loader().load_library_with_search_path(name, flags, search_path) {
        Ok(h) => h as HMODULE,
        Err(e) => {
            log::warn!("LoadLibrary({name:?}, 0x{flags:x}) failed: error {e}");
            set_err(e);
            std::ptr::null_mut()
        }
    }
}

unsafe fn load_library_guest(addr: usize, wide: bool, file: HANDLE, flags: u32) -> HMODULE {
    if addr == 0 || !file.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    match super::memory::read_terminated_text(addr, wide, DEFAULT_MAX_STR_LEN) {
        Ok(name) => load_library(&name, flags),
        Err(e) => {
            set_err(e);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn LoadLibraryA(name: LPCSTR) -> HMODULE {
    load_library_guest(name as usize, false, std::ptr::null_mut(), 0)
}
pub unsafe extern "win64" fn LoadLibraryW(name: LPCWSTR) -> HMODULE {
    load_library_guest(name as usize, true, std::ptr::null_mut(), 0)
}
pub unsafe extern "win64" fn LoadLibraryExA(name: LPCSTR, file: HANDLE, flags: u32) -> HMODULE {
    load_library_guest(name as usize, false, file, flags)
}
pub unsafe extern "win64" fn LoadLibraryExW(name: LPCWSTR, file: HANDLE, flags: u32) -> HMODULE {
    load_library_guest(name as usize, true, file, flags)
}
pub unsafe extern "win64" fn LoadPackagedLibrary(name: LPCWSTR, reserved: u32) -> HMODULE {
    // There is no package dependency graph for an unpackaged process.
    // Wine 12.0-rc2 dlls/kernel32/tests/loader.c, test_LoadPackagedLibrary.
    if name.is_null() || reserved != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
    } else {
        set_err(super::process::APPMODEL_ERROR_NO_PACKAGE as u32);
    }
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn FreeLibrary(h: HMODULE) -> BOOL {
    crate::loader().free_library(h as usize) as BOOL
}

pub unsafe extern "win64" fn FreeLibraryAndExitThread(h: HMODULE, code: u32) {
    FreeLibrary(h);
    crate::thread::exit_current_thread(code);
}

pub unsafe extern "win64" fn FreeLibraryWhenCallbackReturns(inst: *mut c_void, h: HMODULE) {
    super::threadpool::free_library_on_return(inst, h);
}

pub unsafe extern "win64" fn DisableThreadLibraryCalls(h: HMODULE) -> BOOL {
    crate::loader().disable_thread_library_calls(h as usize) as BOOL
}

// Wine 12.0-rc2 dlls/kernelbase/loader.c and dlls/ntdll/loader.c.
// Copyright 1993 Robert J. Amstadt, 2006 Mike McCormack, 1995, 2003, 2019
// Alexandre Julliard, 2002 Dmitry Timoshkov for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later
const GET_MODULE_HANDLE_EX_FLAG_PIN: u32 = 1;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 2;
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 4;

/// Resolve an existing image without acquiring a reference. Bare names use
/// the loader's API-set routing. An explicit directory must match the actual
/// mapped image, even when the loader indexes modules by basename.
pub(crate) fn lookup_loaded_module(name: &str, search_path: Option<&str>) -> Option<usize> {
    let loader = crate::try_loader()?;
    let leaf = name.rsplit(['\\', '/']).next()?;
    if matches!(leaf, "" | "." | "..") || name.contains('\0') {
        return None;
    }
    let full_name;
    let query = if leaf.contains('.') {
        name
    } else {
        full_name = format!("{name}.dll");
        &full_name
    };
    if !query.contains(['\\', '/', ':']) {
        return loader.get_module_handle(Some(query)).filter(|&base| loader.is_module_live(base));
    }
    let mut images = loader.loaded_modules();
    if images.is_empty() {
        // Some embedders implement lookup but cannot enumerate their images.
        let base = loader.get_module_handle(query.rsplit(['\\', '/']).next())?;
        images.push((base, 0, loader.module_path(Some(base))?));
    }
    let find = |path: &str| {
        let absolute = crate::path::absolute(path);
        images.iter().find_map(|(base, _, loaded)| {
            (crate::path::normalize(loaded).eq_ignore_ascii_case(&absolute)
                && loader.is_module_live(*base))
            .then_some(*base)
        })
    };
    if !query.starts_with(['\\', '/']) && query.as_bytes().get(1) != Some(&b':') {
        if let Some(dirs) = search_path.filter(|s| !s.is_empty()) {
            return dirs.split(';').filter(|d| !d.is_empty()).find_map(|dir| find(&format!("{dir}\\{query}")));
        }
    }
    find(query)
}

unsafe fn get_module_handle_ex(
    flags: u32,
    addr: usize,
    out: *mut HMODULE,
    wide: bool,
) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Reject inaccessible outputs before taking a module reference or pin.
    if !super::memory::guest_io_accessible(out as usize, std::mem::size_of::<HMODULE>(), true) {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    let pin = flags & GET_MODULE_HANDLE_EX_FLAG_PIN != 0;
    let unchanged = flags & GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT != 0;
    if flags & !7 != 0 || (pin && unchanged) {
        buffers::write(out.cast(), &0usize.to_le_bytes());
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Validate flags before reading the argument. FROM_ADDRESS accepts any
    // address, including pointers that do not point to strings or a mapping.
    let name = if addr == 0 || flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 {
        None
    } else {
        match super::memory::read_terminated_text(addr, wide, DEFAULT_MAX_STR_LEN) {
            Ok(name) => Some(name),
            Err(e) => {
                buffers::write(out.cast(), &0usize.to_le_bytes());
                set_err(e);
                return FALSE;
            }
        }
    };
    let base = crate::try_loader().and_then(|loader| {
        let base = if let Some(name) = name {
            lookup_loaded_module(&name, None)?
        } else if addr == 0 {
            loader.get_module_handle(None)?
        } else {
            loader.module_from_address(addr)?
        };
        let ok = if unchanged {
            loader.is_module_live(base)
        } else {
            loader.add_ref_module(base, pin)
        };
        ok.then_some(base)
    })
    .or_else(|| {
        // When the host invokes an NGX snippet DLL (e.g. `nvngx_dlssg.dll`)
        // via `call_guest`, its return-address check (`GetModuleHandleExW(6,
        // _ReturnAddress(), &hm)`) sees the synthetic host-return sentinel
        // rather than a mapped guest PE. Report our builtin `_nvngx.dll` core.
        if (flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS) != 0
            && addr != 0
            && crate::misc::nvapi64::in_dlssg_call()
        {
            Some(crate::misc::nvapi64::NGX_CORE_SYNTH_HMODULE)
        } else {
            None
        }
    });
    if !buffers::write(out.cast(), &base.unwrap_or_default().to_le_bytes()) {
        if !unchanged && !pin {
            if let Some(base) = base {
                crate::loader().free_library(base);
                set_err(err::ERROR_NOACCESS);
            }
        }
        return FALSE;
    }
    if base.is_none() {
        set_err(err::ERROR_MOD_NOT_FOUND);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetModuleHandleA(name: LPCSTR) -> HMODULE {
    let mut module = std::ptr::null_mut();
    GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, name, &mut module);
    module
}
pub unsafe extern "win64" fn GetModuleHandleW(name: LPCWSTR) -> HMODULE {
    let mut module = std::ptr::null_mut();
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, name, &mut module);
    module
}

pub unsafe extern "win64" fn GetModuleHandleExA(flags: u32, name: LPCSTR, out: *mut HMODULE) -> BOOL {
    get_module_handle_ex(flags, name as usize, out, false)
}
pub unsafe extern "win64" fn GetModuleHandleExW(flags: u32, name: LPCWSTR, out: *mut HMODULE) -> BOOL {
    get_module_handle_ex(flags, name as usize, out, true)
}

/// Log a missing procedure lookup (`GetProcAddress` / `LdrGetProcedureAddress`) once per
/// distinct `(module, proc)` pair at warning level, demoting repeat probes to debug level.
pub(crate) fn warn_proc_not_found_once(api: &str, mod_name: &str, proc_name: &str) {
    static SEEN: std::sync::Mutex<Option<std::collections::HashSet<(String, String)>>> =
        std::sync::Mutex::new(None);
    let first = {
        let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(std::collections::HashSet::new)
            .insert((mod_name.to_ascii_lowercase(), proc_name.to_string()))
    };
    if first {
        log::warn!("{api}({mod_name}, {proc_name}) -> NULL (ERROR_PROC_NOT_FOUND)");
    } else {
        log::debug!("{api}({mod_name}, {proc_name}) -> NULL");
    }
}

pub unsafe extern "win64" fn GetProcAddress(h: HMODULE, name: LPCSTR) -> *const c_void {
    if name.is_null() {
        set_err(err::ERROR_PROC_NOT_FOUND);
        return std::ptr::null();
    }
    let owned_name: String;
    let pn = if (name as usize) < 0x10000 {
        ProcName::Ordinal(name as usize as u16)
    } else {
        let bytes = super::memory::read_terminated_bytes::<1>(name as usize, DEFAULT_MAX_STR_LEN);
        let Ok(s) = bytes.and_then(|b| String::from_utf8(b).map_err(|_| err::ERROR_PROC_NOT_FOUND)) else {
            set_err(err::ERROR_PROC_NOT_FOUND);
            return std::ptr::null();
        };
        owned_name = s;
        ProcName::Name(owned_name.as_str())
    };
    let h = if h.is_null() { crate::loader().get_module_handle(None).unwrap_or(0) } else { h as usize };
    match crate::loader().get_proc_address(h, pn) {
        Some(p) => {
            crate::debug_assert_guest_callable(p, "kernel32::GetProcAddress");
            log::trace!("GetProcAddress(0x{h:x}, {pn}) -> 0x{p:x}");
            p as *const c_void
        }
        None => {
            let mod_name = crate::loader().module_path(Some(h)).unwrap_or_else(|| format!("0x{h:x}"));
            warn_proc_not_found_once("GetProcAddress", &mod_name, &pn.to_string());
            set_err(err::ERROR_PROC_NOT_FOUND);
            std::ptr::null()
        }
    }
}

unsafe fn module_file_name(h: HMODULE, buf: *mut u8, size: u32, wide: bool) -> u32 {
    if h as usize == crate::misc::nvapi64::NGX_CORE_SYNTH_HMODULE {
        return match buffers::path("C:\\Windows\\System32\\_nvngx.dll", buf, wide, size) {
            None => 0,
            Some((true, _)) => {
                set_err(err::ERROR_INSUFFICIENT_BUFFER);
                size
            }
            Some((false, n)) => {
                set_err(err::ERROR_SUCCESS);
                n
            }
        };
    }
    let h = (!h.is_null()).then_some(h as usize);
    let Some(path) = crate::try_loader().and_then(|loader| {
        if h.is_some_and(|base| !loader.is_module_live(base)) {
            return None;
        }
        loader.module_path(h)
    }) else {
        set_err(err::ERROR_MOD_NOT_FOUND);
        return 0;
    };
    match buffers::path(&path, buf, wide, size) {
        None => 0,
        Some((true, _)) => {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            size
        }
        Some((false, n)) => {
            set_err(err::ERROR_SUCCESS);
            n
        }
    }
}

pub unsafe extern "win64" fn GetModuleFileNameW(h: HMODULE, buf: LPWSTR, size: u32) -> u32 {
    module_file_name(h, buf.cast(), size, true)
}

pub unsafe extern "win64" fn GetModuleFileNameA(h: HMODULE, buf: LPSTR, size: u32) -> u32 {
    module_file_name(h, buf, size, false)
}

// Wine 12.0-rc2 dlls/kernelbase/debug.c (copyright 1999 Alexandre Julliard)
// and dlls/psapi/tests/psapi_main.c (copyright 2005 Felix Nawothnig, 2012
// Dmitry Timoshkov). SPDX-License-Identifier: LGPL-2.1-or-later
fn process_module_path(process: HANDLE, module: HMODULE, basename: bool) -> Result<String, u32> {
    if module.is_null() && !basename {
        // Querying the executable name does not require reading the PEB.
        return super::psapi::process_image(process, 0);
    }
    super::memory::check_vm_process_handle(process).map_err(|e| e.to_win32())?;
    let loader = crate::try_loader().ok_or(err::ERROR_INVALID_HANDLE)?;
    let base = if module.is_null() {
        loader.get_module_handle(None).ok_or(err::ERROR_INVALID_HANDLE)?
    } else {
        module as usize
    };
    if !loader.is_module_live(base) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let path = loader.module_path(Some(base)).ok_or(err::ERROR_INVALID_HANDLE)?;
    if basename {
        Ok(path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned())
    } else {
        Ok(path)
    }
}

unsafe fn psapi_name_w(p: HANDLE, h: HMODULE, buf: LPWSTR, size: u32, basename: bool) -> u32 {
    if size == 0 {
        return 0;
    }
    if buf.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let path = match process_module_path(p, h, basename) {
        Ok(path) => path,
        Err(error) => {
            set_err(error);
            return 0;
        }
    };
    let Some((truncated, written)) = buffers::path(&path, buf.cast(), true, size) else { return 0 };
    if truncated { size } else { written }
}

unsafe fn psapi_name_a(p: HANDLE, h: HMODULE, buf: LPSTR, size: u32, basename: bool) -> u32 {
    if buf.is_null() || size == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let direct = !basename && p == crate::handles::CURRENT_PROCESS;
    let path = match process_module_path(p, h, basename) {
        Ok(path) => path,
        Err(error) => {
            // The ANSI pseudo-handle path uses GetModuleFileNameA's errors.
            set_err(if direct { err::ERROR_MOD_NOT_FOUND } else { error });
            return 0;
        }
    };
    let Some((truncated, written)) = buffers::path(&path, buf, false, size) else { return 0 };
    if direct && truncated {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if truncated { size } else { written }
}

pub unsafe extern "win64" fn K32GetModuleFileNameExW(p: HANDLE, h: HMODULE, buf: LPWSTR, size: u32) -> u32 {
    psapi_name_w(p, h, buf, size, false)
}

pub unsafe extern "win64" fn GetModuleFileNameExW(p: HANDLE, h: HMODULE, buf: LPWSTR, size: u32) -> u32 {
    K32GetModuleFileNameExW(p, h, buf, size)
}

pub unsafe extern "win64" fn K32GetModuleFileNameExA(p: HANDLE, h: HMODULE, buf: LPSTR, size: u32) -> u32 {
    psapi_name_a(p, h, buf, size, false)
}

pub unsafe extern "win64" fn GetModuleFileNameExA(p: HANDLE, h: HMODULE, buf: LPSTR, size: u32) -> u32 {
    K32GetModuleFileNameExA(p, h, buf, size)
}

pub unsafe extern "win64" fn K32GetModuleBaseNameW(p: HANDLE, h: HMODULE, buf: LPWSTR, size: u32) -> u32 {
    psapi_name_w(p, h, buf, size, true)
}

pub unsafe extern "win64" fn GetModuleBaseNameW(p: HANDLE, h: HMODULE, buf: LPWSTR, size: u32) -> u32 {
    K32GetModuleBaseNameW(p, h, buf, size)
}

pub unsafe extern "win64" fn K32GetModuleBaseNameA(p: HANDLE, h: HMODULE, buf: LPSTR, size: u32) -> u32 {
    psapi_name_a(p, h, buf, size, true)
}

pub unsafe extern "win64" fn GetModuleBaseNameA(p: HANDLE, h: HMODULE, buf: LPSTR, size: u32) -> u32 {
    K32GetModuleBaseNameA(p, h, buf, size)
}

pub unsafe extern "win64" fn K32GetModuleInformation(p: HANDLE, h: HMODULE, info: *mut usize, cb: u32) -> BOOL {
    if cb < 24 {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if let Err(e) = super::memory::check_vm_process_handle(p) {
        set_err(e.to_win32());
        return FALSE;
    }
    // HMODULE is a guest-provided value. Only the loader can establish
    // ownership and liveness, without reading PE headers through that value.
    let image = crate::try_loader().and_then(|loader| {
        let base = if h.is_null() { loader.get_module_handle(None)? } else { h as usize };
        let (size, entry) = loader.module_image_info(base)?;
        Some((base, size, entry))
    });
    let Some((base, size, entry)) = image else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !super::memory::guest_io_accessible(info as usize, 24, true) {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    // Win64 MODULEINFO has four padding bytes after the DWORD size.
    let mut prefix = [0u8; 12];
    prefix[..8].copy_from_slice(&base.to_le_bytes());
    prefix[8..].copy_from_slice(&size.to_le_bytes());
    (buffers::write(info.cast(), &prefix)
        && buffers::write(info.wrapping_add(2).cast(), &entry.to_le_bytes())) as BOOL
}

pub unsafe extern "win64" fn GetModuleInformation(p: HANDLE, h: HMODULE, info: *mut usize, cb: u32) -> BOOL {
    K32GetModuleInformation(p, h, info, cb)
}

pub unsafe extern "win64" fn K32EnumProcessModules(p: HANDLE, out: *mut HMODULE, cb: u32, needed: *mut u32) -> BOOL {
    K32EnumProcessModulesEx(p, out, cb, needed, 0)
}

pub unsafe extern "win64" fn EnumProcessModules(p: HANDLE, out: *mut HMODULE, cb: u32, needed: *mut u32) -> BOOL {
    K32EnumProcessModules(p, out, cb, needed)
}

unsafe fn write_module_list(
    bases: impl Iterator<Item = usize>,
    out: *mut HMODULE,
    cb: u32,
    needed: *mut u32,
) -> BOOL {
    let unit = std::mem::size_of::<HMODULE>() as u32;
    let mut bytes = 0u32;
    for base in bases {
        let Some(next) = bytes.checked_add(unit) else {
            set_err(err::ERROR_BAD_LENGTH);
            return FALSE;
        };
        if next <= cb
            && !buffers::write(out.cast::<u8>().wrapping_add(bytes as usize), &base.to_le_bytes())
        {
            return FALSE;
        }
        bytes = next;
    }
    // The module array is filled even when the count pointer is invalid.
    buffers::write(needed.cast(), &bytes.to_le_bytes()) as BOOL
}

pub unsafe extern "win64" fn K32EnumProcessModulesEx(p: HANDLE, out: *mut HMODULE, cb: u32, needed: *mut u32, filter: u32) -> BOOL {
    if let Err(e) = super::memory::check_vm_process_handle(p) {
        set_err(e.to_win32());
        return FALSE;
    }
    if filter & !3 != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if cb != 0 && out.is_null() {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    if filter == 1 {
        // LIST_MODULES_32BIT is empty for a native Win64 guest.
        return write_module_list(std::iter::empty(), out, cb, needed);
    }
    let Some(loader) = crate::try_loader() else {
        set_err(err::ERROR_MOD_NOT_FOUND);
        return FALSE;
    };
    let main = loader.get_module_handle(None);
    let dlls = loader.loaded_modules().into_iter().map(|m| m.0).filter(|&b| Some(b) != main);
    let bases = main.into_iter().chain(dlls).filter(|&b| loader.is_module_live(b));
    write_module_list(bases, out, cb, needed)
}

pub unsafe extern "win64" fn EnumProcessModulesEx(p: HANDLE, out: *mut HMODULE, cb: u32, needed: *mut u32, filter: u32) -> BOOL {
    K32EnumProcessModulesEx(p, out, cb, needed, filter)
}

unsafe fn mapped_file_name(p: HANDLE, addr: *mut c_void) -> Result<String, u32> {
    use crate::ntdll::{ntstatus_to_win32, NtQueryVirtualMemory, STATUS_BUFFER_OVERFLOW, STATUS_SUCCESS};
    // The NT query writes a 16-byte UNICODE_STRING followed by its payload.
    // Its 16-bit MaximumLength bounds staging, irrespective of guest capacity.
    let mut raw = vec![0u16; 8 + 260];
    let mut returned = 0usize;
    let mut status = NtQueryVirtualMemory(
        p, addr, 2, raw.as_mut_ptr().cast(), raw.len() * 2, &mut returned,
    );
    if status == STATUS_BUFFER_OVERFLOW && returned > raw.len() * 2 {
        if returned > 16 + u16::MAX as usize {
            return Err(206); // ERROR_FILENAME_EXCED_RANGE
        }
        raw.resize(returned.div_ceil(2), 0);
        status = NtQueryVirtualMemory(
            p, addr, 2, raw.as_mut_ptr().cast(), raw.len() * 2, &mut returned,
        );
    }
    if status != STATUS_SUCCESS {
        return Err(ntstatus_to_win32(status as u32));
    }
    let length = raw[0] as usize;
    let capacity = raw[1] as usize;
    let ptr = raw.as_ptr().add(4).cast::<usize>().read_unaligned();
    if ptr != raw[8..].as_ptr() as usize || length % 2 != 0 || length > capacity
        || 16 + capacity > returned || returned > raw.len() * 2
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(String::from_utf16_lossy(&raw[8..8 + length / 2]))
}

pub unsafe extern "win64" fn K32GetMappedFileNameW(p: HANDLE, addr: *mut c_void, buf: LPWSTR, size: u32) -> u32 {
    if buf.is_null() || size == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let path = match mapped_file_name(p, addr) {
        Ok(path) => path,
        Err(error) => {
            set_err(error);
            return 0;
        }
    };
    let Some((truncated, written)) = buffers::path(&path, buf.cast(), true, size) else { return 0 };
    if truncated {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return path.encode_utf16().count() as u32;
    }
    written
}

pub unsafe extern "win64" fn GetMappedFileNameW(p: HANDLE, addr: *mut c_void, buf: LPWSTR, size: u32) -> u32 {
    K32GetMappedFileNameW(p, addr, buf, size)
}

pub unsafe extern "win64" fn K32GetMappedFileNameA(p: HANDLE, addr: *mut c_void, buf: LPSTR, size: u32) -> u32 {
    if buf.is_null() || size == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let path = match mapped_file_name(p, addr) {
        Ok(path) => path,
        Err(error) => {
            set_err(error);
            return 0;
        }
    };
    let Some((truncated, written)) = buffers::path(&path, buf, false, size) else { return 0 };
    if truncated { size } else { written }
}

pub unsafe extern "win64" fn GetMappedFileNameA(p: HANDLE, addr: *mut c_void, buf: LPSTR, size: u32) -> u32 {
    K32GetMappedFileNameA(p, addr, buf, size)
}

// Wine 12.0-rc2 dlls/kernel32/module.c, dlls/ntdll/loader.c and
// dlls/kernel32/tests/module.c. Copyright 1995, 2003 Alexandre Julliard,
// 2002 Dmitry Timoshkov for CodeWeavers, 2004 Eric Pouech.
// SPDX-License-Identifier: LGPL-2.1-or-later
const DLL_DIRECTORY_MAX_UNITS: usize = u16::MAX as usize / 2 - 1;

pub(crate) fn set_dll_directory_units(dir: Option<Vec<u16>>) -> BOOL {
    // Both the text and its trailing WCHAR must fit in a UNICODE_STRING.
    if dir.as_ref().is_some_and(|s| s.len() > DLL_DIRECTORY_MAX_UNITS) {
        return FALSE;
    }
    // NULL restores the default search order, while "" excludes CWD.
    let legacy = dir.as_ref().map(|s| {
        (!s.is_empty()).then(|| crate::path::absolute(&String::from_utf16_lossy(s)))
    });
    let mut st = DLL_SEARCH_STATE.write().unwrap();
    st.legacy_dll_dir = legacy;
    st.legacy_dll_text = dir.unwrap_or_default();
    TRUE
}

pub(crate) fn dll_directory_units() -> Vec<u16> {
    DLL_SEARCH_STATE.read().unwrap().legacy_dll_text.clone()
}

fn set_dll_directory_impl(addr: usize, wide: bool) -> BOOL {
    let dir = if addr == 0 {
        None
    } else {
        match buffers::directory(addr, wide) {
            Ok(dir) => Some(dir),
            Err(e) => {
                set_err(e);
                return FALSE;
            }
        }
    };
    if set_dll_directory_units(dir) == FALSE {
        set_err(206); // ERROR_FILENAME_EXCED_RANGE
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SetDllDirectoryW(p: LPCWSTR) -> BOOL {
    set_dll_directory_impl(p as usize, true)
}
pub unsafe extern "win64" fn SetDllDirectoryA(p: LPCSTR) -> BOOL {
    set_dll_directory_impl(p as usize, false)
}

pub unsafe extern "win64" fn GetDllDirectoryW(cap: u32, out: LPWSTR) -> u32 {
    buffers::write_directory(dll_directory_units(), out.cast(), true, cap)
}

pub unsafe extern "win64" fn GetDllDirectoryA(cap: u32, out: LPSTR) -> u32 {
    // Both ANSI and OEM file APIs use the runtime's UTF-8 code page.
    buffers::write_directory(dll_directory_units(), out, false, cap)
}
pub unsafe extern "win64" fn SetDefaultDllDirectories(directory_flags: u32) -> BOOL {
    if directory_flags == 0 || (directory_flags & !VALID_DEFAULT_DLL_DIRECTORIES_MASK) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    DLL_SEARCH_STATE.write().unwrap().default_dirs_mask = Some(directory_flags);
    set_err(err::ERROR_SUCCESS);
    TRUE
}
pub unsafe extern "win64" fn AddDllDirectory(new_directory: LPCWSTR) -> *mut c_void {
    if new_directory.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let raw = match buffers::directory(new_directory as usize, true) {
        Ok(units) => String::from_utf16_lossy(&units),
        Err(e) => {
            set_err(e);
            return std::ptr::null_mut();
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || !is_absolute_win_path(trimmed) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let norm = crate::path::normalize(trimmed);
    let cookie = NEXT_DLL_DIR_COOKIE.fetch_add(1, Ordering::Relaxed);
    DLL_SEARCH_STATE.write().unwrap().added_dirs.push((cookie, norm));
    set_err(err::ERROR_SUCCESS);
    cookie as *mut c_void
}
pub unsafe extern "win64" fn RemoveDllDirectory(cookie: *mut c_void) -> BOOL {
    if cookie.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let id = cookie as usize;
    let mut st = DLL_SEARCH_STATE.write().unwrap();
    if let Some(pos) = st.added_dirs.iter().position(|(c, _)| *c == id) {
        st.added_dirs.remove(pos);
        set_err(err::ERROR_SUCCESS);
        TRUE
    } else {
        set_err(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

// Wine 12.0-rc2 server/handle.c, compare_objects (Copyright 1998
// Alexandre Julliard, LGPL-2.1-or-later). Compare live kernel objects, not
// handle values or names. Sections, consoles and keyed events can have
// independent access grants over a shared object.
pub(super) fn kernel_object(handle: HANDLE) -> Option<std::sync::Arc<dyn crate::handles::KObject>> {
    use crate::handles;
    if handle == handles::CURRENT_PROCESS {
        Some(super::process::current_process_object())
    } else if handle == handles::CURRENT_THREAD {
        Some(crate::thread::ensure_current_thread_object())
    } else {
        handles::get(handle)
    }
}

pub(super) fn object_identity(
    obj: &std::sync::Arc<dyn crate::handles::KObject>,
) -> usize {
    let obj = super::console::object_identity(super::file::mapping_identity(obj));
    let obj = crate::misc::win32u::kmt::dispmgr496::identity(crate::ntdll::keyed_identity(obj));
    let obj = crate::ntdll::lpc::identity(obj);
    crate::misc::win32u::share286::identity(&**obj)
        .or_else(|| crate::misc::win32u::kmt::resource_identity(&**obj))
        .or_else(|| crate::misc::win32u::sink68::sink_identity(&**obj))
        .or_else(|| crate::ntdll::passive582::identity(&**obj))
        .unwrap_or_else(|| std::sync::Arc::as_ptr(obj) as *const () as usize)
}

pub(crate) fn compare_objects(first: HANDLE, second: HANDLE) -> NTSTATUS {
    let Some(a) = kernel_object(first) else {
        return crate::ntdll::STATUS_INVALID_HANDLE;
    };
    let Some(b) = kernel_object(second) else {
        return crate::ntdll::STATUS_INVALID_HANDLE;
    };
    if object_identity(&a) == object_identity(&b) {
        crate::ntdll::STATUS_SUCCESS
    } else {
        0xc000_01acu32 as NTSTATUS // STATUS_NOT_SAME_OBJECT
    }
}

// ---------------------------------------------------------------------------
// PE header helpers on mapped images
// ---------------------------------------------------------------------------

unsafe fn nt_headers(base: usize) -> Option<usize> {
    if base == 0 || *(base as *const u16) != 0x5A4D {
        return None;
    }
    let nt = base + *((base + 0x3C) as *const u32) as usize;
    (*(nt as *const u32) == 0x4550).then_some(nt)
}

pub unsafe fn image_size(base: usize) -> Option<u32> {
    let nt = nt_headers(base)?;
    Some(*((nt + 0x18 + 56) as *const u32))
}

pub unsafe fn image_entry(base: usize) -> Option<usize> {
    let nt = nt_headers(base)?;
    let rva = *((nt + 0x18 + 16) as *const u32);
    Some(if rva == 0 { 0 } else { base + rva as usize })
}

/// (rva, size) of a data directory in a mapped image.
pub unsafe fn data_dir(base: usize, idx: usize) -> Option<(u32, u32)> {
    let nt = nt_headers(base)?;
    let opt = nt + 0x18;
    let count = *((opt + 108) as *const u32) as usize;
    if idx >= count {
        return None;
    }
    let d = opt + 112 + idx * 8;
    let rva = *(d as *const u32);
    let size = *((d + 4) as *const u32);
    (rva != 0).then_some((rva, size))
}

// ---------------------------------------------------------------------------
// Resources
// ---------------------------------------------------------------------------

mod mui;
pub(crate) use mui::{alternate_path, matching_satellite};
mod update;
// @exports BeginUpdateResourceA BeginUpdateResourceW UpdateResourceA UpdateResourceW
// @exports EndUpdateResourceA EndUpdateResourceW
pub use update::{
    BeginUpdateResourceA, BeginUpdateResourceW, UpdateResourceA, UpdateResourceW,
    EndUpdateResourceA, EndUpdateResourceW,
};

mod resources;

pub unsafe extern "win64" fn GetFileMUIInfo(
    flags: u32, path: LPCWSTR, info: *mut u8, size: *mut u32,
) -> BOOL {
    mui::info(flags, path, info, size)
}

pub unsafe extern "win64" fn GetFileMUIPath(
    flags: u32, source: LPCWSTR, language: LPWSTR, language_len: *mut u32,
    path: LPWSTR, path_len: *mut u32, cursor: *mut u64,
) -> BOOL {
    mui::paths::get(flags, source, language, language_len, path, path_len, cursor)
}

/// Read a bounded copy while the resource image is pinned. Unlike the
/// FindResource / LoadResource APIs this does not expose borrowed PE memory.
pub(crate) unsafe fn resource_bytes(
    module: HMODULE, ty: usize, name: usize, wide: bool, max_bytes: usize,
) -> Option<Vec<u8>> {
    resources::copy(module, ty, name, wide, max_bytes)
}

pub(super) unsafe fn visit_resources_of_type<T>(
    module: HMODULE,
    ty: u16,
    lang: u16,
    visitor: impl FnMut(*const u8, usize) -> Option<T>,
) -> Result<Option<T>, u32> {
    resources::visit(module, ty, lang, visitor)
}

fn resource_result(result: Result<usize, u32>) -> *mut c_void {
    match result {
        Ok(address) => address as *mut c_void,
        Err(code) => {
            set_err(code);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn EnumResourceTypesA(
    h: HMODULE, callback: usize, param: isize,
) -> BOOL {
    EnumResourceTypesExA(h, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceTypesExA(
    h: HMODULE, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Types, false, callback, param, flags)
}

pub unsafe extern "win64" fn EnumResourceTypesW(
    h: HMODULE, callback: usize, param: isize,
) -> BOOL {
    EnumResourceTypesExW(h, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceTypesExW(
    h: HMODULE, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Types, true, callback, param, flags)
}

pub unsafe extern "win64" fn EnumResourceNamesA(
    h: HMODULE, ty: LPCSTR, callback: usize, param: isize,
) -> BOOL {
    EnumResourceNamesExA(h, ty, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceNamesExA(
    h: HMODULE, ty: LPCSTR, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Names(ty as usize), false, callback, param, flags)
}

pub unsafe extern "win64" fn EnumResourceNamesW(
    h: HMODULE, ty: LPCWSTR, callback: usize, param: isize,
) -> BOOL {
    EnumResourceNamesExW(h, ty, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceNamesExW(
    h: HMODULE, ty: LPCWSTR, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Names(ty as usize), true, callback, param, flags)
}

pub unsafe extern "win64" fn EnumResourceLanguagesA(
    h: HMODULE, ty: LPCSTR, name: LPCSTR, callback: usize, param: isize,
) -> BOOL {
    EnumResourceLanguagesExA(h, ty, name, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceLanguagesExA(
    h: HMODULE, ty: LPCSTR, name: LPCSTR, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Languages(ty as usize, name as usize), false, callback, param, flags)
}

pub unsafe extern "win64" fn EnumResourceLanguagesW(
    h: HMODULE, ty: LPCWSTR, name: LPCWSTR, callback: usize, param: isize,
) -> BOOL {
    EnumResourceLanguagesExW(h, ty, name, callback, param, 0, 0)
}
pub unsafe extern "win64" fn EnumResourceLanguagesExW(
    h: HMODULE, ty: LPCWSTR, name: LPCWSTR, callback: usize, param: isize, flags: u32, _lang: u16,
) -> BOOL {
    resources::enumerate(h, resources::Level::Languages(ty as usize, name as usize), true, callback, param, flags)
}

pub unsafe extern "win64" fn FindResourceW(h: HMODULE, name: LPCWSTR, ty: LPCWSTR) -> *mut c_void {
    FindResourceExW(h, ty, name, 0)
}
pub unsafe extern "win64" fn FindResourceA(h: HMODULE, name: LPCSTR, ty: LPCSTR) -> *mut c_void {
    FindResourceExA(h, ty, name, 0)
}
pub unsafe extern "win64" fn FindResourceExW(h: HMODULE, ty: LPCWSTR, name: LPCWSTR, lang: u16) -> *mut c_void {
    resource_result(resources::find(h, ty as usize, name as usize, true, lang))
}
pub unsafe extern "win64" fn FindResourceExA(h: HMODULE, ty: LPCSTR, name: LPCSTR, lang: u16) -> *mut c_void {
    resource_result(resources::find(h, ty as usize, name as usize, false, lang))
}

pub unsafe extern "win64" fn LoadResource(h: HMODULE, res: *mut c_void) -> *mut c_void {
    if res.is_null() {
        return std::ptr::null_mut();
    }
    resource_result(resources::load(h, res as usize))
}

pub unsafe extern "win64" fn LockResource(h: *mut c_void) -> *mut c_void {
    h
}

pub unsafe extern "win64" fn FreeResource(_h: *mut c_void) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SizeofResource(_h: HMODULE, res: *mut c_void) -> u32 {
    if res.is_null() {
        return 0;
    }
    // SizeofResource does not consult hModule. HRSRC points at an
    // IMAGE_RESOURCE_DATA_ENTRY with the length in its second DWORD.
    let mut bytes = [0; 4];
    if let Some(address) = (res as usize).checked_add(4) {
        if crate::crash::safe_read(address as u64, &mut bytes) {
            return u32::from_le_bytes(bytes);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// Activation Contexts (CreateActCtx / ActivateActCtx / DeactivateActCtx)
// ---------------------------------------------------------------------------

// Share the NT activation registry and stack. Application handles are
// opaque IDs, never host Box pointers dereferenced on the caller's word.
fn actctx_status(status: NTSTATUS) -> BOOL {
    if status >= 0 {
        TRUE
    } else {
        set_err(crate::ntdll::ntstatus_to_win32(status as u32));
        FALSE
    }
}

unsafe fn create_actctx(desc: *const c_void, wide: bool) -> HANDLE {
    match crate::ntdll::activation::create(desc, wide) {
        Ok(id) => id as HANDLE,
        Err(status) => {
            actctx_status(status);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn CreateActCtxW(actctx: *const c_void) -> HANDLE {
    create_actctx(actctx, true)
}

pub unsafe extern "win64" fn CreateActCtxA(actctx: *const c_void) -> HANDLE {
    create_actctx(actctx, false)
}

pub unsafe extern "win64" fn AddRefActCtx(h: HANDLE) {
    crate::ntdll::RtlAddRefActivationContext(h);
}

pub unsafe extern "win64" fn ReleaseActCtx(h: HANDLE) {
    crate::ntdll::RtlReleaseActivationContext(h);
}

pub unsafe extern "win64" fn ActivateActCtx(h: HANDLE, cookie_out: *mut usize) -> BOOL {
    if cookie_out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    actctx_status(crate::ntdll::RtlActivateActivationContext(0, h, cookie_out))
}

pub unsafe extern "win64" fn DeactivateActCtx(flags: u32, cookie: usize) -> BOOL {
    // Retain the existing Win32 failure contract for an invalid cookie.
    if crate::ntdll::activation::deactivate(flags, cookie) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetCurrentActCtx(out: *mut HANDLE) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    actctx_status(crate::ntdll::RtlGetActiveActivationContext(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_directory_buffer_sizes_and_original_spelling() {
        reset_dll_search_state();
        unsafe {
            for text in ["", "C:/some/../path/🌳\\", "Q:\\Long path with spaces\\"] {
                let units = to_wide_z(text);
                let needed_w = units.len() as u32;
                let needed_a = text.len() as u32 + 1;
                let mut packed = [0xccu8; 256];
                let wide = packed.as_mut_ptr().add(1).cast::<u16>();
                let mut ansi = [0xccu8; 128];
                let input = format!("{text}\0");
                assert_eq!(SetDllDirectoryA(input.as_ptr()), TRUE);
                if !text.is_empty() {
                    assert_eq!(dll_search_config().legacy_dll_dir, Some(Some(crate::path::absolute(text))));
                }
                crate::teb::set_last_error(999);
                assert_eq!(GetDllDirectoryW(0, std::ptr::null_mut()), needed_w);
                assert_eq!(GetDllDirectoryA(0, std::ptr::null_mut()), needed_a);
                assert_eq!(GetDllDirectoryW(0, wide), needed_w);
                assert_eq!(wide.read_unaligned(), 0xcccc);
                assert_eq!(GetDllDirectoryA(needed_a - 1, ansi.as_mut_ptr()), needed_a);
                assert_eq!(GetDllDirectoryW(needed_w - 1, wide), needed_w);
                if !text.is_empty() {
                    assert_eq!(wide.read_unaligned(), 0);
                    assert_eq!(wide.add(1).read_unaligned(), 0xcccc);
                    assert_eq!(&ansi[..2], &[0, 0xcc]);
                }
                assert_eq!(GetDllDirectoryW(needed_w, wide), needed_w - 1);
                assert_eq!(read_wide_slice(wide, units.len()), units);
                assert_eq!(wide.add(units.len()).read_unaligned(), 0xcccc);
                assert_eq!(crate::teb::last_error(), 999);
                assert_eq!(SetDllDirectoryW(wide), TRUE);
                assert_eq!(GetDllDirectoryA(needed_a, ansi.as_mut_ptr()), needed_a - 1);
                assert_eq!(&ansi[..input.len()], input.as_bytes());
                assert_eq!(ansi[input.len()], 0xcc);
            }
            assert_eq!(SetDllDirectoryW(std::ptr::null()), TRUE);
            assert_eq!(GetDllDirectoryA(0, std::ptr::null_mut()), 1);
            assert_eq!(set_dll_directory_units(Some(vec![65; DLL_DIRECTORY_MAX_UNITS + 1])), FALSE);
            assert_eq!(dll_search_config().legacy_dll_dir, None);
        }
        reset_dll_search_state();
    }

    #[test]
    fn dll_directory_guarded_buffers_preserve_state_and_utf16() {
        use crate::kernel32::memory::*;
        reset_dll_search_state();
        unsafe {
            let base = VirtualAlloc(
                std::ptr::null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE,
            ).cast::<u8>();
            assert!(!base.is_null());
            std::ptr::write_bytes(base, 0xcc, 4096);
            let input = base.add(1).cast::<u16>();
            let output = base.add(65).cast::<u16>();
            let guard = base.add(4096);
            let units = [b'Q' as u16, 58, 92, 0xd800, 0];
            for (i, unit) in units.iter().enumerate() {
                input.add(i).write_unaligned(*unit);
            }
            let mut old = 0;
            assert_eq!(VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old), TRUE);
            assert_eq!(SetDllDirectoryW(input), TRUE);
            assert_eq!(dll_directory_units(), &units[..4]);
            assert_eq!(GetDllDirectoryW(u32::MAX, output), 4);
            assert_eq!(SetDllDirectoryW(guard.sub(1).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(SetDllDirectoryA(guard), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(dll_directory_units(), &units[..4]);
            assert_eq!(GetDllDirectoryA(16, guard.sub(2)), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert!(AddDllDirectory(guard.cast()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old), TRUE);
            assert_eq!(old, PAGE_NOACCESS);
            assert_eq!(read_wide_slice(output, 5), units);
            assert_eq!((base.add(64).read(), base.add(75).read(), guard.sub(1).read()), (0xcc, 0xcc, 0xcc));
            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
            let long = vec![65u16; DLL_DIRECTORY_MAX_UNITS + 1];
            assert_eq!(SetDllDirectoryW(long.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), 206);
            assert_eq!(dll_directory_units(), &units[..4]);
        }
        reset_dll_search_state();
    }

    #[test]
    fn actctx_lifecycle_roundtrip() {
        unsafe {
            let mut desc = [0u8; 56];
            let desc_len = desc.len() as u32;
            desc[0..4].copy_from_slice(&desc_len.to_le_bytes());
            // A null source without a manifest resource is invalid.
            assert_eq!(CreateActCtxW(desc.as_ptr().cast()), INVALID_HANDLE_VALUE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let manifest = br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
                <assemblyIdentity type="win32" name="RoundTrip" version="1.0.0.0"/>
            </assembly>"#;
            let h = crate::ntdll::activation::context_from_xml(manifest).unwrap() as HANDLE;
            assert!(!h.is_null() && h != INVALID_HANDLE_VALUE);

            let mut cookie = 0usize;
            assert_eq!(ActivateActCtx(h, &mut cookie), TRUE);
            assert_ne!(cookie, 0);

            let mut cur: HANDLE = std::ptr::null_mut();
            assert_eq!(GetCurrentActCtx(&mut cur), TRUE);
            assert_eq!(cur, h);
            ReleaseActCtx(cur);

            assert_eq!(DeactivateActCtx(0, cookie), TRUE);
            assert_eq!(GetCurrentActCtx(&mut cur), TRUE);
            assert!(cur.is_null());

            ReleaseActCtx(h);
        }
    }

    #[test]
    fn dll_directory_search_state_validation_and_lifecycle() {
        reset_dll_search_state();
        unsafe {
            // 1. SetDefaultDllDirectories rejects 0 and invalid flags (including DLL_LOAD_DIR).
            assert_eq!(SetDefaultDllDirectories(0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(SetDefaultDllDirectories(0x8000_0000), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid combinations succeed.
            assert_eq!(
                SetDefaultDllDirectories(
                    LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_USER_DIRS
                ),
                TRUE
            );
            assert_eq!(
                dll_search_config().default_dirs_mask,
                Some(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_USER_DIRS)
            );

            assert_eq!(SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS), TRUE);
            assert_eq!(
                dll_search_config().default_dirs_mask,
                Some(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
            );

            // 2. AddDllDirectory rejects NULL, empty, whitespace, and relative paths.
            assert!(AddDllDirectory(std::ptr::null()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let empty = to_wide_z("");
            assert!(AddDllDirectory(empty.as_ptr()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let rel = to_wide_z("plugins\\sub");
            assert!(AddDllDirectory(rel.as_ptr()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid absolute paths return unique non-null cookies and normalize separators.
            let dir1 = to_wide_z("C:/Game/plugins/one");
            let dir2 = to_wide_z("C:\\Game\\plugins\\two");
            let c1 = AddDllDirectory(dir1.as_ptr());
            let c2 = AddDllDirectory(dir2.as_ptr());
            assert!(!c1.is_null() && !c2.is_null() && c1 != c2);
            assert_eq!(
                dll_search_config().added_dirs,
                vec!["C:\\Game\\plugins\\one", "C:\\Game\\plugins\\two"]
            );

            // RemoveDllDirectory removes valid cookies and rejects invalid/already-removed cookies.
            assert_eq!(RemoveDllDirectory(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(RemoveDllDirectory(0xDEADusize as *mut c_void), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(RemoveDllDirectory(c1), TRUE);
            assert_eq!(dll_search_config().added_dirs, vec!["C:\\Game\\plugins\\two"]);

            // Double removal fails with ERROR_INVALID_PARAMETER.
            assert_eq!(RemoveDllDirectory(c1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(RemoveDllDirectory(c2), TRUE);
            assert!(dll_search_config().added_dirs.is_empty());

            // 3. SetDllDirectoryW/A: set directory, empty removes CWD, NULL restores default.
            let leg = to_wide_z("C:\\Legacy\\Bin");
            assert_eq!(SetDllDirectoryW(leg.as_ptr()), TRUE);
            assert_eq!(
                dll_search_config().legacy_dll_dir,
                Some(Some("C:\\Legacy\\Bin".to_string()))
            );

            assert_eq!(SetDllDirectoryW(empty.as_ptr()), TRUE);
            assert_eq!(dll_search_config().legacy_dll_dir, Some(None));

            assert_eq!(SetDllDirectoryW(std::ptr::null()), TRUE);
            assert_eq!(dll_search_config().legacy_dll_dir, None);

            let leg_a = b"C:\\LegacyA\\Bin\0";
            assert_eq!(SetDllDirectoryA(leg_a.as_ptr()), TRUE);
            assert_eq!(
                dll_search_config().legacy_dll_dir,
                Some(Some("C:\\LegacyA\\Bin".to_string()))
            );
            assert_eq!(SetDllDirectoryA(std::ptr::null()), TRUE);
            assert_eq!(dll_search_config().legacy_dll_dir, None);
        }
        reset_dll_search_state();
    }

    #[test]
    fn module_enum_validates_filters_and_reports_total_not_copied() {
        use crate::handles::CURRENT_PROCESS;
        use std::ptr::null_mut;
        unsafe {
            let mut bytes = [0xabu8; 32];
            let out = bytes.as_mut_ptr().add(1).cast::<HMODULE>();
            let needed = bytes.as_mut_ptr().add(23).cast::<u32>();
            assert_eq!(EnumProcessModules(null_mut(), null_mut(), 0, needed), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(EnumProcessModulesEx(CURRENT_PROCESS, out, 8, needed, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(K32EnumProcessModules(CURRENT_PROCESS, null_mut(), 4, needed), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(bytes, [0xab; 32]);
            assert_eq!(EnumProcessModulesEx(CURRENT_PROCESS, out, 8, needed, 1), TRUE);
            assert_eq!(needed.read_unaligned(), 0);
            assert_eq!(out.read_unaligned() as usize, 0xabab_abab_abab_abab);
            let modules = [0x10000usize, 0x20000, 0x30000];
            assert_eq!(write_module_list(modules.into_iter(), out, 15, needed), TRUE);
            assert_eq!(needed.read_unaligned(), 24);
            assert_eq!(out.read_unaligned() as usize, modules[0]);
            assert_eq!(out.add(1).read_unaligned() as usize, 0xabab_abab_abab_abab);
            assert_eq!(write_module_list(modules.into_iter(), out, 16, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(out.add(1).read_unaligned() as usize, modules[1]);
            assert_eq!((bytes[0], bytes[17], bytes[27]), (0xab, 0xab, 0xab));
        }
    }

    unsafe fn check_mock_module_queries() {
        use crate::handles::CURRENT_PROCESS;
        use std::ptr::null_mut;
        let module = 0x1000_0000usize as HMODULE;
        let mut data = [0xabu8; 256];
        let info = data.as_mut_ptr().add(1).cast::<usize>();
        for (p, h, cb, expected) in [
            (CURRENT_PROCESS, module, 23, err::ERROR_INSUFFICIENT_BUFFER),
            (CURRENT_PROCESS, usize::MAX as HMODULE, 24, err::ERROR_INVALID_HANDLE),
            (CURRENT_PROCESS, 0x1000_0008usize as HMODULE, 24, err::ERROR_INVALID_HANDLE),
            (null_mut(), module, 24, err::ERROR_INVALID_HANDLE),
        ] {
            assert_eq!(GetModuleInformation(p, h, info, cb), FALSE);
            assert_eq!(crate::teb::last_error(), expected);
        }
        assert_eq!(GetModuleInformation(CURRENT_PROCESS, module, null_mut(), 24), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        assert_eq!(data, [0xab; 256]);
        assert_eq!(GetModuleInformation(CURRENT_PROCESS, module, info, u32::MAX), TRUE);
        assert_eq!(info.read_unaligned(), 0x1000_0000);
        assert_eq!(info.add(1).cast::<u32>().read_unaligned(), 0x10000);
        assert_eq!(&data[13..17], &[0xab; 4]);
        assert_eq!(info.add(2).read_unaligned(), 0x1000_1111);
        assert_eq!((data[0], data[25]), (0xab, 0xab));

        let out = data.as_mut_ptr().add(1);
        assert_eq!(K32GetModuleBaseNameA(null_mut(), module, out, 128), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        set_err(0xdead_beef);
        let n = K32GetModuleBaseNameW(CURRENT_PROCESS, module, out.cast(), 64);
        assert_eq!(n as usize, "mock_plugin.dll".len());
        assert_eq!(read_wide_z(out.cast(), 64), "mock_plugin.dll");
        assert_eq!(GetModuleFileNameExW(CURRENT_PROCESS, module, out.cast(), 4), 4);
        assert_eq!(read_wide_z(out.cast(), 4), "C:\\");
        assert_eq!(crate::teb::last_error(), 0xdead_beef);
        let addr = 0x1000_1111usize as *mut c_void;
        assert_eq!(GetMappedFileNameA(CURRENT_PROCESS, addr, out, 1), 1);
        assert_eq!(out.read(), 0);
        let name = crate::path::win32_to_nt_device_path("C:\\Game\\mock_plugin.dll");
        assert_eq!(GetMappedFileNameA(CURRENT_PROCESS, addr, out, u32::MAX) as usize, name.len());
        assert_eq!(read_ansi_z(out, 128), name);
        assert_eq!(GetMappedFileNameW(CURRENT_PROCESS, addr, out.cast(), 3) as usize,
                   name.encode_utf16().count());
        assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(out.cast::<u16>().add(2).read_unaligned(), 0);
    }

    #[test]
    fn load_library_flag_validation_and_ldr_bounded_strings() {
        use std::sync::{Mutex, OnceLock};

        // The process loader is a OnceLock. A plugin-only mock would leave
        // later tests with neither a main image nor a CLR module path.
        const CHILD: &str = "PORT_TEST_NATIVE_CHILD";
        let thread = std::thread::current();
        let test = thread.name().unwrap();
        if std::env::var(CHILD).as_deref() != Ok(test) {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .env(CHILD, test)
                .arg("--exact")
                .arg(test)
                .arg("--test-threads=1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }

        struct RecordedCall {
            name: String,
            flags: u32,
            search_path: Option<String>,
        }
        struct MockLoader {
            calls: Mutex<Vec<RecordedCall>>,
            refs: Mutex<Vec<bool>>,
            releases: Mutex<Vec<usize>>,
        }
        impl crate::LoaderOps for MockLoader {
            fn load_library(&self, name: &str, flags: u32) -> Result<usize, u32> {
                self.load_library_with_search_path(name, flags, None)
            }
            fn load_library_with_search_path(
                &self,
                name: &str,
                flags: u32,
                search_path: Option<&str>,
            ) -> Result<usize, u32> {
                self.calls.lock().unwrap().push(RecordedCall {
                    name: name.to_string(),
                    flags,
                    search_path: search_path.map(str::to_string),
                });
                if name.eq_ignore_ascii_case("mock_plugin.dll") {
                    Ok(0x1000_0000)
                } else {
                    Err(err::ERROR_MOD_NOT_FOUND)
                }
            }
            fn free_library(&self, hmod: usize) -> bool {
                self.releases.lock().unwrap().push(hmod);
                hmod == 0x1000_0000
            }
            fn add_ref_module(&self, hmod: usize, pin: bool) -> bool {
                if hmod != 0x1000_0000 {
                    return false;
                }
                self.refs.lock().unwrap().push(pin);
                true
            }
            fn get_module_handle(&self, name: Option<&str>) -> Option<usize> {
                match name {
                    // Never return an unmapped fake pointer for `None`: other unit tests in the
                    // same process may call `FindResourceW(NULL, ...)` against this OnceLock loader.
                    None => None,
                    Some(n) if n.eq_ignore_ascii_case("mock_plugin.dll") => Some(0x1000_0000),
                    _ => None,
                }
            }
            fn get_proc_address(&self, hmod: usize, name: ProcName<'_>) -> Option<usize> {
                if hmod != 0x1000_0000 {
                    return None;
                }
                match name {
                    ProcName::Name("ExactSym") => Some(0x1000_1111),
                    ProcName::Name("DataSym") => Some(0x1000_2222),
                    ProcName::Ordinal(42) => Some(0x1000_3333),
                    _ => None,
                }
            }
            fn module_path(&self, hmod: Option<usize>) -> Option<String> {
                match hmod {
                    Some(0x1000_0000) => Some("C:\\Game\\mock_plugin.dll".into()),
                    _ => None,
                }
            }
            fn module_from_address(&self, addr: usize) -> Option<usize> {
                (addr == 0x1000_1111).then_some(0x1000_0000)
            }
            fn module_image_info(&self, base: usize) -> Option<(u32, usize)> {
                (base == 0x1000_0000).then_some((0x10000, 0x1000_1111))
            }
            fn thread_attach(&self, _teb: *mut u8, _is_initial: bool) {}
            fn thread_detach(&self, _teb: *mut u8) {}
            fn lookup_function_entry(
                &self,
                _pc: u64,
            ) -> Option<(u64, *const pe_image::RuntimeFunction)> {
                None
            }
            fn disable_thread_library_calls(&self, _hmod: usize) -> bool {
                true
            }
            fn symbolize(&self, addr: usize) -> String {
                format!("0x{addr:x}")
            }
        }

        static MOCK: OnceLock<&'static MockLoader> = OnceLock::new();
        let mock = *MOCK.get_or_init(|| {
            let leaked: &'static MockLoader = Box::leak(Box::new(MockLoader {
                calls: Mutex::new(Vec::new()),
                refs: Mutex::new(Vec::new()),
                releases: Mutex::new(Vec::new()),
            }));
            if crate::try_loader().is_none() {
                crate::set_loader(leaked);
            }
            leaked
        });

        unsafe {
            // Invalid flag combination: LOAD_WITH_ALTERED_SEARCH_PATH + LOAD_LIBRARY_SEARCH_*
            let name_w = to_wide_z("C:\\Game\\mock_plugin.dll");
            let mut packed = [0xccu8; 10];
            let module = packed.as_mut_ptr().add(1).cast::<HMODULE>();
            let name_a = b"mock_plugin\0";
            let symbol = 0x1000_1111usize as LPCWSTR;
            // Invalid output or flags must be rejected before dereferencing
            // what might otherwise be treated as a string.
            assert_eq!(GetModuleHandleExW(0, symbol, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for flags in [3, 7, 8] {
                module.write_unaligned(1usize as HMODULE);
                assert_eq!(GetModuleHandleExW(flags, symbol, module), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert!(module.read_unaligned().is_null());
            }
            assert_eq!(GetModuleHandleExW(4, 0xbeefdeadusize as LPCWSTR, module), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            assert!(module.read_unaligned().is_null());
            assert_eq!(GetModuleHandleExW(6, symbol, module), TRUE);
            assert_eq!(module.read_unaligned() as usize, 0x1000_0000);
            assert_eq!(GetModuleHandleW(name_w.as_ptr()) as usize, 0x1000_0000);
            assert_eq!(GetModuleHandleA(name_a.as_ptr()) as usize, 0x1000_0000);
            assert!(GetModuleHandleA(b"C:\\Other\\mock_plugin.dll\0".as_ptr()).is_null());
            assert_eq!(lookup_loaded_module("Game\\mock_plugin", Some("Q:\\;C:\\")), Some(0x1000_0000));
            assert_eq!(lookup_loaded_module("Game\\mock_plugin", Some("Q:\\")), None);
            let invalid = usize::MAX as *mut u8;
            assert_eq!(GetModuleHandleExA(1, name_a.as_ptr(), invalid.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(GetModuleHandleExW(0, invalid.cast(), module), FALSE);
            assert!(module.read_unaligned().is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(GetModuleFileNameW(0x1000_0000usize as HMODULE, invalid.cast(), 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert!(LoadLibraryA(invalid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert!(GetProcAddress(0x1000_0000usize as HMODULE, invalid).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_PROC_NOT_FOUND);
            assert!(LoadPackagedLibrary(name_w.as_ptr(), 0).is_null());
            assert_eq!(crate::teb::last_error(), 15700);
            assert!(LoadPackagedLibrary(name_w.as_ptr(), 1).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(mock.refs.lock().unwrap().is_empty());
            assert_eq!(GetModuleHandleExA(0, name_a.as_ptr(), module), TRUE);
            assert_eq!(GetModuleHandleExW(5, symbol, module), TRUE);
            assert_eq!(*mock.refs.lock().unwrap(), [false, true]);
            assert_eq!((packed[0], packed[9]), (0xcc, 0xcc));
            check_mock_module_queries();

            {
                // RaceDll belongs to the object, including in-flight
                // references after CloseThreadpoolWork retires the token.
                use crate::kernel32::threadpool::{pin_work, CloseThreadpoolWork, CreateThreadpoolWork};
                unsafe extern "win64" fn unused(_: HANDLE, _: HANDLE, _: HANDLE) {}
                let mut raw = [0u8; 65];
                let env = raw.as_mut_ptr().add(1);
                env.cast::<u32>().write_unaligned(1);
                env.add(32).cast::<usize>().write_unaligned(0x1000_0000);
                let work = CreateThreadpoolWork(unused, std::ptr::null_mut(), env.cast());
                let pinned = pin_work(work).unwrap();
                assert_eq!(*mock.refs.lock().unwrap(), [false, true, false]);
                CloseThreadpoolWork(work);
                assert!(mock.releases.lock().unwrap().is_empty());
                drop(pinned);
                assert_eq!(*mock.releases.lock().unwrap(), [0x1000_0000]);
                env.add(8).cast::<usize>().write_unaligned(1);
                assert!(CreateThreadpoolWork(unused, std::ptr::null_mut(), env.cast()).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!(*mock.refs.lock().unwrap(), [false, true, false, false]);
                assert_eq!(*mock.releases.lock().unwrap(), [0x1000_0000, 0x1000_0000]);
            }

            let h_bad = LoadLibraryExW(
                name_w.as_ptr(),
                std::ptr::null_mut(),
                LOAD_WITH_ALTERED_SEARCH_PATH | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            );
            assert!(h_bad.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Invalid flag combination: LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR with non-absolute path
            let rel_w = to_wide_z("plugins\\mock_plugin.dll");
            let h_rel = LoadLibraryExW(
                rel_w.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            );
            assert!(h_rel.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Non-null hFile fails with ERROR_INVALID_PARAMETER.
            let h_file = LoadLibraryExW(name_w.as_ptr(), 1usize as HANDLE, 0);
            assert!(h_file.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Null name fails with ERROR_INVALID_PARAMETER.
            assert!(LoadLibraryW(std::ptr::null()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // LdrGetProcedureAddress honors ANSI_STRING.Length (non-NUL-terminated slice!).
            let non_nul_buf = b"ExactSymTRAILING_GARBAGE";
            #[repr(C)]
            struct AnsiString {
                len: u16,
                max: u16,
                pad: u32,
                buf: *const u8,
            }
            let ansi = AnsiString {
                len: 8, // "ExactSym" only!
                max: non_nul_buf.len() as u16,
                pad: 0,
                buf: non_nul_buf.as_ptr(),
            };
            let mut out_fn: *const c_void = std::ptr::null();
            let st = crate::ntdll::LdrGetProcedureAddress(
                0x1000_0000 as HMODULE,
                &ansi as *const AnsiString as *const u8,
                0,
                &mut out_fn,
            );
            assert_eq!(st, crate::ntdll::STATUS_SUCCESS);
            assert_eq!(out_fn as usize, 0x1000_1111);

            // LdrGetProcedureAddress by ordinal
            out_fn = std::ptr::null();
            let st_ord = crate::ntdll::LdrGetProcedureAddress(
                0x1000_0000 as HMODULE,
                std::ptr::null(),
                42,
                &mut out_fn,
            );
            assert_eq!(st_ord, crate::ntdll::STATUS_SUCCESS);
            assert_eq!(out_fn as usize, 0x1000_3333);

            // Missing symbol -> STATUS_ENTRYPOINT_NOT_FOUND
            let st_miss = crate::ntdll::LdrGetProcedureAddress(
                0x1000_0000 as HMODULE,
                std::ptr::null(),
                99,
                &mut out_fn,
            );
            assert_eq!(st_miss, 0xC000_0139u32 as i32);
            assert!(out_fn.is_null());

            // LdrGetDllHandle honors UNICODE_STRING.len (non-NUL-terminated slice!).
            let non_nul_w: Vec<u16> = "mock_plugin.dllGARBAGE".encode_utf16().collect();
            let us_mod = crate::ntdll::UNICODE_STRING {
                len: ("mock_plugin.dll".len() * 2) as u16,
                max: (non_nul_w.len() * 2) as u16,
                buf: non_nul_w.as_ptr() as *mut u16,
            };
            let mut got_h: HMODULE = std::ptr::null_mut();
            assert_eq!(
                crate::ntdll::LdrGetDllHandle(
                    std::ptr::null(),
                    std::ptr::null(),
                    &us_mod,
                    &mut got_h
                ),
                crate::ntdll::STATUS_SUCCESS
            );
            assert_eq!(got_h as usize, 0x1000_0000);

            // LdrLoadDll forwards PathToFile search hint and bit-0 search flags pointer.
            let search_hint = to_wide_z("C:\\CustomSearch;C:\\AltSearch");
            let mut ldr_h: HMODULE = std::ptr::null_mut();
            let fl = LOAD_LIBRARY_SEARCH_USER_DIRS;
            assert_eq!(
                crate::ntdll::LdrLoadDll(search_hint.as_ptr(), &fl, &us_mod, &mut ldr_h),
                crate::ntdll::STATUS_SUCCESS
            );
            assert_eq!(ldr_h as usize, 0x1000_0000);

            let bit0_flags: u32 = LOAD_LIBRARY_SEARCH_SYSTEM32;
            let bit0_ptr = ((&bit0_flags as *const u32 as usize) | 1) as LPCWSTR;
            assert_eq!(
                crate::ntdll::LdrLoadDll(bit0_ptr, std::ptr::null(), &us_mod, &mut ldr_h),
                crate::ntdll::STATUS_SUCCESS
            );
            let calls = mock.calls.lock().unwrap();
            assert!(calls.len() >= 2);
            let c_hint = &calls[calls.len() - 2];
            assert_eq!(c_hint.name, "mock_plugin.dll");
            assert_eq!(c_hint.flags, LOAD_LIBRARY_SEARCH_USER_DIRS);
            assert_eq!(
                c_hint.search_path.as_deref(),
                Some("C:\\CustomSearch;C:\\AltSearch")
            );
            let c_bit0 = &calls[calls.len() - 1];
            assert_eq!(c_bit0.flags, LOAD_LIBRARY_SEARCH_SYSTEM32);
            assert_eq!(c_bit0.search_path, None);

            // K32GetModuleFileNameExA / GetModuleFileNameExA return ANSI module path.
            let mut abuf = [0u8; 64];
            let n = K32GetModuleFileNameExA(
                crate::handles::CURRENT_PROCESS,
                0x1000_0000 as HMODULE,
                abuf.as_mut_ptr(),
                abuf.len() as u32,
            );
            assert_eq!(n as usize, "C:\\Game\\mock_plugin.dll".len());
            assert_eq!(from_ansi(abuf.as_ptr()), "C:\\Game\\mock_plugin.dll");
            assert_eq!(
                GetModuleFileNameExA(
                    crate::handles::CURRENT_PROCESS,
                    0xDEAD_BEEF as HMODULE,
                    abuf.as_mut_ptr(),
                    abuf.len() as u32,
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
        }
    }
}
