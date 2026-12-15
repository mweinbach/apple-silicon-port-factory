//! Guest-local `cryptui.dll!CryptUIWizBuildCTL` WizardExtension dispatch.
//!
//! # Verified static ABI and behavioral evidence
//! Verified via read-only PE/export/IAT inspection and `xcrun llvm-objdump -d`
//! (zero Microsoft code copied or executed) against two SHA-256-verified
//! official Microsoft x64 retail `cryptui.dll` builds and their exact
//! RSDS-matched `cryptui.pdb` symbols:
//!
//! 1. **Windows 11 24H2 x64 `cryptui.dll` (`10.0.26100.712`)**
//!    (MSDL key `211F14195e000`, SHA-256
//!    `2504d12ef2a64881c4a4453cb64f6f6ea70fd74b0f41014fa7e6a53a599e4628`;
//!    RSDS `cryptui.pdb` `5693B95A4B92659D5B98D24C18B784F41`; Wine ord `#30`,
//!    retail ord `#48`, RVA `0x3d2c0`):
//!    - `CryptUIWizBuildCTL` (`0x3d2c0`): 6-argument Win64 ABI
//!      `BOOL WINAPI CryptUIWizBuildCTL(DWORD dwFlags, HWND hwndParent,
//!      LPCWSTR pwszWizardTitle, PCCRYPTUI_WIZ_BUILDCTL_SRC_INFO pSrcInfo,
//!      PCCRYPTUI_WIZ_BUILDCTL_DEST_INFO pDestInfo, PCCTL_CONTEXT *ppCTLContext)`
//!      (corroborated by PDB symbol
//!      `?CryptUIWizBuildCTL@CWizardExtension@@QEAAHKPEAUHWND__@@PEBGPEBU_CRYPTUI_WIZ_BUILDCTL_SRC_INFO@@PEBU_CRYPTUI_WIZ_BUILDCTL_DEST_INFO@@PEAPEBU_CTL_CONTEXT@@@Z`).
//!    - `CWizardExtension::_ReadExtensionPoint` (`0x3d180`): opens
//!      `HKLM\SOFTWARE\Microsoft\Cryptography\UserInterface` with
//!      `KEY_QUERY_VALUE | KEY_WOW64_64KEY` (`0x101`), queries value
//!      `WizardExtension` via `RegQueryValueExW`, and converts nonzero Win32
//!      errors via `HRESULT_FROM_WIN32`.
//!    - `CCryptUiExtension::Initialize` (`0x0b840`): expands the registry value
//!      via `ExpandEnvironmentStringsW`, loads the DLL via `LoadLibraryW`,
//!      resolves `GetProcAddress(hmod, "GetFunctionTable")`, and invokes
//!      `HRESULT WINAPI GetFunctionTable(const FUNCTION_TABLE_ENTRY **ppTable,
//!      DWORD *pcEntries)` with `*ppTable = NULL` and `*pcEntries = 0` on entry.
//!      Fails with `OLE_E_BLANK` (`0x80040007`) when `SUCCEEDED(hr)` and
//!      `*pcEntries == 0`, freeing the module on every error path.
//!    - `CWizardExtension::CryptUIWizBuildCTL` (`0x3cfb0`): if `ppCTLContext`
//!      is non-NULL, writes `*ppCTLContext = NULL` before lookup, then calls
//!      `CCryptUiExtension::GetFunctionPointer(1, &pfn)` (`0x0b7d4`).
//!    - `CCryptUiExtension::GetFunctionPointer` (`0x0b7d4`): scans the 24-byte
//!      (`0x18`) `FUNCTION_TABLE_ENTRY` array (`+0x00` reserved/unused, `+0x08`
//!      `FARPROC pfn`, `+0x10` `DWORD dwFunctionId`, `+0x14` padding) for the
//!      first entry where `dwFunctionId == 1`. If missing or if the first
//!      matching entry has `pfn == NULL`, returns
//!      `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`0x80070490`).
//!    - Error conversion (`0x3d2ff..0x3d315` and `0x3cffe..0x3d013`): for
//!      `FAILED(hr)` with `(hr & 0xFFFF0000) == 0x80070000` (`FACILITY_WIN32`),
//!      calls `SetLastError(hr & 0xFFFF)`; for all other failure `HRESULT`s
//!      (including `OLE_E_BLANK` and `E_FAIL`), calls
//!      `SetLastError(ERROR_INVALID_FUNCTION)` (`1`) and returns `FALSE`.
//!    - Forwarded call (`0x3d021..0x3d04e`): calls
//!      `pfn(dwFlags, hwndParent, pwszWizardTitle, pSrcInfo, pDestInfo,
//!      ppCTLContext)` and returns its `BOOL`.
//!    - `CCryptUiExtension::~CCryptUiExtension` (`0x3cf48`): saves
//!      `GetLastError()`, calls `FreeLibrary(m_hModule)`, and restores
//!      `SetLastError(saved)`.
//! 2. **Windows 10 2004 x64 `cryptui.dll` (`10.0.19041.264`)**
//!    (MSDL key `AFF433A851000`, SHA-256
//!    `6fb8004a88309283d4ce479c754f6bf53c3b58a88e3b170ed4cb3facd965b719`;
//!    RSDS `cryptui.pdb` `D8B80213AB2A7E7C1AD3C2DF292889D71`; retail ord `#48`,
//!    RVA `0x32cb0`, helpers `0x329bc`, `0x09234`, `0x32b0c`, `0x32948`):
//!    confirms identical registry key/value, `GetFunctionTable` ABI, 24-byte
//!    table entry stride/offsets, function ID `1`, `OLE_E_BLANK` /
//!    `ERROR_NOT_FOUND` / `ERROR_INVALID_FUNCTION` mapping, and `LastError`
//!    preservation across `FreeLibrary`.
//!
//! # Scope and limits
//! - Strictly guest-local: reads only the guest registry key
//!   `HKLM\SOFTWARE\Microsoft\Cryptography\UserInterface\WizardExtension`
//!   (`REG_SZ` or `REG_EXPAND_SZ`), expands guest environment variables,
//!   rejects UNC/device/self-recursive (`cryptui.dll`) paths, pins and verifies
//!   a real guest x64 PE32+ DLL (`IMAGE_FILE_DLL`) on the guest VFS, verifies
//!   exact mapped file identity (`dev`/`ino`), rejects synthetic builtins and
//!   the main `.exe`, requires both `GetFunctionTable` and slot `1` callbacks
//!   to be validated executable guest PE code within the loaded extension DLL
//!   image immediately before each dispatch (zero locks held), and validates
//!   unaligned guest memory for `ppTable` and `ppCTLContext`.
//! - No built-in CTL wizard UI exists in retail `cryptui.dll` when no
//!   `WizardExtension` DLL is registered (`FALSE`, `ERROR_FILE_NOT_FOUND`).
//! - Never touches host configuration, networks, or credentials.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::ptr;
use std::sync::Arc;

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::file::{
    get_file, guest_dos_target, CreateFileW, FileObj, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::{FreeLibrary, GetModuleFileNameW, GetProcAddress, LoadLibraryW};
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::sysinfo::{GetSystemDirectoryW, GetWindowsDirectoryW};
use crate::kernel32::threadpool;
use crate::kernel32::threads::CloseHandle;
use crate::path::{absolute, device_name, is_unc_path, to_host};
use crate::strings::{from_wide, to_wide_z};
use crate::teb;
use crate::types::{
    BOOL, DWORD, FALSE, HANDLE, HMODULE, HWND, INVALID_HANDLE_VALUE, LPCWSTR, WCHAR,
};
use crate::unwind::is_validated_guest_callback_target;

const ERROR_SUCCESS: DWORD = 0;
const ERROR_INVALID_FUNCTION: DWORD = 1;
const ERROR_INVALID_DATA: DWORD = 13;
const ERROR_MOD_NOT_FOUND: DWORD = 126;
const ERROR_PROC_NOT_FOUND: DWORD = 127;
const ERROR_BAD_EXE_FORMAT: DWORD = 193;
const ERROR_NOACCESS: DWORD = 998;
const ERROR_NOT_FOUND: DWORD = 1168; // 0x490

const OLE_E_BLANK: u32 = 0x8004_0007;
const FACILITY_WIN32_MASK: u32 = 0xFFFF_0000;
const FACILITY_WIN32_PREFIX: u32 = 0x8007_0000;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: DWORD = 0x0001;
const KEY_WOW64_64KEY: DWORD = 0x0100;
const REG_SZ: DWORD = 1;
const REG_EXPAND_SZ: DWORD = 2;

const GENERIC_READ: DWORD = 0x8000_0000;
const FILE_SHARE_READ: DWORD = 0x0000_0001;
const FILE_SHARE_DELETE: DWORD = 0x0000_0004;
const OPEN_EXISTING: DWORD = 3;
const FILE_ATTRIBUTE_DIRECTORY: DWORD = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: DWORD = 0x0000_0080;

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const MAX_REG_VALUE_BYTES: DWORD = 8192;
const MAX_EXPANDED_PATH_CCH: usize = 4096;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_FUNCTION_TABLE_ENTRIES: u32 = 1024;

const WIZARD_EXT_REG_KEY: &str = r"SOFTWARE\Microsoft\Cryptography\UserInterface";
const WIZARD_EXT_VALUE_NAME: &str = "WizardExtension";
const GET_FUNCTION_TABLE_PROC: &[u8] = b"GetFunctionTable\0";
const WIZ_FUNC_ID_BUILD_CTL: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct FunctionTableEntry {
    _reserved0: usize,
    pfn: usize,
    dw_function_id: u32,
    _pad: u32,
}
const _: () = assert!(size_of::<FunctionTableEntry>() == 0x18);

#[inline]
fn hresult_from_win32(code: DWORD) -> u32 {
    if (code as i32) <= 0 {
        code
    } else {
        FACILITY_WIN32_PREFIX | (code & 0xFFFF)
    }
}

#[inline]
fn win32_from_hresult(hr: u32) -> DWORD {
    if (hr & FACILITY_WIN32_MASK) == FACILITY_WIN32_PREFIX {
        hr & 0xFFFF
    } else {
        ERROR_INVALID_FUNCTION
    }
}

#[inline]
fn last_error_or(fallback: DWORD) -> DWORD {
    let err = teb::last_error();
    if err != 0 {
        err
    } else {
        fallback
    }
}

#[inline]
fn readable(ptr: usize, len: usize) -> bool {
    ptr != 0
        && len != 0
        && ptr.checked_add(len).is_some()
        && inaccessible(ptr, len, false).is_none()
}

#[inline]
fn writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null()
        && len != 0
        && (ptr as usize).checked_add(len).is_some()
        && inaccessible(ptr as usize, len, true).is_none()
}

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

struct ModuleGuard<'a, O: WizardExtensionOps> {
    ops: &'a O,
    hmod: HMODULE,
}

impl<O: WizardExtensionOps> Drop for ModuleGuard<'_, O> {
    fn drop(&mut self) {
        if !self.hmod.is_null() {
            // Retail CCryptUiExtension::~CCryptUiExtension (0x3cf60..0x3cf86)
            // preserves GetLastError() across FreeLibrary().
            let saved = teb::last_error();
            unsafe {
                self.ops.free_library(self.hmod);
            }
            teb::set_last_error(saved);
        }
    }
}

trait WizardExtensionOps {
    unsafe fn load_library(&self, expanded_w: &[WCHAR]) -> Result<HMODULE, u32>;
    unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, u32>;
    unsafe fn free_library(&self, hmod: HMODULE);
    fn is_module_live(&self, hmod: HMODULE) -> bool;
    fn valid_same_image_callback(&self, hmod: HMODULE, proc: usize) -> bool;
    unsafe fn call_get_function_table(
        &self,
        proc: usize,
        pp_table: *mut usize,
        pc_entries: *mut u32,
    ) -> u32;
    unsafe fn call_build_ctl(
        &self,
        proc: usize,
        dw_flags: DWORD,
        hwnd_parent: HWND,
        pwsz_wizard_title: LPCWSTR,
        p_src_info: *const c_void,
        p_dest_info: *const c_void,
        pp_ctl_context: *mut *const c_void,
    ) -> BOOL;
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn is_forbidden_extension_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.len() >= MAX_EXPANDED_PATH_CCH
        || trimmed.as_bytes().iter().any(|&b| b == 0 || b < 0x20)
    {
        return true;
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") || is_unc_path(trimmed) {
        return true;
    }
    if device_name(trimmed).is_some() {
        return true;
    }
    let base = basename(trimmed);
    base.is_empty() || base.eq_ignore_ascii_case("cryptui.dll")
}

/// Static PE32+ AMD64 DLL verification for guest WizardExtension modules.
/// Rejects corrupt images, non-AMD64 images, `.exe` images (missing
/// `IMAGE_FILE_DLL`), images without executable sections, and out-of-bounds
/// export directories.
fn verify_guest_pe_dll_bytes(bytes: &[u8]) -> bool {
    let Ok(pe) = pe_image::Pe::parse(bytes) else {
        return false;
    };
    if pe.headers.machine != IMAGE_FILE_MACHINE_AMD64
        || !pe.headers.is_dll()
        || !(1..=MAX_PE_SECTIONS).contains(&pe.sections.len())
        || !pe.sections.iter().any(|sec| sec.is_exec())
    {
        return false;
    }
    let dir = pe.headers.dir(0);
    if dir.size != 0
        && (dir.size < 40
            || dir
                .rva
                .checked_add(dir.size)
                .is_none_or(|end| end > pe.headers.size_of_image))
    {
        return false;
    }
    true
}

unsafe fn file_exists_regular_w(path: &str) -> bool {
    let resolved = guest_dos_target(absolute(path));
    if is_forbidden_extension_path(&resolved) || to_host(&resolved).is_none() {
        return false;
    }
    let wide = to_wide_z(path);
    let attrs = GetFileAttributesW(wide.as_ptr());
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
}

unsafe fn get_dir_w(f: unsafe extern "win64" fn(*mut u16, u32) -> u32) -> Option<String> {
    let mut buf = [0u16; MAX_EXPANDED_PATH_CCH];
    let n = f(buf.as_mut_ptr(), (buf.len() - 1) as u32) as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    buf[n] = 0;
    let s = from_wide(buf.as_ptr());
    let trimmed = s.trim_end_matches(['\\', '/']);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

unsafe fn get_app_dir_w() -> Option<String> {
    let mut buf = [0u16; MAX_EXPANDED_PATH_CCH];
    let n = GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), (buf.len() - 1) as u32) as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    buf[n] = 0;
    let full = from_wide(buf.as_ptr());
    let idx = full.rfind(['\\', '/'])?;
    (idx > 0).then(|| full[..idx].to_string())
}

/// Locates a guest-VFS DLL file for `expanded` without ever accepting UNC,
/// device, self-recursive, or synthetic builtin targets.
unsafe fn resolve_guest_dll_path(expanded: &str) -> Result<String, u32> {
    if is_forbidden_extension_path(expanded) {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    }
    if expanded.contains('\\') || expanded.contains('/') {
        let resolved = guest_dos_target(absolute(expanded));
        if is_forbidden_extension_path(&resolved) || to_host(&resolved).is_none() {
            return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
        }
        return if file_exists_regular_w(expanded) {
            Ok(expanded.to_string())
        } else {
            Err(hresult_from_win32(ERROR_MOD_NOT_FOUND))
        };
    }

    // Bare DLL name: search guest app dir -> System32 -> Windows -> CWD.
    if let Some(app_dir) = get_app_dir_w() {
        let candidate = format!(r"{app_dir}\{expanded}");
        if file_exists_regular_w(&candidate) {
            return Ok(candidate);
        }
    }
    if let Some(sys_dir) = get_dir_w(GetSystemDirectoryW) {
        let candidate = format!(r"{sys_dir}\{expanded}");
        if file_exists_regular_w(&candidate) {
            return Ok(candidate);
        }
    }
    if let Some(win_dir) = get_dir_w(GetWindowsDirectoryW) {
        let candidate = format!(r"{win_dir}\{expanded}");
        if file_exists_regular_w(&candidate) {
            return Ok(candidate);
        }
    }
    if file_exists_regular_w(expanded) {
        return Ok(expanded.to_string());
    }
    Err(hresult_from_win32(ERROR_MOD_NOT_FOUND))
}

/// Pins the guest DLL file handle, verifies its on-disk bytes are a valid
/// AMD64 PE32+ DLL (`IMAGE_FILE_DLL`), and returns `(path_w, pinned_file, (dev, ino))`.
unsafe fn pin_and_verify_guest_pe_dll(
    expanded_w: &[WCHAR],
) -> Result<(Vec<WCHAR>, Arc<FileObj>, (u64, u64)), u32> {
    let expanded = from_wide(expanded_w.as_ptr());
    let disk_path = resolve_guest_dll_path(&expanded)?;
    let path_w = to_wide_z(&disk_path);

    let h = CreateFileW(
        path_w.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        ptr::null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(hresult_from_win32(last_error_or(ERROR_MOD_NOT_FOUND)));
    }
    let file = get_file(h);
    let _ = CloseHandle(h);
    let Some(file) = file else {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    };

    let Ok(meta) = file.file().metadata() else {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    };
    if !meta.is_file() || !(1..=MAX_PE_INSPECT_BYTES as u64).contains(&meta.len()) {
        return Err(hresult_from_win32(ERROR_BAD_EXE_FORMAT));
    }

    let mut bytes = vec![0u8; meta.len() as usize];
    if file.file().read_exact_at(&mut bytes, 0).is_err() {
        return Err(hresult_from_win32(ERROR_BAD_EXE_FORMAT));
    }
    if !verify_guest_pe_dll_bytes(&bytes) {
        return Err(hresult_from_win32(ERROR_BAD_EXE_FORMAT));
    }

    Ok((path_w, file, (meta.dev(), meta.ino())))
}

struct RuntimeOps;

impl WizardExtensionOps for RuntimeOps {
    unsafe fn load_library(&self, expanded_w: &[WCHAR]) -> Result<HMODULE, u32> {
        let (path_w, pin, expected_id) = pin_and_verify_guest_pe_dll(expanded_w)?;
        let Some(loader) = crate::try_loader() else {
            return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
        };
        let hmod = LoadLibraryW(path_w.as_ptr());
        if hmod.is_null() {
            return Err(hresult_from_win32(last_error_or(ERROR_MOD_NOT_FOUND)));
        }
        let base = hmod as usize;
        let main_exe = loader.get_module_handle(None);
        let identity_ok = loader.mapped_image_identity(base) == Some(expected_id);
        let valid_loaded_dll = loader.is_module_live(base)
            && !loader.is_builtin_module(base)
            && main_exe != Some(base)
            && identity_ok;
        drop(pin);
        if !valid_loaded_dll {
            let _ = FreeLibrary(hmod);
            return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
        }
        Ok(hmod)
    }

    unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, u32> {
        if crate::try_loader().is_none() {
            return Err(hresult_from_win32(ERROR_PROC_NOT_FOUND));
        }
        let proc = GetProcAddress(hmod, proc_name.as_ptr());
        if proc.is_null() {
            Err(hresult_from_win32(last_error_or(ERROR_PROC_NOT_FOUND)))
        } else {
            Ok(proc as usize)
        }
    }

    unsafe fn free_library(&self, hmod: HMODULE) {
        if !hmod.is_null() && crate::try_loader().is_some() {
            let _ = FreeLibrary(hmod);
        }
    }

    fn is_module_live(&self, hmod: HMODULE) -> bool {
        let base = hmod as usize;
        base != 0
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(base)
                    && !loader.is_builtin_module(base)
                    && loader.get_module_handle(None) != Some(base)
            })
    }

    fn valid_same_image_callback(&self, hmod: HMODULE, proc: usize) -> bool {
        let base = hmod as usize;
        base != 0
            && proc != 0
            && crate::has_guest_dispatcher()
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(base)
                    && !loader.is_builtin_module(base)
                    && loader.get_module_handle(None) != Some(base)
                    && loader.module_from_address(proc) == Some(base)
                    && loader.is_guest_pe_code(proc)
                    && is_validated_guest_callback_target(proc)
                    && threadpool::valid_callback(proc)
            })
    }

    unsafe fn call_get_function_table(
        &self,
        proc: usize,
        pp_table: *mut usize,
        pc_entries: *mut u32,
    ) -> u32 {
        crate::call_guest8(
            proc,
            pp_table as usize as u64,
            pc_entries as usize as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32
    }

    unsafe fn call_build_ctl(
        &self,
        proc: usize,
        dw_flags: DWORD,
        hwnd_parent: HWND,
        pwsz_wizard_title: LPCWSTR,
        p_src_info: *const c_void,
        p_dest_info: *const c_void,
        pp_ctl_context: *mut *const c_void,
    ) -> BOOL {
        crate::call_guest8(
            proc,
            dw_flags as u64,
            hwnd_parent as usize as u64,
            pwsz_wizard_title as usize as u64,
            p_src_info as usize as u64,
            p_dest_info as usize as u64,
            pp_ctl_context as usize as u64,
            0,
            0,
        ) as BOOL
    }
}

/// Reads `HKLM\SOFTWARE\Microsoft\Cryptography\UserInterface\WizardExtension`
/// and expands guest environment variables, matching retail
/// `CWizardExtension::_ReadExtensionPoint` (`0x3d180`) +
/// `CCryptUiExtension::Initialize` (`0x0b87d..0x0b8f8`).
unsafe fn read_and_expand_extension_path() -> Result<Vec<WCHAR>, u32> {
    let key_w = to_wide_z(WIZARD_EXT_REG_KEY);
    let mut hkey: HANDLE = ptr::null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        key_w.as_ptr(),
        0,
        KEY_QUERY_VALUE | KEY_WOW64_64KEY,
        &mut hkey,
    );
    if rc != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    let _key_guard = RegKeyGuard(hkey);

    let val_w = to_wide_z(WIZARD_EXT_VALUE_NAME);
    let mut dw_type: DWORD = 0;
    let mut cb_data: DWORD = 0;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        ptr::null_mut(),
        &mut dw_type,
        ptr::null_mut(),
        &mut cb_data,
    );
    if rc != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    if dw_type != REG_SZ && dw_type != REG_EXPAND_SZ {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    if cb_data == 0 {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    }
    if cb_data % 2 != 0 || cb_data > MAX_REG_VALUE_BYTES {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }

    let units = (cb_data as usize) / size_of::<WCHAR>();
    let mut raw = vec![0u16; units + 1];
    let mut cb_read = cb_data;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        ptr::null_mut(),
        &mut dw_type,
        raw.as_mut_ptr() as *mut u8,
        &mut cb_read,
    );
    if rc != ERROR_SUCCESS {
        return Err(hresult_from_win32(rc));
    }
    if dw_type != REG_SZ && dw_type != REG_EXPAND_SZ {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    let read_units = ((cb_read as usize) / size_of::<WCHAR>()).min(units);
    raw[read_units] = 0;

    if raw[0] == 0 {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    }

    let needed = ExpandEnvironmentStringsW(raw.as_ptr(), ptr::null_mut(), 0);
    if needed == 0 {
        return Err(hresult_from_win32(last_error_or(ERROR_INVALID_DATA)));
    }
    if needed as usize > MAX_EXPANDED_PATH_CCH {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }

    let mut expanded = vec![0u16; (needed as usize) + 1];
    let written = ExpandEnvironmentStringsW(raw.as_ptr(), expanded.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return Err(hresult_from_win32(last_error_or(ERROR_INVALID_DATA)));
    }
    expanded[needed as usize] = 0;
    if expanded[0] == 0 {
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    }
    Ok(expanded)
}

/// Scans `table_ptr[0..entry_count]` (24-byte `FunctionTableEntry` records via
/// unaligned reads) for the first entry with `dw_function_id == target_id`.
/// Matches retail `CCryptUiExtension::GetFunctionPointer` (`0x0b7d4`): stops
/// at the first matching `dw_function_id` even if its `pfn` is NULL.
unsafe fn lookup_function_pointer(
    table_ptr: usize,
    entry_count: u32,
    target_id: u32,
) -> Result<usize, u32> {
    for i in 0..entry_count as usize {
        let entry_addr = table_ptr + i * size_of::<FunctionTableEntry>();
        let entry = ptr::read_unaligned(entry_addr as *const FunctionTableEntry);
        if entry.dw_function_id == target_id {
            return if entry.pfn != 0 {
                Ok(entry.pfn)
            } else {
                Err(hresult_from_win32(ERROR_NOT_FOUND))
            };
        }
    }
    Err(hresult_from_win32(ERROR_NOT_FOUND))
}

unsafe fn build_ctl_with<O: WizardExtensionOps>(
    ops: &O,
    dw_flags: DWORD,
    hwnd_parent: HWND,
    pwsz_wizard_title: LPCWSTR,
    p_src_info: *const c_void,
    p_dest_info: *const c_void,
    pp_ctl_context: *mut *const c_void,
) -> BOOL {
    let expanded_w = match read_and_expand_extension_path() {
        Ok(path) => path,
        Err(hr) => {
            teb::set_last_error(win32_from_hresult(hr));
            return FALSE;
        }
    };

    let hmod = match ops.load_library(&expanded_w) {
        Ok(h) => h,
        Err(hr) => {
            teb::set_last_error(win32_from_hresult(hr));
            return FALSE;
        }
    };
    let module = ModuleGuard { ops, hmod };

    let pfn_get_table = match ops.get_proc_address(module.hmod, GET_FUNCTION_TABLE_PROC) {
        Ok(addr) => addr,
        Err(hr) => {
            teb::set_last_error(win32_from_hresult(hr));
            return FALSE;
        }
    };

    // Revalidate GetFunctionTable immediately before dispatch (same-image guest PE DLL code).
    if !ops.valid_same_image_callback(module.hmod, pfn_get_table) {
        teb::set_last_error(ERROR_PROC_NOT_FOUND);
        return FALSE;
    }

    let mut table_ptr: usize = 0;
    let mut entry_count: u32 = 0;
    let hr = ops.call_get_function_table(pfn_get_table, &mut table_ptr, &mut entry_count);
    if (hr as i32) < 0 {
        teb::set_last_error(win32_from_hresult(hr));
        return FALSE;
    }
    if entry_count == 0 {
        teb::set_last_error(win32_from_hresult(OLE_E_BLANK));
        return FALSE;
    }
    if !ops.is_module_live(module.hmod) {
        teb::set_last_error(ERROR_MOD_NOT_FOUND);
        return FALSE;
    }
    if entry_count > MAX_FUNCTION_TABLE_ENTRIES {
        teb::set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }

    let Some(table_bytes) = (entry_count as usize).checked_mul(size_of::<FunctionTableEntry>())
    else {
        teb::set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    };
    if !readable(table_ptr, table_bytes) {
        teb::set_last_error(ERROR_NOACCESS);
        return FALSE;
    }

    // Retail CWizardExtension::CryptUIWizBuildCTL (0x3cfe0) zeroes
    // *ppCTLContext before GetFunctionPointer(1, &pfn).
    if !pp_ctl_context.is_null() {
        if !writable(pp_ctl_context as *mut u8, size_of::<*const c_void>()) {
            teb::set_last_error(ERROR_NOACCESS);
            return FALSE;
        }
        ptr::write_unaligned(pp_ctl_context, ptr::null());
    }

    let pfn_build_ctl =
        match lookup_function_pointer(table_ptr, entry_count, WIZ_FUNC_ID_BUILD_CTL) {
            Ok(addr) => addr,
            Err(hr) => {
                teb::set_last_error(win32_from_hresult(hr));
                return FALSE;
            }
        };

    // Revalidate slot-1 target immediately before dispatch (same-image guest PE DLL code).
    if !ops.valid_same_image_callback(module.hmod, pfn_build_ctl) {
        teb::set_last_error(ERROR_PROC_NOT_FOUND);
        return FALSE;
    }

    ops.call_build_ctl(
        pfn_build_ctl,
        dw_flags,
        hwnd_parent,
        pwsz_wizard_title,
        p_src_info,
        p_dest_info,
        pp_ctl_context,
    )
}

/// Dispatches `cryptui.dll!CryptUIWizBuildCTL` (Wine ord `#30`, retail ord `#48`)
/// to a verified guest `WizardExtension` PE32+ DLL's `GetFunctionTable` slot `1`.
pub unsafe extern "win64" fn CryptUIWizBuildCTL(
    dw_flags: DWORD,
    hwnd_parent: HWND,
    pwsz_wizard_title: LPCWSTR,
    p_src_info: *const c_void,
    p_dest_info: *const c_void,
    pp_ctl_context: *mut *const c_void,
) -> BOOL {
    build_ctl_with(
        &RuntimeOps,
        dw_flags,
        hwnd_parent,
        pwsz_wizard_title,
        p_src_info,
        p_dest_info,
        pp_ctl_context,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Mutex;

    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::kernel32::file::WriteFile;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::process::{GetEnvironmentVariableW, SetEnvironmentVariableW};
    use crate::types::TRUE;

    const KEY_ALL_ACCESS: DWORD = 0x000F_003F;
    const REG_BINARY: DWORD = 3;
    const REG_DWORD: DWORD = 4;
    const GENERIC_WRITE: DWORD = 0x4000_0000;
    const CREATE_ALWAYS: DWORD = 2;
    const ERROR_FILE_NOT_FOUND: DWORD = 2;
    const ERROR_ACCESS_DENIED: DWORD = 5;
    const E_FAIL: u32 = 0x8000_4005;

    struct RegCleanup;

    impl Drop for RegCleanup {
        fn drop(&mut self) {
            unsafe {
                let key_w = to_wide_z(WIZARD_EXT_REG_KEY);
                let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, key_w.as_ptr());
            }
        }
    }

    struct EnvRestore {
        name_w: Vec<WCHAR>,
        prev: Option<Vec<WCHAR>>,
    }

    impl EnvRestore {
        unsafe fn set(name: &str, value: &str) -> Self {
            let name_w = to_wide_z(name);
            let mut buf = vec![0u16; 1024];
            let n = GetEnvironmentVariableW(name_w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
            let prev = if n > 0 && (n as usize) < buf.len() {
                buf.truncate(n as usize);
                buf.push(0);
                Some(buf)
            } else {
                None
            };
            let val_w = to_wide_z(value);
            assert_ne!(
                SetEnvironmentVariableW(name_w.as_ptr(), val_w.as_ptr()),
                FALSE
            );
            Self { name_w, prev }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            unsafe {
                let ptr = self.prev.as_ref().map_or(ptr::null(), |v| v.as_ptr());
                let _ = SetEnvironmentVariableW(self.name_w.as_ptr(), ptr);
            }
        }
    }

    unsafe fn set_ext_reg_raw(ty: DWORD, bytes: &[u8]) {
        let key_w = to_wide_z(WIZARD_EXT_REG_KEY);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                key_w.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        let _guard = RegKeyGuard(hkey);
        let val_w = to_wide_z(WIZARD_EXT_VALUE_NAME);
        assert_eq!(
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                ty,
                bytes.as_ptr(),
                bytes.len() as DWORD,
            ),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_ext_reg_str(ty: DWORD, value: &str) {
        let wide = to_wide_z(value);
        let bytes =
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * size_of::<WCHAR>());
        set_ext_reg_raw(ty, bytes);
    }

    unsafe fn write_vfs_file(path: &str, data: &[u8]) {
        let w = to_wide_z(path);
        let h = CreateFileW(
            w.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE, "CreateFileW failed for {path}");
        let mut written = 0u32;
        assert_ne!(
            WriteFile(
                h,
                data.as_ptr() as *const c_void,
                data.len() as DWORD,
                &mut written,
                ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(written as usize, data.len());
        assert_ne!(CloseHandle(h), FALSE);
    }

    fn build_minimal_pe64(is_dll: bool, has_exec_section: bool) -> Vec<u8> {
        let mut img = vec![0u8; 0x400];
        img[0] = b'M';
        img[1] = b'Z';
        img[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        img[0x80] = b'P';
        img[0x81] = b'E';
        img[0x84..0x86].copy_from_slice(&IMAGE_FILE_MACHINE_AMD64.to_le_bytes());
        img[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        img[0x94..0x96].copy_from_slice(&240u16.to_le_bytes());
        let chars: u16 = if is_dll { 0x2022 } else { 0x0022 };
        img[0x96..0x98].copy_from_slice(&chars.to_le_bytes());

        let opt = 0x98;
        img[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        img[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        img[opt + 24..opt + 32].copy_from_slice(&0x18000_0000u64.to_le_bytes());
        img[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        img[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        img[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
        img[opt + 68..opt + 70].copy_from_slice(&3u16.to_le_bytes());
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());

        let sh = opt + 240;
        img[sh..sh + 5].copy_from_slice(b".text");
        img[sh + 8..sh + 12].copy_from_slice(&0x200u32.to_le_bytes());
        img[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        img[sh + 16..sh + 20].copy_from_slice(&0x200u32.to_le_bytes());
        img[sh + 20..sh + 24].copy_from_slice(&0x200u32.to_le_bytes());
        let sec_chars: u32 = if has_exec_section {
            0x6000_0020
        } else {
            0xC000_0040
        };
        img[sh + 36..sh + 40].copy_from_slice(&sec_chars.to_le_bytes());
        img[0x200..0x206].copy_from_slice(&[0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3]);
        img
    }

    #[derive(Clone, Default)]
    struct RecordedCall {
        dw_flags: DWORD,
        hwnd_parent: usize,
        pwsz_wizard_title: usize,
        p_src_info: usize,
        p_dest_info: usize,
        pp_ctl_context: usize,
        pre_zeroed: Option<usize>,
    }

    struct MockOps {
        hmod: HMODULE,
        load_err: Option<u32>,
        get_table_proc: Result<usize, u32>,
        valid_get_table: bool,
        valid_build_ctl: bool,
        live_after_get_table: AtomicBool,
        get_table_hr: u32,
        table_ptr: usize,
        entry_count: u32,
        build_ctl_ret: BOOL,
        build_ctl_write: Option<usize>,
        build_ctl_last_err: Option<DWORD>,
        clobber_last_err_in_free: DWORD,
        loaded_paths: Mutex<Vec<String>>,
        freed_count: AtomicU32,
        get_table_calls: AtomicU32,
        build_ctl_calls: AtomicU32,
        last_call: Mutex<Option<RecordedCall>>,
    }

    impl MockOps {
        fn new(table_ptr: usize, entry_count: u32) -> Self {
            Self {
                hmod: 0x1800_1000usize as HMODULE,
                load_err: None,
                get_table_proc: Ok(0x1800_1020),
                valid_get_table: true,
                valid_build_ctl: true,
                live_after_get_table: AtomicBool::new(true),
                get_table_hr: 0,
                table_ptr,
                entry_count,
                build_ctl_ret: TRUE,
                build_ctl_write: Some(0xDEAD_BEEF_1234_5678),
                build_ctl_last_err: None,
                clobber_last_err_in_free: 0x0BAD_F00D,
                loaded_paths: Mutex::new(Vec::new()),
                freed_count: AtomicU32::new(0),
                get_table_calls: AtomicU32::new(0),
                build_ctl_calls: AtomicU32::new(0),
                last_call: Mutex::new(None),
            }
        }
    }

    impl WizardExtensionOps for MockOps {
        unsafe fn load_library(&self, expanded_w: &[WCHAR]) -> Result<HMODULE, u32> {
            self.loaded_paths
                .lock()
                .unwrap()
                .push(from_wide(expanded_w.as_ptr()));
            if let Some(hr) = self.load_err {
                Err(hr)
            } else {
                Ok(self.hmod)
            }
        }

        unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, u32> {
            assert_eq!(hmod, self.hmod);
            assert_eq!(proc_name, GET_FUNCTION_TABLE_PROC);
            self.get_table_proc
        }

        unsafe fn free_library(&self, hmod: HMODULE) {
            assert_eq!(hmod, self.hmod);
            self.freed_count.fetch_add(1, Ordering::Relaxed);
            // Deliberately clobber TEB last error to prove ModuleGuard restores it.
            teb::set_last_error(self.clobber_last_err_in_free);
        }

        fn is_module_live(&self, hmod: HMODULE) -> bool {
            hmod == self.hmod && self.live_after_get_table.load(Ordering::Relaxed)
        }

        fn valid_same_image_callback(&self, hmod: HMODULE, proc: usize) -> bool {
            if hmod != self.hmod || proc == 0 {
                return false;
            }
            if Ok(proc) == self.get_table_proc {
                self.valid_get_table
            } else {
                self.valid_build_ctl
            }
        }

        unsafe fn call_get_function_table(
            &self,
            _proc: usize,
            pp_table: *mut usize,
            pc_entries: *mut u32,
        ) -> u32 {
            assert_eq!(ptr::read_unaligned(pp_table), 0);
            assert_eq!(ptr::read_unaligned(pc_entries), 0);
            self.get_table_calls.fetch_add(1, Ordering::Relaxed);
            ptr::write_unaligned(pp_table, self.table_ptr);
            ptr::write_unaligned(pc_entries, self.entry_count);
            self.get_table_hr
        }

        unsafe fn call_build_ctl(
            &self,
            _proc: usize,
            dw_flags: DWORD,
            hwnd_parent: HWND,
            pwsz_wizard_title: LPCWSTR,
            p_src_info: *const c_void,
            p_dest_info: *const c_void,
            pp_ctl_context: *mut *const c_void,
        ) -> BOOL {
            self.build_ctl_calls.fetch_add(1, Ordering::Relaxed);
            let pre_zeroed = if !pp_ctl_context.is_null() {
                let prev = ptr::read_unaligned(pp_ctl_context) as usize;
                if let Some(val) = self.build_ctl_write {
                    ptr::write_unaligned(pp_ctl_context, val as *const c_void);
                }
                Some(prev)
            } else {
                None
            };
            *self.last_call.lock().unwrap() = Some(RecordedCall {
                dw_flags,
                hwnd_parent: hwnd_parent as usize,
                pwsz_wizard_title: pwsz_wizard_title as usize,
                p_src_info: p_src_info as usize,
                p_dest_info: p_dest_info as usize,
                pp_ctl_context: pp_ctl_context as usize,
                pre_zeroed,
            });
            if let Some(err) = self.build_ctl_last_err {
                teb::set_last_error(err);
            }
            self.build_ctl_ret
        }
    }

    #[test]
    fn export_registered_and_hresult_mapping_matches_retail() {
        assert_eq!(
            crate::lookup("cryptui.dll", "CryptUIWizBuildCTL"),
            Some(CryptUIWizBuildCTL as *const ())
        );
        assert_eq!(win32_from_hresult(hresult_from_win32(ERROR_FILE_NOT_FOUND)), ERROR_FILE_NOT_FOUND);
        assert_eq!(win32_from_hresult(hresult_from_win32(ERROR_NOT_FOUND)), ERROR_NOT_FOUND);
        assert_eq!(win32_from_hresult(OLE_E_BLANK), ERROR_INVALID_FUNCTION);
        assert_eq!(win32_from_hresult(E_FAIL), ERROR_INVALID_FUNCTION);
    }

    #[test]
    fn pe_dll_verification_requires_amd64_dll_with_exec_section() {
        let valid_dll = build_minimal_pe64(true, true);
        let exe_not_dll = build_minimal_pe64(false, true);
        let no_exec_dll = build_minimal_pe64(true, false);
        assert!(verify_guest_pe_dll_bytes(&valid_dll));
        assert!(!verify_guest_pe_dll_bytes(&exe_not_dll));
        assert!(!verify_guest_pe_dll_bytes(&no_exec_dll));
        assert!(!verify_guest_pe_dll_bytes(b"NOT_A_PE_IMAGE"));
    }

    #[test]
    fn registry_and_vfs_negative_paths_match_retail_errors() {
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"C:\ctl270-neg");
            let _reg = RegCleanup;
            let key_w = to_wide_z(WIZARD_EXT_REG_KEY);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, key_w.as_ptr());

            // 1. Missing registry key -> ERROR_FILE_NOT_FOUND, out ptr untouched.
            let mut out_ctx = 0x1111_2222usize as *const c_void;
            teb::set_last_error(0);
            assert_eq!(
                CryptUIWizBuildCTL(
                    0,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut out_ctx,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_FILE_NOT_FOUND);
            assert_eq!(out_ctx as usize, 0x1111_2222);

            // 2. Non-string registry types rejected with ERROR_INVALID_DATA.
            set_ext_reg_raw(REG_DWORD, &1u32.to_le_bytes());
            assert_eq!(
                CryptUIWizBuildCTL(0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_DATA);

            set_ext_reg_raw(REG_BINARY, b"abc");
            assert_eq!(
                CryptUIWizBuildCTL(0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_DATA);

            // 3. Empty, UNC, self-recursion (cryptui.dll), and missing file -> ERROR_MOD_NOT_FOUND.
            for bad in [
                "",
                r"\\server\share\ext.dll",
                "cryptui.dll",
                r"C:\ctl270-neg\missing.dll",
            ] {
                set_ext_reg_str(REG_SZ, bad);
                assert_eq!(
                    CryptUIWizBuildCTL(0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                    FALSE
                );
                assert_eq!(teb::last_error(), ERROR_MOD_NOT_FOUND, "path={bad}");
            }

            // 4. Corrupt file and non-DLL PE (.exe) -> ERROR_BAD_EXE_FORMAT.
            let corrupt = r"C:\ctl270-neg\corrupt.dll";
            write_vfs_file(corrupt, b"NOT_A_PE64_DLL");
            set_ext_reg_str(REG_SZ, corrupt);
            assert_eq!(
                CryptUIWizBuildCTL(0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_BAD_EXE_FORMAT);

            let exe_path = r"C:\ctl270-neg\not_a_dll.exe";
            write_vfs_file(exe_path, &build_minimal_pe64(false, true));
            set_ext_reg_str(REG_SZ, exe_path);
            assert_eq!(
                CryptUIWizBuildCTL(0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_BAD_EXE_FORMAT);
        }
    }

    #[test]
    fn mock_extension_dispatch_unaligned_args_and_revalidation() {
        unsafe {
            let _reg = RegCleanup;
            let _env = EnvRestore::set("CTL270_UNIT_DIR", r"C:\ctl270-mock");
            set_ext_reg_str(REG_EXPAND_SZ, r"%CTL270_UNIT_DIR%\ctl_ext.dll");

            // Multi-entry table stored at an odd (+1) unaligned byte offset.
            let entries = [
                FunctionTableEntry {
                    _reserved0: 0,
                    pfn: 0x1800_1010,
                    dw_function_id: 2,
                    _pad: 0,
                },
                FunctionTableEntry {
                    _reserved0: 0xCAFE,
                    pfn: 0x1800_1180,
                    dw_function_id: WIZ_FUNC_ID_BUILD_CTL,
                    _pad: 0,
                },
                FunctionTableEntry {
                    _reserved0: 0,
                    pfn: 0x1800_1010,
                    dw_function_id: 3,
                    _pad: 0,
                },
            ];
            let mut raw_table = [0xAAu8; size_of::<FunctionTableEntry>() * 3 + 4];
            ptr::copy_nonoverlapping(
                entries.as_ptr() as *const u8,
                raw_table.as_mut_ptr().add(1),
                size_of::<FunctionTableEntry>() * 3,
            );

            // Odd (+1) unaligned ppCTLContext with surrounding sentinel bytes.
            let mut raw_out = [0x5Au8; 16];
            ptr::write_unaligned(raw_out.as_mut_ptr().add(1) as *mut usize, 0xAAAA_BBBB_CCCC_DDDD);

            let mut ops = MockOps::new(raw_table.as_ptr().add(1) as usize, 3);
            ops.build_ctl_last_err = Some(0x1357);

            let ret = build_ctl_with(
                &ops,
                0x8000_0001,
                0x2222usize as HWND,
                0x3333usize as LPCWSTR,
                0x4444usize as *const c_void,
                0x5555usize as *const c_void,
                raw_out.as_mut_ptr().add(1) as *mut *const c_void,
            );
            assert_eq!(ret, TRUE);
            assert_eq!(teb::last_error(), 0x1357);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);
            assert_eq!(ops.get_table_calls.load(Ordering::Relaxed), 1);
            assert_eq!(ops.build_ctl_calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                ops.loaded_paths.lock().unwrap().as_slice(),
                &[r"C:\ctl270-mock\ctl_ext.dll"]
            );

            // Verify sentinel bytes untouched and output written at odd offset.
            assert_eq!(raw_out[0], 0x5A);
            assert_eq!(raw_out[9], 0x5A);
            let out_val = ptr::read_unaligned(raw_out.as_ptr().add(1) as *const usize);
            assert_eq!(out_val, 0xDEAD_BEEF_1234_5678);

            let rec = ops.last_call.lock().unwrap().clone().unwrap();
            assert_eq!(rec.dw_flags, 0x8000_0001);
            assert_eq!(rec.hwnd_parent, 0x2222);
            assert_eq!(rec.pwsz_wizard_title, 0x3333);
            assert_eq!(rec.p_src_info, 0x4444);
            assert_eq!(rec.p_dest_info, 0x5555);
            assert_eq!(rec.pp_ctl_context, raw_out.as_ptr().add(1) as usize);
            assert_eq!(rec.pre_zeroed, Some(0));

            // NULL ppCTLContext and callback returning FALSE with preserved LastError.
            let mut ops_false = MockOps::new(raw_table.as_ptr().add(1) as usize, 3);
            ops_false.build_ctl_ret = FALSE;
            ops_false.build_ctl_last_err = Some(ERROR_ACCESS_DENIED);
            assert_eq!(
                build_ctl_with(
                    &ops_false,
                    1,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(ops_false.freed_count.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn mock_extension_negative_table_callbacks_and_guard_pages() {
        unsafe {
            let _reg = RegCleanup;
            set_ext_reg_str(REG_SZ, r"C:\ctl270-mock\ctl_ext.dll");

            let valid_entry = [FunctionTableEntry {
                _reserved0: 0,
                pfn: 0x1800_1180,
                dw_function_id: WIZ_FUNC_ID_BUILD_CTL,
                _pad: 0,
            }];

            // 1. GetFunctionTable fails callback validation -> ERROR_PROC_NOT_FOUND, not invoked.
            let mut ops = MockOps::new(valid_entry.as_ptr() as usize, 1);
            ops.valid_get_table = false;
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_PROC_NOT_FOUND);
            assert_eq!(ops.get_table_calls.load(Ordering::Relaxed), 0);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 2. GetFunctionTable returns E_FAIL -> ERROR_INVALID_FUNCTION (1).
            let mut ops = MockOps::new(valid_entry.as_ptr() as usize, 1);
            ops.get_table_hr = E_FAIL;
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_FUNCTION);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 3. GetFunctionTable returns HRESULT_FROM_WIN32(ERROR_ACCESS_DENIED) -> 5.
            let mut ops = MockOps::new(valid_entry.as_ptr() as usize, 1);
            ops.get_table_hr = hresult_from_win32(ERROR_ACCESS_DENIED);
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 4. cEntries == 0 -> OLE_E_BLANK -> ERROR_INVALID_FUNCTION (1).
            let ops = MockOps::new(valid_entry.as_ptr() as usize, 0);
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INVALID_FUNCTION);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 5. Module unloaded mid-GetFunctionTable -> ERROR_MOD_NOT_FOUND.
            let ops = MockOps::new(valid_entry.as_ptr() as usize, 1);
            ops.live_after_get_table.store(false, Ordering::Relaxed);
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_MOD_NOT_FOUND);
            assert_eq!(ops.build_ctl_calls.load(Ordering::Relaxed), 0);

            // 6. Unmapped table_ptr -> ERROR_NOACCESS.
            let ops = MockOps::new(0x1000, 1);
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOACCESS);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 7. First matching slot 1 has NULL pfn -> stops at first match -> ERROR_NOT_FOUND,
            //    and *ppCTLContext was zeroed before lookup.
            let null_first = [
                FunctionTableEntry {
                    _reserved0: 0,
                    pfn: 0,
                    dw_function_id: WIZ_FUNC_ID_BUILD_CTL,
                    _pad: 0,
                },
                FunctionTableEntry {
                    _reserved0: 0,
                    pfn: 0x1800_1180,
                    dw_function_id: WIZ_FUNC_ID_BUILD_CTL,
                    _pad: 0,
                },
            ];
            let mut out_ctx = 0x7777usize as *const c_void;
            let ops = MockOps::new(null_first.as_ptr() as usize, 2);
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), &mut out_ctx),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOT_FOUND);
            assert!(out_ctx.is_null());
            assert_eq!(ops.build_ctl_calls.load(Ordering::Relaxed), 0);

            // 8. Slot-1 fails same-image callback revalidation -> ERROR_PROC_NOT_FOUND, not invoked.
            let mut ops = MockOps::new(valid_entry.as_ptr() as usize, 1);
            ops.valid_build_ctl = false;
            assert_eq!(
                build_ctl_with(&ops, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_PROC_NOT_FOUND);
            assert_eq!(ops.build_ctl_calls.load(Ordering::Relaxed), 0);
            assert_eq!(ops.freed_count.load(Ordering::Relaxed), 1);

            // 9. Read-only / guard-page straddling ppCTLContext -> ERROR_NOACCESS, not invoked.
            let pages = VirtualAlloc(
                ptr::null_mut(),
                0x8000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(pages.add(0x4000) as *mut c_void, 0x4000, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );
            let ops_guard = MockOps::new(valid_entry.as_ptr() as usize, 1);
            let straddle = pages.add(0x4000 - 4) as *mut *const c_void;
            assert_eq!(
                build_ctl_with(&ops_guard, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), straddle),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOACCESS);
            assert_eq!(ops_guard.build_ctl_calls.load(Ordering::Relaxed), 0);

            assert_ne!(
                VirtualProtect(pages as *mut c_void, 0x4000, PAGE_READONLY, &mut old_prot),
                FALSE
            );
            let ops_ro = MockOps::new(valid_entry.as_ptr() as usize, 1);
            assert_eq!(
                build_ctl_with(&ops_ro, 0, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), pages as *mut *const c_void),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_NOACCESS);
            assert_eq!(ops_ro.build_ctl_calls.load(Ordering::Relaxed), 0);
            assert_ne!(VirtualFree(pages as *mut c_void, 0, MEM_RELEASE), FALSE);
        }
    }
}
