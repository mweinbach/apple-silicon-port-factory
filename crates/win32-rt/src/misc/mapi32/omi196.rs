//! Guest x64 Extended MAPI dispatch in `mapi32.dll` and `mapistub.dll`:
//! - ord `8`: anonymous provider entry, resolved by ordinal
//! - ord `25/26`: `LAUNCHWIZARD` / `LaunchWizard@20`
//! - ord `51`: `InstallFilterHook@4`
//! - ord `24`:  `PRProviderInit`
//! - ord `246`: `HrGetOmiProvidersFlags`
//! - ord `247`: `HrGetOmiProvidersFlags@8`
//! - ord `248`: `HrSetOmiProvidersFlagsInvalid`
//! - ord `249`: `HrSetOmiProvidersFlagsInvalid@4`
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/RSDS PDB symbol mapping and
//! `llvm-objdump -d` against two official Microsoft x64 retail builds and
//! their exact matching `mapistub.pdb` files:
//!
//! 1. **Windows 10/11 x64 `mapi32.dll` / `mapistub.dll` (`1.0.2536.0`)**
//!    (MSDL key `E21612E622000`, SHA-256
//!    `787fca641fbe58b04e253c5a5deb7c1c131bc66fa6ca6810d0b8c7db0aa3e8fd`;
//!    RSDS `mapistub.pdb` `3E03C46BCB733B34ED2E521CFED08E671`):
//!    - `HrGetOmiProvidersFlags` (ord 247, RVA `0x56b0`): acquires
//!      `csGetProcAddress`, resolves Extended MAPI provider via
//!      `GetProxyDllEx(fSimpleMapi=0, NULL, fShowUI=1, &fDefault)` (`0x4824`),
//!      calls `GetProcAddress(hmod, "HrGetOmiProvidersFlags")`, increments
//!      `g_cRefForEMapi` (`0x18650`), releases lock, forwards `(rcx, rdx) ->
//!      HRESULT` (default `E_FAIL = 0x80004005`), decrements `g_cRefForEMapi`.
//!    - `HrSetOmiProvidersFlagsInvalid` (ord 249, RVA `0x5780`): identical
//!      stub forwarding for `"HrSetOmiProvidersFlagsInvalid"` `(rcx) -> HRESULT`
//!      (default `E_FAIL`).
//!    - `PRProviderInit` (ord 24, RVA `0x5cd0`): identical stub forwarding for
//!      `"PRProviderInit"` with 9 Win64 arguments `(rcx: HINSTANCE, rdx:
//!      LPMALLOC, r8: LPALLOCATEBUFFER, r9: LPALLOCATEMORE, [rsp+0x20]:
//!      LPFREEBUFFER, [rsp+0x28]: ULONG ulFlags (32-bit movl), [rsp+0x30]:
//!      ULONG ulMAPIVer (32-bit movl), [rsp+0x38]: ULONG *lpulProviderVer,
//!      [rsp+0x40]: LPVOID *lppProvider) -> HRESULT` (default `E_FAIL`).
//!    - Provider resolution (`IsOutlookProcess` `0x2860`,
//!      `FAlwaysNeedsMSMAPI` `0x2ffc`, `FGetMapiDll` `0x334c`, `GetMapiDll`
//!      `0x3850`, `GetProxyDllEx` `0x4824`): checks already-loaded
//!      `omi9.dll` / `omint.dll` / `msmapi32.dll` inside `OUTLOOK.EXE`;
//!      otherwise queries `HKLM\Software\Clients\Mail` `DLLPathEx` (unless
//!      overridden by `HKLM\SOFTWARE\Microsoft\Windows Messaging Subsystem\MSMapiApps`),
//!      then `HKCU\Software\Clients\Mail` `(Default)` (or `MSMapiApps` client)
//!      with `HKCU`->`HKLM` client-subkey fallback for `DLLPathEx`
//!      (`REG_SZ` / `REG_EXPAND_SZ`), then `HKLM\Software\Clients\Mail`,
//!      then `mapi32x.dll` when `mapisvc.inf` exists or `MSMapiApps` matches,
//!      rejecting self-recursion (`mapi32.dll` / `mapistub.dll`).
//!
//! 2. **Windows 10 x64 `mapi32.dll` (`1.0.2536.0`)**
//!    (MSDL key `9EA25DF61f000`, SHA-256
//!    `8dc1b326c5eb103523af7e27c602477b8c3ec722a7d6d4cb47fe12e54eef82b3`;
//!    RSDS `mapistub.pdb` `9C2B2EBB4C056BDE5E8E0734D956ED5F1`):
//!    - Corroborates identical ordinals, Win64 parameter widths, `E_FAIL`
//!      fallback, and stub forwarding at RVAs `0x4010`, `0x40e0`, and `0x4630`.
//!
//! # Scope and limits
//! - Dispatches strictly to verified guest x64 PE32+ Extended MAPI provider
//!   modules configured in the guest registry or already loaded in-process.
//! - Rejects UNC/network paths, non-PE32+/non-AMD64 images, synthetic builtins,
//!   and recursive MAPI stub DLLs (`FixMAPI` + `GetOutlookVersion`).
//! - Uses bounded state (single cached `Arc<LoadedProvider>`), checked
//!   unaligned guest memory validation on caller out-pointers, and immediate
//!   callback revalidation before invoking guest code. No credentials, network,
//!   or fabricated OMI/profile state.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, Mutex};

use crate::advapi32::{RegCloseKey, RegEnumValueA, RegOpenKeyExA, RegQueryValueExA};
use crate::kernel32::file::{get_file, CreateFileA, FileObj, GetFileAttributesA, INVALID_FILE_ATTRIBUTES};
use crate::kernel32::module::{FreeLibrary, GetModuleFileNameA, LoadLibraryA, LoadLibraryExA};
use crate::kernel32::process::ExpandEnvironmentStringsA;
use crate::kernel32::sysinfo::{GetSystemDirectoryA, GetWindowsDirectoryA};
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::threads::CloseHandle;
use crate::types::{
    err, E_FAIL, E_INVALIDARG, HANDLE, HMODULE, HRESULT, INVALID_HANDLE_VALUE,
    LPVOID, ULONG,
};
use crate::ProcName;

use super::validation::writable;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
// Retail mapistub.dll (0x4c91) passes 0x800 (LOAD_LIBRARY_SEARCH_SYSTEM32);
// altered-search-path (0x8) is also safe for explicit paths.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

const MAX_PATH_BYTES: usize = 260;
const MAX_REG_VALUE_BYTES: usize = 520;
const MAX_MSMAPI_VALUES: u32 = 256;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_PE_EXPORTS: u32 = 65_536;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const KEY_CLIENTS_MAIL: &str = r"Software\Clients\Mail";
const KEY_MSMAPI_APPS: &str = r"SOFTWARE\Microsoft\Windows Messaging Subsystem\MSMapiApps";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ProviderTarget {
    /// Already-loaded Outlook OMI/MAPI module (`omi9.dll`, `omint.dll`, `msmapi32.dll`).
    OutlookLoaded(String),
    /// Configured guest x64 DLL path resolved from registry `DLLPathEx`.
    RegistryPath(String),
    /// Legacy `mapi32x.dll` fallback when `mapisvc.inf` or `MSMapiApps` is present.
    LegacyBackup(String),
}

struct LoadedProvider {
    hmod: usize,
    target: ProviderTarget,
    release: fn(usize),
}

impl Drop for LoadedProvider {
    fn drop(&mut self) {
        (self.release)(self.hmod);
    }
}

trait ProviderBackend {
    fn is_outlook_process(&self) -> bool;
    fn get_loaded_module(&self, name: &str) -> Option<usize>;
    fn load_module(&self, path: &str, system32_fallback: bool, pin: Option<&FileObj>) -> Option<usize>;
    fn release_fn(&self) -> fn(usize);
    fn is_module_live(&self, hmod: usize) -> bool;
    fn get_proc(&self, hmod: usize, proc_name: ProcName<'_>) -> Option<usize>;
    fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool;
}

struct RuntimeBackend;

fn runtime_free_library(hmod: usize) {
    if hmod != 0 && crate::try_loader().is_some() {
        unsafe {
            FreeLibrary(hmod as HMODULE);
        }
    }
}

impl ProviderBackend for RuntimeBackend {
    fn is_outlook_process(&self) -> bool {
        let mut buf = [0u8; MAX_PATH_BYTES + 1];
        let len = unsafe { GetModuleFileNameA(ptr::null_mut(), buf.as_mut_ptr(), MAX_PATH_BYTES as u32) } as usize;
        if len == 0 || len > MAX_PATH_BYTES {
            return false;
        }
        let Ok(path) = std::str::from_utf8(&buf[..len]) else {
            return false;
        };
        basename(path).eq_ignore_ascii_case("OUTLOOK.EXE")
    }

    fn get_loaded_module(&self, name: &str) -> Option<usize> {
        let loader = crate::try_loader()?;
        let hmod = loader.get_module_handle(Some(name))?;
        if hmod == 0 || !loader.is_module_live(hmod) || loader.is_builtin_module(hmod) {
            return None;
        }
        Some(hmod)
    }

    fn load_module(&self, path: &str, system32_fallback: bool, pin: Option<&FileObj>) -> Option<usize> {
        use std::os::unix::fs::MetadataExt;
        let loader = crate::try_loader()?;
        // The loader may reuse a module by basename. Only dispatch through
        // the very image whose export table was checked, or the exact
        // already-loaded Outlook module selected above.
        let expected = match pin {
            Some(file) => {
                let meta = file.file().metadata().ok()?;
                Some((meta.dev(), meta.ino()))
            }
            None => None,
        };
        let loaded = if pin.is_none() { Some(self.get_loaded_module(path)?) } else { None };
        let cpath = to_cstr(path)?;
        let hmod = unsafe {
            if system32_fallback {
                let h = LoadLibraryExA(cpath.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if h.is_null() {
                    LoadLibraryExA(cpath.as_ptr(), ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH)
                } else {
                    h
                }
            } else {
                LoadLibraryA(cpath.as_ptr())
            }
        } as usize;
        if hmod == 0 {
            return None;
        }
        if !loader.is_module_live(hmod) || loader.is_builtin_module(hmod)
            || loaded.is_some_and(|base| base != hmod)
            || expected.is_some_and(|id| loader.mapped_image_identity(hmod) != Some(id))
        {
            unsafe {
                FreeLibrary(hmod as HMODULE);
            }
            return None;
        }
        Some(hmod)
    }

    fn release_fn(&self) -> fn(usize) {
        runtime_free_library
    }

    fn is_module_live(&self, hmod: usize) -> bool {
        hmod != 0
            && crate::try_loader()
                .is_some_and(|loader| loader.is_module_live(hmod) && !loader.is_builtin_module(hmod))
    }

    fn get_proc(&self, hmod: usize, proc_name: ProcName<'_>) -> Option<usize> {
        let loader = crate::try_loader()?;
        if !loader.is_module_live(hmod) || loader.is_builtin_module(hmod) {
            return None;
        }
        loader.get_proc_address(hmod, proc_name)
    }

    fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool {
        if addr == 0 || !self.is_module_live(hmod) || !valid_callback(addr) {
            return false;
        }
        let Some(loader) = crate::try_loader() else {
            return false;
        };
        if crate::has_guest_dispatcher() && !loader.is_guest_pe_code(addr) {
            return false;
        }
        loader.module_from_address(addr) == Some(hmod)
    }
}

static PROVIDER_CACHE: Mutex<Option<Arc<LoadedProvider>>> = Mutex::new(None);

fn to_cstr(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || s.len() > MAX_PATH_BYTES || s.as_bytes().contains(&0) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() + 1);
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    Some(out)
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn is_forbidden_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PATH_BYTES
        || trimmed.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
    {
        return true;
    }
    // Reject UNC, device, and network paths (no network or credentials).
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return true;
    }
    let base = basename(trimmed);
    base.is_empty()
        || base.eq_ignore_ascii_case("mapi32.dll")
        || base.eq_ignore_ascii_case("mapistub.dll")
}

fn is_safe_subkey_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PATH_BYTES
        && !name.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
        && !name.contains('\\')
        && !name.contains('/')
}

unsafe fn reg_query_string(hkey: HANDLE, value_name: Option<&str>, allow_expand: bool) -> Option<String> {
    let cname = match value_name {
        Some(n) => Some(to_cstr(n)?),
        None => None,
    };
    let name_ptr = cname.as_ref().map_or(ptr::null(), |v| v.as_ptr());
    let mut ty: u32 = 0;
    let mut buf = [0u8; MAX_REG_VALUE_BYTES + 1];
    let mut cb: u32 = MAX_REG_VALUE_BYTES as u32;
    let rc = RegQueryValueExA(
        hkey,
        name_ptr,
        ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    if ty != REG_SZ && !(allow_expand && ty == REG_EXPAND_SZ) {
        return None;
    }
    let raw_len = (cb as usize).min(MAX_REG_VALUE_BYTES);
    let nul_pos = buf[..raw_len].iter().position(|&b| b == 0).unwrap_or(raw_len);
    let raw_str = std::str::from_utf8(&buf[..nul_pos]).ok()?.trim();
    if raw_str.is_empty() {
        return None;
    }
    if ty == REG_EXPAND_SZ {
        let src = to_cstr(raw_str)?;
        let mut expanded = [0u8; MAX_PATH_BYTES + 2];
        let needed = ExpandEnvironmentStringsA(
            src.as_ptr(),
            expanded.as_mut_ptr(),
            (MAX_PATH_BYTES + 1) as u32,
        ) as usize;
        if needed == 0 || needed > MAX_PATH_BYTES + 1 {
            return None;
        }
        let exp_nul = expanded[..needed]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(needed);
        let exp_str = std::str::from_utf8(&expanded[..exp_nul]).ok()?.trim();
        if exp_str.is_empty() || exp_str.len() > MAX_PATH_BYTES {
            return None;
        }
        Some(exp_str.to_string())
    } else if raw_str.len() > MAX_PATH_BYTES {
        None
    } else {
        Some(raw_str.to_string())
    }
}

unsafe fn file_exists_regular(path: &str) -> bool {
    let Some(cpath) = to_cstr(path) else {
        return false;
    };
    let attrs = GetFileAttributesA(cpath.as_ptr());
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
}

unsafe fn get_dir_a(getter: unsafe extern "win64" fn(*mut u8, u32) -> u32) -> Option<String> {
    let mut buf = [0u8; MAX_PATH_BYTES + 1];
    let len = getter(buf.as_mut_ptr(), MAX_PATH_BYTES as u32) as usize;
    if len == 0 || len >= MAX_PATH_BYTES {
        return None;
    }
    std::str::from_utf8(&buf[..len]).ok().map(|s| s.to_string())
}

unsafe fn find_guest_file(file_name: &str) -> Option<String> {
    if file_name.contains('\\') || file_name.contains('/') {
        return file_exists_regular(file_name).then(|| file_name.to_string());
    }
    if let Some(sys) = get_dir_a(GetSystemDirectoryA) {
        let candidate = format!(r"{sys}\{file_name}");
        if file_exists_regular(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(win) = get_dir_a(GetWindowsDirectoryA) {
        let candidate = format!(r"{win}\{file_name}");
        if file_exists_regular(&candidate) {
            return Some(candidate);
        }
    }
    file_exists_regular(file_name).then(|| file_name.to_string())
}

/// Corroborated against retail `FAlwaysNeedsMSMAPI` (RVA `0x2ffc`).
/// Returns `Some(client_name)` if any module named under
/// `HKLM\SOFTWARE\Microsoft\Windows Messaging Subsystem\MSMapiApps` is loaded
/// in the current process (`client_name` may be empty, matching retail).
unsafe fn always_needs_msmapi(backend: &dyn ProviderBackend) -> Option<String> {
    let subkey = to_cstr(KEY_MSMAPI_APPS)?;
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExA(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
        != err::ERROR_SUCCESS
    {
        return None;
    }
    let mut matched = None;
    for idx in 0..MAX_MSMAPI_VALUES {
        let mut name_buf = [0u8; MAX_PATH_BYTES + 1];
        let mut name_cch: u32 = MAX_PATH_BYTES as u32;
        let mut ty: u32 = 0;
        let mut data_buf = [0u8; MAX_REG_VALUE_BYTES + 1];
        let mut data_cb: u32 = MAX_REG_VALUE_BYTES as u32;
        let rc = RegEnumValueA(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_cch,
            ptr::null_mut(),
            &mut ty,
            data_buf.as_mut_ptr(),
            &mut data_cb,
        );
        if rc == err::ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != err::ERROR_SUCCESS {
            continue;
        }
        let nlen = (name_cch as usize).min(MAX_PATH_BYTES);
        let Ok(mod_name) = std::str::from_utf8(&name_buf[..nlen]) else {
            continue;
        };
        if mod_name.is_empty() || backend.get_loaded_module(mod_name).is_none() {
            continue;
        }
        let client = if ty == REG_SZ {
            let dlen = (data_cb as usize).min(MAX_REG_VALUE_BYTES);
            let nul = data_buf[..dlen].iter().position(|&b| b == 0).unwrap_or(dlen);
            std::str::from_utf8(&data_buf[..nul])
                .ok()
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        matched = Some(client);
        break;
    }
    RegCloseKey(hkey);
    matched
}

/// Corroborated against retail `FGetMapiDll` (RVA `0x334c`, `fSimpleMapi = 0`).
unsafe fn f_get_mapi_dll(root: HANDLE, forced_client: Option<&str>) -> Option<String> {
    let mail_sub = to_cstr(KEY_CLIENTS_MAIL)?;
    let mut h_mail: HANDLE = ptr::null_mut();
    if RegOpenKeyExA(root, mail_sub.as_ptr(), 0, KEY_READ, &mut h_mail) != err::ERROR_SUCCESS {
        return None;
    }
    let client_name = match forced_client {
        Some(forced) => {
            if forced.is_empty() {
                RegCloseKey(h_mail);
                return None;
            }
            forced.to_string()
        }
        None => match reg_query_string(h_mail, None, false) {
            Some(name) => name,
            None => {
                RegCloseKey(h_mail);
                return None;
            }
        },
    };
    if !is_safe_subkey_name(&client_name) {
        RegCloseKey(h_mail);
        return None;
    }
    let client_c = match to_cstr(&client_name) {
        Some(c) => c,
        None => {
            RegCloseKey(h_mail);
            return None;
        }
    };
    let mut h_client: HANDLE = ptr::null_mut();
    let mut rc = RegOpenKeyExA(h_mail, client_c.as_ptr(), 0, KEY_READ, &mut h_client);
    // Retail 0x347c..0x34cb: when HKCU\Software\Clients\Mail\<client> does not
    // exist, fall back to HKLM\Software\Clients\Mail\<client>.
    if rc != err::ERROR_SUCCESS && root == HKEY_CURRENT_USER {
        let full = format!(r"{KEY_CLIENTS_MAIL}\{client_name}");
        if let Some(full_c) = to_cstr(&full) {
            rc = RegOpenKeyExA(
                HKEY_LOCAL_MACHINE,
                full_c.as_ptr(),
                0,
                KEY_READ,
                &mut h_client,
            );
        }
    }
    RegCloseKey(h_mail);
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    // Extended MAPI (fSimpleMapi == 0) reads DLLPathEx only (retail 0x3754..0x3790).
    let dll_path = reg_query_string(h_client, Some("DLLPathEx"), true);
    RegCloseKey(h_client);
    dll_path
}

/// Corroborated against retail `GetProxyDllEx` (`0x4824`) + `GetMapiDll` (`0x3850`)
/// for Extended MAPI (`fSimpleMapi == 0`).
unsafe fn resolve_provider_target(backend: &dyn ProviderBackend) -> Option<ProviderTarget> {
    // 1. Inside OUTLOOK.EXE, prefer already-loaded OMI / MSMAPI DLLs (retail 0x4aac..0x4b0a).
    if backend.is_outlook_process() {
        for name in ["omi9.dll", "omint.dll", "msmapi32.dll"] {
            if backend.get_loaded_module(name).is_some() {
                return Some(ProviderTarget::OutlookLoaded(name.to_string()));
            }
        }
    }

    let forced_client = always_needs_msmapi(backend);

    // 2. When not overridden by MSMapiApps, check direct HKLM\Software\Clients\Mail\DLLPathEx
    //    if the referenced file exists (retail 0x3886..0x3966).
    if forced_client.is_none() {
        if let Some(mail_sub) = to_cstr(KEY_CLIENTS_MAIL) {
            let mut hkey: HANDLE = ptr::null_mut();
            if RegOpenKeyExA(
                HKEY_LOCAL_MACHINE,
                mail_sub.as_ptr(),
                0,
                KEY_READ,
                &mut hkey,
            ) == err::ERROR_SUCCESS
            {
                let direct = reg_query_string(hkey, Some("DLLPathEx"), true);
                RegCloseKey(hkey);
                if let Some(path) = direct {
                    if !is_forbidden_path(&path) && find_guest_file(&path).is_some() {
                        return Some(ProviderTarget::RegistryPath(path));
                    }
                }
            }
        }
    }

    // 3. HKCU\Software\Clients\Mail -> client subkey (with HKLM client fallback).
    if let Some(path) = f_get_mapi_dll(HKEY_CURRENT_USER, forced_client.as_deref()) {
        if !is_forbidden_path(&path) {
            return Some(ProviderTarget::RegistryPath(path));
        }
        return None;
    }

    // 4. HKLM\Software\Clients\Mail -> client subkey.
    if let Some(path) = f_get_mapi_dll(HKEY_LOCAL_MACHINE, forced_client.as_deref()) {
        if !is_forbidden_path(&path) {
            return Some(ProviderTarget::RegistryPath(path));
        }
        return None;
    }

    // 5. Fallback to mapi32x.dll only when mapisvc.inf exists or MSMapiApps matched
    //    (retail 0x399e..0x39b7 + 0x4bf1..0x4c9d).
    if forced_client.is_some() || find_guest_file("mapisvc.inf").is_some() {
        if let Some(backup_path) = find_guest_file("mapi32x.dll") {
            return Some(ProviderTarget::LegacyBackup(backup_path));
        }
    }
    None
}

unsafe fn pin_guest_provider(path: &str) -> Option<Arc<FileObj>> {
    use std::os::unix::fs::FileExt;
    let resolved = crate::kernel32::file::guest_dos_target(crate::path::absolute(path));
    if is_forbidden_path(&resolved) || crate::path::device_name(&resolved).is_some()
        || crate::path::is_unc_path(&resolved) || crate::path::to_host(&resolved).is_none()
    {
        return None;
    }
    let cpath = to_cstr(path)?;
    let h = CreateFileA(
        cpath.as_ptr(),
        0x8000_0000, // GENERIC_READ
        1,           // FILE_SHARE_READ
        ptr::null_mut(),
        3,    // OPEN_EXISTING
        0x80, // FILE_ATTRIBUTE_NORMAL
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let file = get_file(h);
    CloseHandle(h);
    let file = file?;
    let meta = file.file().metadata().ok()?;
    if !meta.is_file() || !(1..=MAX_PE_INSPECT_BYTES as u64).contains(&meta.len()) {
        return None;
    }
    let mut buf = vec![0u8; meta.len() as usize];
    file.file().read_exact_at(&mut buf, 0).ok()?;
    verify_provider_pe_bytes(&buf).then_some(file)
}

/// Static PE32+ AMD64 verification for candidate guest MAPI provider modules.
/// Rejects non-x64 images, malformed export directories, and MAPI stub copies
/// (`FixMAPI` + `GetOutlookVersion`) that would recurse back into `mapi32`.
fn verify_provider_pe_bytes(bytes: &[u8]) -> bool {
    let Ok(pe) = pe_image::Pe::parse(bytes) else {
        return false;
    };
    let dir = pe.headers.dir(0);
    if pe.headers.machine != IMAGE_FILE_MACHINE_AMD64
        || !(1..=MAX_PE_SECTIONS).contains(&pe.sections.len())
        || dir.size < 40
        || dir
            .rva
            .checked_add(dir.size)
            .is_none_or(|end| end > pe.headers.size_of_image)
    {
        return false;
    }
    let span = |rva: u32, len: u32| -> Option<&[u8]> {
        let section = pe.section_for_rva(rva)?;
        let end = rva.checked_add(len)?;
        let sec_end = section
            .rva
            .checked_add(section.raw_size.min(section.mem_size()))?;
        if end > sec_end || end > pe.headers.size_of_image {
            return None;
        }
        pe.bytes_at(rva, len as usize).ok()
    };
    if span(dir.rva, dir.size).is_none() {
        return false;
    }
    let Some(n_funcs) = pe.u32_at(dir.rva + 20).ok() else {
        return false;
    };
    let Some(n_names) = pe.u32_at(dir.rva + 24).ok() else {
        return false;
    };
    if !(1..=MAX_PE_EXPORTS).contains(&n_funcs) || n_names > MAX_PE_EXPORTS {
        return false;
    }
    let (Ok(functions), Ok(names), Ok(ordinals)) = (
        pe.u32_at(dir.rva + 28),
        pe.u32_at(dir.rva + 32),
        pe.u32_at(dir.rva + 36),
    ) else {
        return false;
    };
    if span(functions, n_funcs.saturating_mul(4)).is_none()
        || (n_names != 0
            && (span(names, n_names * 4).is_none() || span(ordinals, n_names * 2).is_none()))
    {
        return false;
    }
    let mut has_fix_mapi = false;
    let mut has_outlook_ver = false;
    // A DLL exporting only #8 has an address table but no name tables.
    // Resolve the requested slot independently at dispatch, including module
    // ownership, so a different executable export cannot authorize a forwarder.
    let has_exec_export = (0..n_funcs).any(|i| {
        pe.u32_at(functions + i * 4).is_ok_and(|rva| {
            rva != 0
                && !(dir.rva..dir.rva + dir.size).contains(&rva)
                && span(rva, 1).is_some()
                && pe.section_for_rva(rva).is_some_and(|sec| sec.is_exec())
        })
    });
    for i in 0..n_names {
        let Ok(ord_idx) = pe.u16_at(ordinals + i * 2) else {
            return false;
        };
        let ord_idx = ord_idx as u32;
        if ord_idx >= n_funcs {
            return false;
        }
        let Ok(name_rva) = pe.u32_at(names + i * 4) else {
            return false;
        };
        let Some(name_off) = pe.rva_to_offset(name_rva) else {
            return false;
        };
        let Some(tail) = bytes.get(name_off..) else {
            return false;
        };
        let Some(name_len) = tail.iter().take(256).position(|&b| b == 0) else {
            return false;
        };
        let Some(name_bytes) = span(name_rva, name_len as u32 + 1) else {
            return false;
        };
        let name = &name_bytes[..name_len];
        if name == b"FixMAPI" {
            has_fix_mapi = true;
        } else if name == b"GetOutlookVersion" {
            has_outlook_ver = true;
        }
    }
    has_exec_export && !(has_fix_mapi && has_outlook_ver)
}

unsafe fn acquire_provider(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
) -> Option<Arc<LoadedProvider>> {
    let target = resolve_provider_target(backend);

    // Phase 1: check cached provider under lock; never unload while in-flight
    // (Arc::strong_count > 1 matches retail g_cRefForEMapi > 0).
    let stale_to_drop = {
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = slot.as_ref() {
            if Arc::strong_count(existing) > 1 {
                return backend
                    .is_module_live(existing.hmod)
                    .then(|| Arc::clone(existing));
            }
            if target.as_ref() == Some(&existing.target) && backend.is_module_live(existing.hmod) {
                return Some(Arc::clone(existing));
            }
            slot.take()
        } else {
            None
        }
    };
    drop(stale_to_drop);

    let target = target?;

    // Phase 2: verify PE on disk (when loading from filesystem) and load outside lock.
    let (load_path, system32_fallback, pin) = match &target {
        ProviderTarget::OutlookLoaded(name) => (name.clone(), false, None),
        ProviderTarget::RegistryPath(path) => {
            if is_forbidden_path(path) {
                return None;
            }
            let disk_path = find_guest_file(path)?;
            let pin = pin_guest_provider(&disk_path)?;
            (disk_path, false, Some(pin))
        }
        ProviderTarget::LegacyBackup(path) => {
            if is_forbidden_path(path) {
                return None;
            }
            (path.clone(), true, Some(pin_guest_provider(path)?))
        }
    };

    let hmod = backend.load_module(&load_path, system32_fallback, pin.as_deref())?;
    drop(pin);
    let fresh = Arc::new(LoadedProvider {
        hmod,
        target,
        release: backend.release_fn(),
    });

    // Phase 3: install in cache; drop any superseded/redundant Arc outside lock.
    let (chosen, extra_to_drop) = {
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = slot.as_ref() {
            if (Arc::strong_count(existing) > 1 || existing.target == fresh.target)
                && backend.is_module_live(existing.hmod)
            {
                (Arc::clone(existing), Some(fresh))
            } else {
                let replaced = slot.replace(Arc::clone(&fresh));
                (fresh, replaced)
            }
        } else {
            *slot = Some(Arc::clone(&fresh));
            (fresh, None)
        }
    };
    drop(extra_to_drop);
    Some(chosen)
}

unsafe fn resolve_and_revalidate(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
    export_name: ProcName<'_>,
) -> Option<(Arc<LoadedProvider>, usize)> {
    let provider = acquire_provider(cache, backend)?;
    let proc = backend.get_proc(provider.hmod, export_name)?;
    if !backend.is_valid_proc(provider.hmod, proc) {
        return None;
    }
    Some((provider, proc))
}

unsafe fn hr_get_omi_providers_flags_impl(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
    dw_flags: usize,
    lpdw_flags: *mut u32,
) -> HRESULT {
    let Some((_provider, proc)) =
        resolve_and_revalidate(cache, backend, ProcName::Name("HrGetOmiProvidersFlags"))
    else {
        return E_FAIL;
    };
    if !lpdw_flags.is_null() && !writable(lpdw_flags as usize, size_of::<u32>()) {
        return E_INVALIDARG;
    }
    // Revalidate immediately before dispatch outside all locks.
    if !backend.is_valid_proc(_provider.hmod, proc) {
        return E_FAIL;
    }
    crate::call_guest8(
        proc,
        dw_flags as u64,
        lpdw_flags as usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn hr_set_omi_providers_flags_invalid_impl(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
    dw_flags: usize,
) -> HRESULT {
    let Some((_provider, proc)) =
        resolve_and_revalidate(cache, backend, ProcName::Name("HrSetOmiProvidersFlagsInvalid"))
    else {
        return E_FAIL;
    };
    if !backend.is_valid_proc(_provider.hmod, proc) {
        return E_FAIL;
    }
    crate::call_guest8(proc, dw_flags as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
}

#[allow(clippy::too_many_arguments)]
unsafe fn pr_provider_init_impl(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
    h_instance: HMODULE,
    lp_malloc: LPVOID,
    lp_allocate_buffer: LPVOID,
    lp_allocate_more: LPVOID,
    lp_free_buffer: LPVOID,
    ul_flags: ULONG,
    ul_mapi_ver: ULONG,
    lpul_provider_ver: *mut ULONG,
    lpp_provider: *mut LPVOID,
) -> HRESULT {
    let Some((_provider, proc)) =
        resolve_and_revalidate(cache, backend, ProcName::Name("PRProviderInit"))
    else {
        return E_FAIL;
    };
    if (!lpul_provider_ver.is_null() && !writable(lpul_provider_ver as usize, size_of::<ULONG>()))
        || (!lpp_provider.is_null() && !writable(lpp_provider as usize, size_of::<LPVOID>()))
    {
        return E_INVALIDARG;
    }
    if !backend.is_valid_proc(_provider.hmod, proc) {
        return E_FAIL;
    }
    // Retail PRProviderInit (0x5d48..0x5d94) forwards slots 0..4, 7..8 as 64-bit
    // and slots 5..6 (ulFlags, ulMAPIVer) as 32-bit values.
    let args = [
        h_instance as usize as u64,
        lp_malloc as usize as u64,
        lp_allocate_buffer as usize as u64,
        lp_allocate_more as usize as u64,
        lp_free_buffer as usize as u64,
        ul_flags as u64,
        ul_mapi_ver as u64,
        lpul_provider_ver as usize as u64,
        lpp_provider as usize as u64,
    ];
    match crate::call_guest9(proc, args) {
        Some(ret) => ret as HRESULT,
        None => E_FAIL,
    }
}

// Retail 1.0.2536.0: RVAs 0x55d0, 0x5df0 and 0x6d50 call GetProxyDllEx
// and retain an Extended MAPI reference until the unlocked call returns.
// The provider owns all argument buffers, including the opaque #8 arguments.
unsafe fn forward_extended(
    cache: &Mutex<Option<Arc<LoadedProvider>>>,
    backend: &dyn ProviderBackend,
    export: ProcName<'_>,
    [a, b, c, d, e]: [u64; 5],
) -> HRESULT {
    let Some((_provider, proc)) = resolve_and_revalidate(cache, backend, export) else {
        return E_FAIL;
    };
    crate::call_guest8(proc, a, b, c, d, e, 0, 0, 0) as HRESULT
}

pub(crate) unsafe extern "win64" fn ordinal8(a: u64, b: u64, c: u32, d: u64) -> HRESULT {
    forward_extended(
        &PROVIDER_CACHE,
        &RuntimeBackend,
        ProcName::Ordinal(8),
        [a, b, c.into(), d, 0],
    )
}

pub(crate) unsafe extern "win64" fn launch_wizard(
    owner: crate::types::HWND,
    flags: u32,
    services: LPVOID,
    capacity: u32,
    profile: LPVOID,
) -> HRESULT {
    forward_extended(
        &PROVIDER_CACHE,
        &RuntimeBackend,
        ProcName::Name("LaunchWizard"),
        [owner as u64, flags.into(), services as u64, capacity.into(), profile as u64],
    )
}

pub(crate) unsafe extern "win64" fn install_filter_hook(flags: u32) {
    // The wrapper discards the provider's return register.
    forward_extended(
        &PROVIDER_CACHE,
        &RuntimeBackend,
        ProcName::Name("InstallFilterHook"),
        [flags.into(), 0, 0, 0, 0],
    );
}

/// Extended MAPI stub forwarder for `HrGetOmiProvidersFlags` (ord 246 / 247).
#[allow(non_snake_case)]
pub(crate) unsafe extern "win64" fn HrGetOmiProvidersFlags(
    dw_flags: usize,
    lpdw_flags: *mut u32,
) -> HRESULT {
    hr_get_omi_providers_flags_impl(&PROVIDER_CACHE, &RuntimeBackend, dw_flags, lpdw_flags)
}

/// Extended MAPI stub forwarder for `HrSetOmiProvidersFlagsInvalid` (ord 248 / 249).
#[allow(non_snake_case)]
pub(crate) unsafe extern "win64" fn HrSetOmiProvidersFlagsInvalid(dw_flags: usize) -> HRESULT {
    hr_set_omi_providers_flags_invalid_impl(&PROVIDER_CACHE, &RuntimeBackend, dw_flags)
}

/// Extended MAPI stub forwarder for `PRProviderInit` (ord 24).
#[allow(non_snake_case, clippy::too_many_arguments)]
pub(crate) unsafe extern "win64" fn PRProviderInit(
    h_instance: HMODULE,
    lp_malloc: LPVOID,
    lp_allocate_buffer: LPVOID,
    lp_allocate_more: LPVOID,
    lp_free_buffer: LPVOID,
    ul_flags: ULONG,
    ul_mapi_ver: ULONG,
    lpul_provider_ver: *mut ULONG,
    lpp_provider: *mut LPVOID,
) -> HRESULT {
    pr_provider_init_impl(
        &PROVIDER_CACHE,
        &RuntimeBackend,
        h_instance,
        lp_malloc,
        lp_allocate_buffer,
        lp_allocate_more,
        lp_free_buffer,
        ul_flags,
        ul_mapi_ver,
        lpul_provider_ver,
        lpp_provider,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExA, RegDeleteTreeA, RegDeleteValueA, RegSetValueExA};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::process::SetEnvironmentVariableA;
    use crate::types::{FALSE, S_OK};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    fn build_synthetic_pe(pe32_plus: bool, exports: &[&str]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x600];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        let machine: u16 = if pe32_plus { 0x8664 } else { 0x014C };
        let opt_size: u16 = if pe32_plus { 0xF0 } else { 0xE0 };
        buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        buf[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        buf[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
        buf[0x96..0x98].copy_from_slice(&0x2022u16.to_le_bytes());

        let opt = 0x98usize;
        let magic: u16 = if pe32_plus { 0x020B } else { 0x010B };
        buf[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        buf[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        buf[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
        let (num_dirs_rel, data_dir_rel) = if pe32_plus { (108, 112) } else { (92, 96) };
        buf[opt + num_dirs_rel..opt + num_dirs_rel + 4].copy_from_slice(&16u32.to_le_bytes());
        if !exports.is_empty() {
            buf[opt + data_dir_rel..opt + data_dir_rel + 4]
                .copy_from_slice(&0x1000u32.to_le_bytes());
            buf[opt + data_dir_rel + 4..opt + data_dir_rel + 8]
                .copy_from_slice(&0x180u32.to_le_bytes());
        }

        let sh = opt + opt_size as usize;
        buf[sh..sh + 6].copy_from_slice(b".text\0");
        buf[sh + 8..sh + 12].copy_from_slice(&0x300u32.to_le_bytes());
        buf[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[sh + 16..sh + 20].copy_from_slice(&0x400u32.to_le_bytes());
        buf[sh + 20..sh + 24].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sh + 36..sh + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());

        if !exports.is_empty() {
            let exp = 0x200usize;
            let count = exports.len() as u32;
            buf[exp + 20..exp + 24].copy_from_slice(&count.to_le_bytes());
            buf[exp + 24..exp + 28].copy_from_slice(&count.to_le_bytes());
            buf[exp + 28..exp + 32].copy_from_slice(&0x1100u32.to_le_bytes());
            buf[exp + 32..exp + 36].copy_from_slice(&0x1028u32.to_le_bytes());
            buf[exp + 36..exp + 40].copy_from_slice(&0x1140u32.to_le_bytes());
            let mut str_off = exp + 40 + exports.len() * 4;
            for (i, name) in exports.iter().enumerate() {
                buf[0x300 + i * 4..0x304 + i * 4].copy_from_slice(&0x1200u32.to_le_bytes());
                buf[0x340 + i * 2..0x342 + i * 2].copy_from_slice(&(i as u16).to_le_bytes());
                let rva = 0x1000u32 + (str_off - exp) as u32;
                let slot = exp + 40 + i * 4;
                buf[slot..slot + 4].copy_from_slice(&rva.to_le_bytes());
                let raw = name.as_bytes();
                buf[str_off..str_off + raw.len()].copy_from_slice(raw);
                buf[str_off + raw.len()] = 0;
                str_off += raw.len() + 1;
            }
            buf[0x400] = 0xC3;
        }
        buf
    }

    unsafe fn set_reg_str(root: HANDLE, subkey: &str, value_name: Option<&str>, ty: u32, val: &str) {
        let sub_c = to_cstr(subkey).unwrap();
        let mut hkey: HANDLE = ptr::null_mut();
        let rc = RegCreateKeyExA(
            root,
            sub_c.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            KEY_ALL_ACCESS,
            ptr::null_mut(),
            &mut hkey,
            ptr::null_mut(),
        );
        assert_eq!(rc, err::ERROR_SUCCESS, "RegCreateKeyExA({subkey}) failed");
        let name_c = value_name.and_then(to_cstr);
        let mut bytes = val.as_bytes().to_vec();
        bytes.push(0);
        let rc2 = RegSetValueExA(
            hkey,
            name_c.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            0,
            ty,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        RegCloseKey(hkey);
        assert_eq!(rc2, err::ERROR_SUCCESS, "RegSetValueExA failed");
    }

    unsafe fn del_reg_value(root: HANDLE, subkey: &str, value_name: Option<&str>) {
        let Some(sub_c) = to_cstr(subkey) else { return };
        let mut hkey: HANDLE = ptr::null_mut();
        if RegOpenKeyExA(root, sub_c.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey) == err::ERROR_SUCCESS {
            let name_c = value_name.and_then(to_cstr);
            let _ = RegDeleteValueA(hkey, name_c.as_ref().map_or(ptr::null(), |v| v.as_ptr()));
            RegCloseKey(hkey);
        }
    }

    struct MailRegistryGuard;

    impl MailRegistryGuard {
        unsafe fn new() -> Self {
            Self::clean();
            Self
        }

        unsafe fn clean() {
            for (root, key) in [
                (HKEY_CURRENT_USER, KEY_CLIENTS_MAIL),
                (HKEY_LOCAL_MACHINE, KEY_CLIENTS_MAIL),
                (HKEY_LOCAL_MACHINE, KEY_MSMAPI_APPS),
            ] {
                if let Some(c) = to_cstr(key) {
                    let _ = RegDeleteTreeA(root, c.as_ptr());
                }
            }
            let _ = SetEnvironmentVariableA(b"OMI196_TEST_DIR\0".as_ptr(), ptr::null());
        }
    }

    impl Drop for MailRegistryGuard {
        fn drop(&mut self) {
            unsafe {
                Self::clean();
            }
        }
    }

    static TEST_FREES: AtomicU32 = AtomicU32::new(0);
    static TEST_LAST_FREED: AtomicUsize = AtomicUsize::new(0);
    static TEST_INVALID_ARG: AtomicU32 = AtomicU32::new(0);
    static TEST_PROVIDER_A_FLAGS: AtomicU32 = AtomicU32::new(0x0011_2200);
    static TEST_PROVIDER_B_FLAGS: AtomicU32 = AtomicU32::new(0x0033_4400);
    static TEST_REENTER_ACTIVE: AtomicBool = AtomicBool::new(false);
    static TEST_REENTER_SEEN_B: AtomicBool = AtomicBool::new(false);
    static TEST_REENTER_CACHE_PTR: AtomicUsize = AtomicUsize::new(0);
    static TEST_REENTER_BACKEND_PTR: AtomicUsize = AtomicUsize::new(0);
    static TEST_REENTER_SWAP_PATH: Mutex<String> = Mutex::new(String::new());

    fn test_free_library(hmod: usize) {
        TEST_FREES.fetch_add(1, Ordering::SeqCst);
        TEST_LAST_FREED.store(hmod, Ordering::SeqCst);
    }

    unsafe extern "win64" fn mock_a_get_flags(
        arg0: u64,
        arg1: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let out = arg1 as usize as *mut u32;
        if out.is_null() {
            return E_INVALIDARG as u32 as u64;
        }
        if TEST_REENTER_ACTIVE.swap(false, Ordering::SeqCst) {
            let swap_path = TEST_REENTER_SWAP_PATH.lock().unwrap().clone();
            set_reg_str(
                HKEY_LOCAL_MACHINE,
                KEY_CLIENTS_MAIL,
                Some("DLLPathEx"),
                REG_SZ,
                &swap_path,
            );
            let cache = &*(TEST_REENTER_CACHE_PTR.load(Ordering::SeqCst)
                as *const Mutex<Option<Arc<LoadedProvider>>>);
            let backend = &*(TEST_REENTER_BACKEND_PTR.load(Ordering::SeqCst) as *const TestBackend);
            // Nested call while outer Arc is in-flight must stay on provider A.
            let nested = hr_set_omi_providers_flags_invalid_impl(cache, backend, 0xCAFE);
            assert_eq!(nested, S_OK);
        }
        let val = TEST_PROVIDER_A_FLAGS.load(Ordering::SeqCst) | (arg0 as u32);
        ptr::write_unaligned(out, val);
        S_OK as u32 as u64
    }

    unsafe extern "win64" fn mock_a_set_invalid(
        arg0: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        TEST_INVALID_ARG.store(arg0 as u32, Ordering::SeqCst);
        TEST_PROVIDER_A_FLAGS.fetch_or(0x8000_0000, Ordering::SeqCst);
        S_OK as u32 as u64
    }

    unsafe extern "win64" fn mock_b_get_flags(
        arg0: u64,
        arg1: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let out = arg1 as usize as *mut u32;
        if out.is_null() {
            return E_INVALIDARG as u32 as u64;
        }
        let val = TEST_PROVIDER_B_FLAGS.load(Ordering::SeqCst) | (arg0 as u32);
        ptr::write_unaligned(out, val);
        S_OK as u32 as u64
    }

    unsafe extern "win64" fn mock_b_set_invalid(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        TEST_REENTER_SEEN_B.store(true, Ordering::SeqCst);
        S_OK as u32 as u64
    }

    unsafe extern "win64" fn mock_pr_provider_init(
        h_instance: u64,
        lp_malloc: u64,
        lp_alloc: u64,
        lp_more: u64,
        lp_free: u64,
        ul_flags: u64,
        ul_mapi_ver: u64,
        lpul_ver: u64,
        lpp_prov: u64,
    ) -> u64 {
        let ver_ptr = lpul_ver as usize as *mut u32;
        let prov_ptr = lpp_prov as usize as *mut usize;
        if ver_ptr.is_null() || prov_ptr.is_null() {
            return E_INVALIDARG as u32 as u64;
        }
        ptr::write_unaligned(ver_ptr, (ul_mapi_ver as u32) ^ 0x0010_0001);
        let folded = (h_instance ^ lp_malloc ^ lp_alloc ^ lp_more ^ lp_free ^ ul_flags) as usize;
        ptr::write_unaligned(prov_ptr, folded);
        S_OK as u32 as u64
    }

    struct TestBackend {
        outlook: AtomicBool,
        procs_valid: AtomicBool,
        loads: AtomicU32,
        loaded_names: Mutex<HashMap<String, usize>>,
        path_to_hmod: Mutex<HashMap<String, usize>>,
        exports: Mutex<HashMap<(usize, String), usize>>,
        dead_hmods: Mutex<Vec<usize>>,
    }

    impl TestBackend {
        fn new() -> Self {
            Self {
                outlook: AtomicBool::new(false),
                procs_valid: AtomicBool::new(true),
                loads: AtomicU32::new(0),
                loaded_names: Mutex::new(HashMap::new()),
                path_to_hmod: Mutex::new(HashMap::new()),
                exports: Mutex::new(HashMap::new()),
                dead_hmods: Mutex::new(Vec::new()),
            }
        }

        fn register_dll(&self, path: &str, hmod: usize, funcs: &[(&str, usize)]) {
            self.path_to_hmod
                .lock()
                .unwrap()
                .insert(path.to_ascii_lowercase(), hmod);
            let mut ex = self.exports.lock().unwrap();
            for &(name, addr) in funcs {
                ex.insert((hmod, name.to_string()), addr);
            }
        }
    }

    impl ProviderBackend for TestBackend {
        fn is_outlook_process(&self) -> bool {
            self.outlook.load(Ordering::SeqCst)
        }

        fn get_loaded_module(&self, name: &str) -> Option<usize> {
            self.loaded_names
                .lock()
                .unwrap()
                .get(&name.to_ascii_lowercase())
                .copied()
        }

        fn load_module(&self, path: &str, _system32_fallback: bool, pin: Option<&FileObj>) -> Option<usize> {
            if let Some(file) = pin {
                assert!(file.file().metadata().unwrap().is_file());
            }
            let key = path.to_ascii_lowercase();
            let hmod = self
                .path_to_hmod
                .lock()
                .unwrap()
                .get(&key)
                .copied()
                .or_else(|| self.loaded_names.lock().unwrap().get(&key).copied())?;
            self.loads.fetch_add(1, Ordering::SeqCst);
            Some(hmod)
        }

        fn release_fn(&self) -> fn(usize) {
            test_free_library
        }

        fn is_module_live(&self, hmod: usize) -> bool {
            hmod != 0 && !self.dead_hmods.lock().unwrap().contains(&hmod)
        }

        fn get_proc(&self, hmod: usize, proc_name: ProcName<'_>) -> Option<usize> {
            self.exports
                .lock()
                .unwrap()
                .get(&(hmod, proc_name.to_string()))
                .copied()
        }

        fn is_valid_proc(&self, hmod: usize, addr: usize) -> bool {
            addr != 0 && self.is_module_live(hmod) && self.procs_valid.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn exports_wired_in_mapi32_and_mapistub() {
        let expected = [
            (8u16, "#8"),
            (24u16, "PRProviderInit"),
            (25, "LAUNCHWIZARD"),
            (26, "LaunchWizard@20"),
            (51, "InstallFilterHook@4"),
            (246u16, "HrGetOmiProvidersFlags"),
            (247u16, "HrGetOmiProvidersFlags@8"),
            (248u16, "HrSetOmiProvidersFlagsInvalid"),
            (249u16, "HrSetOmiProvidersFlagsInvalid@4"),
        ];
        for (ord, sym) in expected {
            assert!(
                super::super::ORDINALS.contains(&(ord, sym)),
                "missing ordinal ({ord}, {sym})"
            );
            let entry = crate::lookup_ordinal("mapi32.dll", ord).expect("missing MAPI ordinal");
            assert_eq!(crate::lookup_ordinal("mapistub.dll", ord), Some(entry));
            for dll in ["mapi32.dll", "mapistub.dll"] {
                let named = (!sym.starts_with('#')).then_some(entry);
                assert_eq!(crate::lookup(dll, sym), named, "{dll}!{sym}");
            }
        }
    }

    #[test]
    fn pe_and_path_verification_guards() {
        assert!(is_forbidden_path(r"\\server\share\provider.dll"));
        assert!(is_forbidden_path("//server/share/provider.dll"));
        assert!(is_forbidden_path(r"C:\Windows\System32\mapi32.dll"));
        assert!(is_forbidden_path(r"C:\Windows\System32\MAPIStub.dll"));
        assert!(is_forbidden_path(""));
        assert!(!is_forbidden_path(r"C:\Providers\omi_prov.dll"));

        let valid_x64 = build_synthetic_pe(true, &["HrGetOmiProvidersFlags", "PRProviderInit"]);
        assert!(verify_provider_pe_bytes(&valid_x64));

        let invalid_x86 = build_synthetic_pe(false, &["HrGetOmiProvidersFlags"]);
        assert!(!verify_provider_pe_bytes(&invalid_x86));

        let stub_pe = build_synthetic_pe(true, &["FixMAPI", "GetOutlookVersion"]);
        assert!(!verify_provider_pe_bytes(&stub_pe));

        let no_exports = build_synthetic_pe(true, &[]);
        assert!(!verify_provider_pe_bytes(&no_exports));

        let mut anonymous = build_synthetic_pe(true, &["unused"]);
        anonymous[0x210..0x214].copy_from_slice(&8u32.to_le_bytes());
        anonymous[0x218..0x21c].fill(0);
        anonymous[0x220..0x228].fill(0);
        assert!(verify_provider_pe_bytes(&anonymous));
        for invalid in [0u32, 0x1028, u32::MAX] {
            anonymous[0x300..0x304].copy_from_slice(&invalid.to_le_bytes());
            assert!(!verify_provider_pe_bytes(&anonymous));
        }

        let mut corrupt = valid_x64.clone();
        corrupt[0x218..0x21C].fill(0xFF);
        assert!(!verify_provider_pe_bytes(&corrupt));
    }

    #[test]
    fn provider_resolution_caching_reentrancy_and_guards() {
        unsafe {
            let _reg = MailRegistryGuard::new();
            let mount = crate::path::tests::temp_mount(r"C:\Omi196Test");
            let prov_a_win = r"C:\Omi196Test\prov_a.dll";
            let prov_b_win = r"C:\Omi196Test\prov_b.dll";
            let prov_pe = build_synthetic_pe(
                true,
                &[
                    "HrGetOmiProvidersFlags",
                    "HrSetOmiProvidersFlagsInvalid",
                    "PRProviderInit",
                ],
            );
            std::fs::write(mount.root.join("prov_a.dll"), &prov_pe).unwrap();
            std::fs::write(mount.root.join("prov_b.dll"), &prov_pe).unwrap();

            TEST_FREES.store(0, Ordering::SeqCst);
            TEST_LAST_FREED.store(0, Ordering::SeqCst);
            TEST_INVALID_ARG.store(0, Ordering::SeqCst);
            TEST_PROVIDER_A_FLAGS.store(0x0011_2200, Ordering::SeqCst);
            TEST_PROVIDER_B_FLAGS.store(0x0033_4400, Ordering::SeqCst);
            TEST_REENTER_ACTIVE.store(false, Ordering::SeqCst);
            TEST_REENTER_SEEN_B.store(false, Ordering::SeqCst);

            let cache: Mutex<Option<Arc<LoadedProvider>>> = Mutex::new(None);
            let backend = TestBackend::new();
            backend.register_dll(
                prov_a_win,
                0xA000_1000,
                &[
                    ("HrGetOmiProvidersFlags", mock_a_get_flags as *const () as usize),
                    ("#8", mock_a_get_flags as *const () as usize),
                    (
                        "HrSetOmiProvidersFlagsInvalid",
                        mock_a_set_invalid as *const () as usize,
                    ),
                    ("PRProviderInit", mock_pr_provider_init as *const () as usize),
                ],
            );
            backend.register_dll(
                prov_b_win,
                0xB000_2000,
                &[
                    ("HrGetOmiProvidersFlags", mock_b_get_flags as *const () as usize),
                    (
                        "HrSetOmiProvidersFlagsInvalid",
                        mock_b_set_invalid as *const () as usize,
                    ),
                    ("PRProviderInit", mock_pr_provider_init as *const () as usize),
                ],
            );

            // 1. Unconfigured -> E_FAIL on all three.
            let mut flags_out = 0u32;
            assert_eq!(
                forward_extended(&cache, &backend, ProcName::Ordinal(8), [0; 5]),
                E_FAIL
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x05, &mut flags_out),
                E_FAIL
            );
            assert_eq!(
                hr_set_omi_providers_flags_invalid_impl(&cache, &backend, 1),
                E_FAIL
            );
            assert_eq!(
                pr_provider_init_impl(
                    &cache,
                    &backend,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                E_FAIL
            );

            // 2. Direct HKLM\Software\Clients\Mail DLLPathEx -> loads prov_a once and caches.
            set_reg_str(
                HKEY_LOCAL_MACHINE,
                KEY_CLIENTS_MAIL,
                Some("DLLPathEx"),
                REG_SZ,
                prov_a_win,
            );

            // Unaligned output buffer test for HrGetOmiProvidersFlags.
            let mut unaligned_flags = [0xAAu8; 8];
            let unaligned_ptr = unaligned_flags.as_mut_ptr().add(1).cast::<u32>();
            let args = [0x19, unaligned_ptr as u64, 0, 0, 0];
            assert_eq!(forward_extended(&cache, &backend, ProcName::Ordinal(8), args), S_OK);
            assert_eq!(ptr::read_unaligned(unaligned_ptr), 0x0011_2219);
            assert_eq!(
                forward_extended(&cache, &backend, ProcName::Name("LaunchWizard"), args),
                E_FAIL
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x5A, unaligned_ptr),
                S_OK
            );
            assert_eq!(ptr::read_unaligned(unaligned_ptr), 0x0011_225A);
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);

            // Cached hit on HrSetOmiProvidersFlagsInvalid -> no extra load.
            assert_eq!(
                hr_set_omi_providers_flags_invalid_impl(&cache, &backend, 0x1234),
                S_OK
            );
            assert_eq!(backend.loads.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_INVALID_ARG.load(Ordering::SeqCst), 0x1234);

            // Re-read sees invalidated flag bit 0x8000_0000.
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x01, unaligned_ptr),
                S_OK
            );
            assert_eq!(ptr::read_unaligned(unaligned_ptr), 0x8011_2201);

            // 3. PRProviderInit with all 9 Win64 arguments + unaligned out-pointers.
            let mut unaligned_ver = [0u8; 8];
            let mut unaligned_prov = [0u8; 16];
            let ver_ptr = unaligned_ver.as_mut_ptr().add(3).cast::<u32>();
            let prov_ptr = unaligned_prov.as_mut_ptr().add(5).cast::<LPVOID>();
            assert_eq!(
                pr_provider_init_impl(
                    &cache,
                    &backend,
                    0x1111usize as HMODULE,
                    0x2222usize as LPVOID,
                    0x3333usize as LPVOID,
                    0x4444usize as LPVOID,
                    0x5555usize as LPVOID,
                    0x6666,
                    0x0001_0010,
                    ver_ptr,
                    prov_ptr,
                ),
                S_OK
            );
            assert_eq!(ptr::read_unaligned(ver_ptr), 0x0001_0010 ^ 0x0010_0001);
            assert_eq!(
                ptr::read_unaligned(prov_ptr) as usize,
                0x1111 ^ 0x2222 ^ 0x3333 ^ 0x4444 ^ 0x5555 ^ 0x6666
            );

            // 4. Guard-page 0x4000 rejection on out-pointers.
            let region = VirtualAlloc(
                ptr::null_mut(),
                GUARD_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(GUARD_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(guard.cast::<c_void>(), GUARD_STRIDE, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 1, guard.cast::<u32>()),
                E_INVALIDARG
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 1, guard.sub(2).cast::<u32>()),
                E_INVALIDARG
            );
            assert_eq!(
                pr_provider_init_impl(
                    &cache,
                    &backend,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    guard.sub(2).cast::<u32>(),
                    prov_ptr,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                pr_provider_init_impl(
                    &cache,
                    &backend,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    0,
                    ver_ptr,
                    guard.sub(4).cast::<LPVOID>(),
                ),
                E_INVALIDARG
            );
            assert_ne!(VirtualFree(region.cast::<c_void>(), 0, MEM_RELEASE), FALSE);

            // 5. Re-entrancy while Arc is in-flight: registry changes mid-call, nested call stays on A,
            //    and the next outer call frees A and loads B.
            *TEST_REENTER_SWAP_PATH.lock().unwrap() = prov_b_win.to_string();
            TEST_REENTER_CACHE_PTR.store(&cache as *const _ as usize, Ordering::SeqCst);
            TEST_REENTER_BACKEND_PTR.store(&backend as *const _ as usize, Ordering::SeqCst);
            TEST_REENTER_ACTIVE.store(true, Ordering::SeqCst);
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x02, &mut flags_out),
                S_OK
            );
            assert!(!TEST_REENTER_SEEN_B.load(Ordering::SeqCst));
            assert_eq!(TEST_INVALID_ARG.load(Ordering::SeqCst), 0xCAFE);
            assert_eq!(TEST_FREES.load(Ordering::SeqCst), 0);

            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x07, &mut flags_out),
                S_OK
            );
            assert_eq!(flags_out, 0x0033_4407);
            assert_eq!(TEST_FREES.load(Ordering::SeqCst), 1);
            assert_eq!(TEST_LAST_FREED.load(Ordering::SeqCst), 0xA000_1000);

            // 6. HKCU -> HKLM client subkey fallback with REG_EXPAND_SZ.
            del_reg_value(HKEY_LOCAL_MACHINE, KEY_CLIENTS_MAIL, Some("DLLPathEx"));
            assert_ne!(
                SetEnvironmentVariableA(
                    b"OMI196_TEST_DIR\0".as_ptr(),
                    b"C:\\Omi196Test\0".as_ptr(),
                ),
                FALSE
            );
            set_reg_str(HKEY_CURRENT_USER, KEY_CLIENTS_MAIL, None, REG_SZ, "GuestMail");
            set_reg_str(
                HKEY_LOCAL_MACHINE,
                r"Software\Clients\Mail\GuestMail",
                Some("DLLPathEx"),
                REG_EXPAND_SZ,
                r"%OMI196_TEST_DIR%\prov_a.dll",
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x09, &mut flags_out),
                S_OK
            );
            assert_eq!(flags_out, 0x8011_2209);

            // 7. MSMapiApps override takes precedence over HKCU default.
            backend
                .loaded_names
                .lock()
                .unwrap()
                .insert("hostapp.exe".to_string(), 0x14000_0000);
            set_reg_str(
                HKEY_LOCAL_MACHINE,
                KEY_MSMAPI_APPS,
                Some("hostapp.exe"),
                REG_SZ,
                "ForcedMail",
            );
            set_reg_str(
                HKEY_LOCAL_MACHINE,
                r"Software\Clients\Mail\ForcedMail",
                Some("DLLPathEx"),
                REG_SZ,
                prov_b_win,
            );
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x0B, &mut flags_out),
                S_OK
            );
            assert_eq!(flags_out, 0x0033_440B);

            // 8. Outlook process prefers already-loaded omint.dll over registry.
            backend
                .loaded_names
                .lock()
                .unwrap()
                .insert("omint.dll".to_string(), 0xA000_1000);
            backend.outlook.store(true, Ordering::SeqCst);
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x0C, &mut flags_out),
                S_OK
            );
            assert_eq!(flags_out, 0x8011_220C);

            // 9. Callback revalidation failure returns E_FAIL.
            backend.procs_valid.store(false, Ordering::SeqCst);
            assert_eq!(
                hr_get_omi_providers_flags_impl(&cache, &backend, 0x0D, &mut flags_out),
                E_FAIL
            );

            // Clean drop of cached Arc before test ends.
            let _ = cache.lock().unwrap().take();
        }
    }
}
