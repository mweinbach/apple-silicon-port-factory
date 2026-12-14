//! Guest-local Bluetooth radio software-switch query and update
//! for `bluetoothapis.dll`.
//!
//! # Static ABI and behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping and Capstone x86-64
//! disassembly (zero Microsoft code copied or executed) against four official
//! Microsoft x64 retail `bluetoothapis.dll` builds and exact RSDS-matched
//! `BluetoothApis.pdb` symbols:
//!
//! 1. **Windows 10 RS1 (`10.0.14393.351`) x64 `bluetoothapis.dll`**
//!    (parent scratchpad reference, SHA-256
//!    `1176b54b454db876de35690cdb83999e84156d0d0981eca5dabd8b99a0fd60eb`,
//!    ImageBase `0x180000000`; RSDS `BluetoothApis.pdb`
//!    `1782341B160E404A8EF83F8C369B06521`):
//!    - `BthpEnableRadioSoftware` (ord `#179`, RVA `0xadd0`) passes the low
//!      32 bits of RCX to `BluetoothEnableRadio` (name at RVA `0x192b8`).
//!      Path, load and lookup failures all leave the result at 3.
//!    - `BthpIsRadioSoftwareEnabled` (ord `#187`, RVA `0xb2a0`):
//!      calls `_GetRadioSupportPath` (`?_GetRadioSupportPath@@YAHPEAGI@Z`,
//!      RVA `0x73b8`) into a `WCHAR[260]` stack buffer. On failure returns
//!      `ERROR_PATH_NOT_FOUND` (`3`). Otherwise calls
//!      `LoadLibraryExW(path, NULL, 0)` (on `NULL`, returns `GetLastError()`),
//!      resolves `GetProcAddress(hmod, "IsBluetoothRadioEnabled")` (on `NULL`,
//!      captures `GetLastError()`, calls `FreeLibrary(hmod)`, returns that
//!      error), invokes `DWORD WINAPI IsBluetoothRadioEnabled(BOOL *pfEnabled)`
//!      with `rcx = pfEnabled`, calls `FreeLibrary(hmod)`, and returns the
//!      callback's `DWORD` status.
//!    - `_GetRadioSupportPath` (RVA `0x73b8`):
//!      opens `HKLM\System\CurrentControlSet\Services\BTHPORT\Parameters\Radio Support`
//!      with `KEY_QUERY_VALUE` (`1`), queries `SupportDLL` into a 520-byte
//!      (`0x208`) buffer, accepts `REG_SZ` (`1`) or `REG_EXPAND_SZ` (`2`),
//!      forces NUL termination at index 259, calls
//!      `ExpandEnvironmentStringsW(raw, out, 260)` requiring
//!      `1 <= cch <= 259` (`(cch - 1) <= 0x102`), rejects relative paths via
//!      `PathIsRelativeW(out) != 0`, requires `PathFileExistsW(out) != 0`,
//!      closes the key, and clears `out[0] = 0` on failure.
//! 2. **Windows 10 TH1 (`10.0.10240.16384`, RVA `0x12f0`), Windows 10 2004/22H2
//!    (`10.0.19041.546`, ord `#190`, RVA `0x1620`; `BluetoothApis.pdb`
//!    `D25EAC7EC131E9DDA469B785F1FFB4561`), and Windows 11 24H2
//!    (`10.0.26100.712`, ord `#93`, RVA `0x10590`, `_GetRadioSupportPath`
//!    RVA `0x10668`; `BluetoothApis.pdb` `17D7A92BA2356546B4D1757CEC8458BB1`)**:
//!    confirm identical ABI and control flow for `BthpIsRadioSoftwareEnabled`
//!    and `_GetRadioSupportPath`.
//!
//! # Withheld exports (remain exception thunks)
//! - `BthpIsConnectableByDefault` (Win10 TH1 `0x8ac0`, RS1 ord `#184` `0xb1d0`,
//!   2004 `0x1580`; removed in Win11 `10.0.26100.712`) and
//!   `BthpIsDiscoverableByDefault` (ICF-folded to the exact same RVA in all
//!   three Win10 builds; RS1 ord `#186`; removed in Win11): both compile to
//!   unconditional `xor eax, eax; ret` with zero registry reads and zero
//!   positive behavior. Withheld as inert/failure-only exports.
//! - `BthpIsDiscoverable` (Win10 TH1 `0x8a00`, RS1 ord `#185` `0xb1e0`, 2004
//!   `0xde30`; removed in Win11): sends `DeviceIoControl(hRadio, 0x411050, ...)`
//!   (`FILE_DEVICE_BLUETOOTH` function `0x414`, 1-byte output) or enumerates
//!   radios via `BluetoothFindFirstRadio` / `BluetoothFindNextRadio`. No guest
//!   BTHPORT radio handle producer (`BluetoothFindFirstRadio` returns `NULL` /
//!   `ERROR_NO_MORE_ITEMS`) or Bluetooth IOCTL `0x411050` handler exists in
//!   `win32-rt` without host hardware or fabricated handles. Withheld.
//!
//! # Scope and limits
//! - Strictly guest-local: reads guest HKLM `BTHPORT\Parameters\Radio Support`,
//!   expands guest environment variables, checks existence in the guest VFS,
//!   loads only guest PE modules via `LoadLibraryExW`, revalidates the resolved
//!   `IsBluetoothRadioEnabled` callback target as live non-builtin executable
//!   guest PE code before invoking it with zero locks held, and checks
//!   writability of non-NULL `pfEnabled` slots before dispatch. Never touches
//!   host Bluetooth hardware.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::size_of;
use std::ptr;

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::module::{FreeLibrary, GetProcAddress, LoadLibraryExW};
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::threadpool;
use crate::misc::shell32::{PathFileExistsW, PathIsRelativeW};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{BOOL, DWORD, FALSE, HANDLE, HMODULE, WCHAR};
use crate::unwind::is_validated_guest_callback_target;

const ERROR_SUCCESS: DWORD = 0;
const ERROR_PATH_NOT_FOUND: DWORD = 3;
const ERROR_MOD_NOT_FOUND: DWORD = 126;
const ERROR_PROC_NOT_FOUND: DWORD = 127;
const ERROR_NOACCESS: DWORD = 998;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: DWORD = 0x0001;

const REG_SZ: DWORD = 1;
const REG_EXPAND_SZ: DWORD = 2;

const MAX_PATH_CCH: usize = 260;
const MAX_PATH_BYTES: DWORD = (MAX_PATH_CCH * size_of::<WCHAR>()) as DWORD; // 0x208

const RADIO_SUPPORT_REG_KEY: &str =
    r"System\CurrentControlSet\Services\BTHPORT\Parameters\Radio Support";
const SUPPORT_DLL_VALUE_NAME: &str = "SupportDLL";
const SUPPORT_PROC_NAME: &[u8] = b"IsBluetoothRadioEnabled\0";
const ENABLE_PROC_NAME: &[u8] = b"BluetoothEnableRadio\0";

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

struct ModuleGuard<'a, O: RadioSupportOps> {
    ops: &'a O,
    hmod: HMODULE,
}

impl<O: RadioSupportOps> Drop for ModuleGuard<'_, O> {
    fn drop(&mut self) {
        if !self.hmod.is_null() {
            unsafe {
                self.ops.free_library(self.hmod);
            }
        }
    }
}

trait RadioSupportOps {
    unsafe fn load_library(&self, path_w: &[WCHAR]) -> Result<HMODULE, DWORD>;
    unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, DWORD>;
    unsafe fn free_library(&self, hmod: HMODULE);
    fn valid_callback(&self, hmod: HMODULE, proc: usize) -> bool;
    unsafe fn call_is_radio_enabled(&self, proc: usize, pf_enabled: *mut BOOL) -> DWORD;
}

struct RuntimeOps;

impl RadioSupportOps for RuntimeOps {
    unsafe fn load_library(&self, path_w: &[WCHAR]) -> Result<HMODULE, DWORD> {
        if crate::try_loader().is_none() {
            teb::set_last_error(ERROR_MOD_NOT_FOUND);
            return Err(ERROR_MOD_NOT_FOUND);
        }
        let hmod = LoadLibraryExW(path_w.as_ptr(), ptr::null_mut(), 0);
        if hmod.is_null() {
            let err = teb::last_error();
            Err(if err != 0 { err } else { ERROR_MOD_NOT_FOUND })
        } else {
            let expected = crate::path::normalize(&crate::strings::from_wide(path_w.as_ptr()));
            if !crate::try_loader().and_then(|loader| loader.module_path(Some(hmod as usize)))
                .is_some_and(|p| crate::path::normalize(&p).eq_ignore_ascii_case(&expected))
            {
                self.free_library(hmod);
                return Err(ERROR_MOD_NOT_FOUND);
            }
            Ok(hmod)
        }
    }

    unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, DWORD> {
        if crate::try_loader().is_none() {
            teb::set_last_error(ERROR_PROC_NOT_FOUND);
            return Err(ERROR_PROC_NOT_FOUND);
        }
        let proc = GetProcAddress(hmod, proc_name.as_ptr());
        if proc.is_null() {
            let err = teb::last_error();
            Err(if err != 0 { err } else { ERROR_PROC_NOT_FOUND })
        } else {
            Ok(proc as usize)
        }
    }

    unsafe fn free_library(&self, hmod: HMODULE) {
        if !hmod.is_null() && crate::try_loader().is_some() {
            let _ = FreeLibrary(hmod);
        }
    }

    fn valid_callback(&self, hmod: HMODULE, proc: usize) -> bool {
        let base = hmod as usize;
        base != 0
            && proc != 0
            && crate::has_guest_dispatcher()
            && crate::try_loader().is_some_and(|loader| {
                loader.is_module_live(base)
                    && !loader.is_builtin_module(base)
                    && loader.module_from_address(proc) == Some(base)
                    && loader.is_guest_pe_code(proc)
                    && is_validated_guest_callback_target(proc)
                    && threadpool::valid_callback(proc)
            })
    }

    unsafe fn call_is_radio_enabled(&self, proc: usize, pf_enabled: *mut BOOL) -> DWORD {
        crate::call_guest8(proc, pf_enabled as usize as u64, 0, 0, 0, 0, 0, 0, 0) as DWORD
    }
}

/// Matches `bluetoothapis.dll` `_GetRadioSupportPath` (`0x1800073b8` in RS1,
/// `0x180010668` in Win11 24H2).
unsafe fn get_radio_support_path(out_path: &mut [WCHAR; MAX_PATH_CCH]) -> bool {
    let key_w = to_wide_z(RADIO_SUPPORT_REG_KEY);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        key_w.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    ) != ERROR_SUCCESS
    {
        out_path[0] = 0;
        return false;
    }
    let _key_guard = RegKeyGuard(hkey);

    let val_w = to_wide_z(SUPPORT_DLL_VALUE_NAME);
    let mut raw = [0u16; MAX_PATH_CCH];
    let mut dw_type: DWORD = 0;
    let mut cb_data: DWORD = MAX_PATH_BYTES;
    if RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        ptr::null_mut(),
        &mut dw_type,
        raw.as_mut_ptr() as *mut u8,
        &mut cb_data,
    ) != ERROR_SUCCESS
    {
        out_path[0] = 0;
        return false;
    }

    // Retail forces NUL termination at index 259 and accepts REG_SZ (1) or REG_EXPAND_SZ (2).
    raw[MAX_PATH_CCH - 1] = 0;
    if cb_data % 2 != 0 || (dw_type != REG_SZ && dw_type != REG_EXPAND_SZ) {
        out_path[0] = 0;
        return false;
    }

    // Retail checks `(expanded - 1) <= 0x102`, i.e. `1 <= expanded <= 259` (< MAX_PATH).
    let expanded = ExpandEnvironmentStringsW(raw.as_ptr(), out_path.as_mut_ptr(), MAX_PATH_CCH as u32);
    if expanded == 0 || expanded as usize >= MAX_PATH_CCH {
        out_path[0] = 0;
        return false;
    }
    out_path[MAX_PATH_CCH - 1] = 0;

    if !matches!(out_path, [letter, 58, 92 | 47, ..] if matches!(*letter, 65..=90 | 97..=122))
        || PathIsRelativeW(out_path.as_ptr()) != FALSE
    {
        out_path[0] = 0;
        return false;
    }
    if PathFileExistsW(out_path.as_ptr()) == FALSE {
        out_path[0] = 0;
        return false;
    }

    true
}

unsafe fn resolve_support<'a, O: RadioSupportOps>(
    ops: &'a O,
    name: &[u8],
) -> Result<(ModuleGuard<'a, O>, usize), DWORD> {
    let mut path = [0u16; MAX_PATH_CCH];
    if !get_radio_support_path(&mut path) {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let hmod = ops.load_library(&path)?;
    let module = ModuleGuard { ops, hmod };
    let proc = ops.get_proc_address(hmod, name)?;
    Ok((module, proc))
}

pub unsafe extern "win64" fn BthpEnableRadioSoftware(enabled: BOOL) -> DWORD {
    let Ok((module, proc)) = resolve_support(&RuntimeOps, ENABLE_PROC_NAME) else {
        return ERROR_PATH_NOT_FOUND;
    };
    if !module.ops.valid_callback(module.hmod, proc) {
        return ERROR_PATH_NOT_FOUND;
    }
    crate::call_guest8(proc, enabled as u32 as u64, 0, 0, 0, 0, 0, 0, 0) as DWORD
}

unsafe fn is_radio_software_enabled_with<O: RadioSupportOps>(
    ops: &O,
    pf_enabled: *mut BOOL,
) -> DWORD {
    let (module, proc) = match resolve_support(ops, SUPPORT_PROC_NAME) {
        Ok(pair) => pair,
        Err(err) => return err,
    };

    if !pf_enabled.is_null() && !writable(pf_enabled as *mut u8, size_of::<BOOL>()) {
        return ERROR_NOACCESS;
    }

    // Revalidate the target immediately before dispatch with no locks held.
    if !ops.valid_callback(module.hmod, proc) {
        return ERROR_PROC_NOT_FOUND;
    }

    ops.call_is_radio_enabled(proc, pf_enabled)
}

/// Queries the guest Bluetooth Radio Support DLL (`SupportDLL`) export
/// `IsBluetoothRadioEnabled(BOOL *pfEnabled)`.
///
/// Matches Microsoft Windows x64 `bluetoothapis.dll!BthpIsRadioSoftwareEnabled`.
pub unsafe extern "win64" fn BthpIsRadioSoftwareEnabled(pf_enabled: *mut BOOL) -> DWORD {
    is_radio_software_enabled_with(&RuntimeOps, pf_enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::file::{CreateDirectoryW, CreateFileW, WriteFile};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::process::{GetEnvironmentVariableW, SetEnvironmentVariableW};
    use crate::kernel32::threads::CloseHandle;
    use crate::strings::from_wide;
    use crate::types::{INVALID_HANDLE_VALUE, TRUE};

    const KEY_ALL_ACCESS: DWORD = 0x000F_003F;
    const REG_BINARY: DWORD = 3;
    const REG_DWORD: DWORD = 4;
    const GENERIC_WRITE: DWORD = 0x4000_0000;
    const CREATE_ALWAYS: DWORD = 2;
    const FILE_ATTRIBUTE_NORMAL: DWORD = 0x0080;
    const ERROR_INVALID_PARAMETER: DWORD = 87;
    const ERROR_BAD_EXE_FORMAT: DWORD = 193;
    const ERROR_NOT_READY: DWORD = 21;

    struct RegCleanup;

    impl Drop for RegCleanup {
        fn drop(&mut self) {
            unsafe {
                let key_w = to_wide_z(RADIO_SUPPORT_REG_KEY);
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
            assert_ne!(SetEnvironmentVariableW(name_w.as_ptr(), val_w.as_ptr()), FALSE);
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

    unsafe fn set_support_reg_raw(ty: DWORD, bytes: &[u8]) {
        let key_w = to_wide_z(RADIO_SUPPORT_REG_KEY);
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
        let val_w = to_wide_z(SUPPORT_DLL_VALUE_NAME);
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

    unsafe fn set_support_reg_str(ty: DWORD, value: &str) {
        let wide = to_wide_z(value);
        let bytes =
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * size_of::<WCHAR>());
        set_support_reg_raw(ty, bytes);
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

    #[derive(Clone)]
    struct MockState {
        loaded_paths: Arc<Mutex<Vec<String>>>,
        freed_handles: Arc<Mutex<Vec<usize>>>,
        calls: Arc<AtomicU32>,
    }

    impl MockState {
        fn new() -> Self {
            Self {
                loaded_paths: Arc::new(Mutex::new(Vec::new())),
                freed_handles: Arc::new(Mutex::new(Vec::new())),
                calls: Arc::new(AtomicU32::new(0)),
            }
        }
    }

    struct MockOps {
        state: MockState,
        load_err: Option<DWORD>,
        proc_err: Option<DWORD>,
        allow_callback: bool,
        callback_ret: DWORD,
        callback_write: Option<BOOL>,
    }

    impl MockOps {
        fn ok(write: Option<BOOL>, ret: DWORD) -> Self {
            Self {
                state: MockState::new(),
                load_err: None,
                proc_err: None,
                allow_callback: true,
                callback_ret: ret,
                callback_write: write,
            }
        }
    }

    impl RadioSupportOps for MockOps {
        unsafe fn load_library(&self, path_w: &[WCHAR]) -> Result<HMODULE, DWORD> {
            self.state
                .loaded_paths
                .lock()
                .unwrap()
                .push(from_wide(path_w.as_ptr()));
            if let Some(err) = self.load_err {
                return Err(err);
            }
            Ok(0x000B_7196usize as HMODULE)
        }

        unsafe fn get_proc_address(&self, hmod: HMODULE, proc_name: &[u8]) -> Result<usize, DWORD> {
            assert_eq!(hmod as usize, 0x000B_7196usize);
            assert_eq!(proc_name, SUPPORT_PROC_NAME);
            if let Some(err) = self.proc_err {
                return Err(err);
            }
            Ok(0x000B_7200usize)
        }

        unsafe fn free_library(&self, hmod: HMODULE) {
            self.state.freed_handles.lock().unwrap().push(hmod as usize);
        }

        fn valid_callback(&self, hmod: HMODULE, proc: usize) -> bool {
            self.allow_callback && hmod as usize == 0x000B_7196usize && proc == 0x000B_7200usize
        }

        unsafe fn call_is_radio_enabled(&self, proc: usize, pf_enabled: *mut BOOL) -> DWORD {
            assert_eq!(proc, 0x000B_7200usize);
            self.state.calls.fetch_add(1, Ordering::SeqCst);
            if pf_enabled.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            if let Some(val) = self.callback_write {
                ptr::write_unaligned(pf_enabled, val);
            }
            self.callback_ret
        }
    }

    #[test]
    fn export_present_and_unverified_or_hardware_exports_withheld() {
        assert_eq!(
            crate::lookup("bluetoothapis.dll", "BthpIsRadioSoftwareEnabled"),
            Some(BthpIsRadioSoftwareEnabled as *const ())
        );
        assert!(crate::lookup("bluetoothapis.dll", "BthpIsConnectableByDefault")
            .is_some_and(crate::is_wine_stub));
        assert!(crate::lookup("bluetoothapis.dll", "BthpIsDiscoverableByDefault")
            .is_some_and(crate::is_wine_stub));
        assert!(crate::lookup("bluetoothapis.dll", "BthpIsDiscoverable")
            .is_some_and(crate::is_wine_stub));
    }

    #[test]
    fn radio_support_path_registry_validation_and_expansion() {
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"C:\bth-radio196-path");
            let _reg = RegCleanup;
            let key_w = to_wide_z(RADIO_SUPPORT_REG_KEY);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, key_w.as_ptr());

            let mut out = [0xBEEFu16; MAX_PATH_CCH];
            assert!(!get_radio_support_path(&mut out));
            assert_eq!(out[0], 0);

            // Key exists without SupportDLL value.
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
            let _ = RegCloseKey(hkey);
            assert!(!get_radio_support_path(&mut out));

            // Wrong registry value types are rejected.
            set_support_reg_raw(REG_DWORD, &1u32.to_le_bytes());
            assert!(!get_radio_support_path(&mut out));
            set_support_reg_raw(REG_BINARY, b"C:\\bth-radio196-path\\a.dll\0");
            assert!(!get_radio_support_path(&mut out));

            // Empty, relative, and non-existent absolute paths are rejected.
            set_support_reg_str(REG_SZ, "");
            assert!(!get_radio_support_path(&mut out));
            set_support_reg_str(REG_SZ, "support.dll");
            assert!(!get_radio_support_path(&mut out));
            set_support_reg_str(REG_SZ, r"sub\support.dll");
            assert!(!get_radio_support_path(&mut out));
            set_support_reg_str(REG_SZ, r"C:\bth-radio196-path\missing.dll");
            assert!(!get_radio_support_path(&mut out));

            // Existing absolute file under isolated mount succeeds for REG_SZ & REG_EXPAND_SZ.
            let dir = r"C:\bth-radio196-path\vendor";
            assert_ne!(CreateDirectoryW(to_wide_z(dir).as_ptr(), ptr::null_mut()), FALSE);
            let dll = r"C:\bth-radio196-path\vendor\bthsup.dll";
            write_vfs_file(dll, b"MZ-placeholder");

            set_support_reg_str(REG_SZ, dll);
            assert!(get_radio_support_path(&mut out));
            assert_eq!(from_wide(out.as_ptr()), dll);

            let _env = EnvRestore::set("BTH_RADIO196_TEST_DIR", dir);
            set_support_reg_str(REG_EXPAND_SZ, r"%BTH_RADIO196_TEST_DIR%\bthsup.dll");
            assert!(get_radio_support_path(&mut out));
            assert_eq!(from_wide(out.as_ptr()), dll);

            // Retail expands environment variables for REG_SZ too.
            set_support_reg_str(REG_SZ, r"%BTH_RADIO196_TEST_DIR%\bthsup.dll");
            assert!(get_radio_support_path(&mut out));
            assert_eq!(from_wide(out.as_ptr()), dll);

            // Expanded path of length >= 260 (including NUL) is rejected.
            let long_seg = "a".repeat(260);
            let _long_env = EnvRestore::set("BTH_RADIO196_LONG", &long_seg);
            set_support_reg_str(REG_EXPAND_SZ, r"C:\%BTH_RADIO196_LONG%\x.dll");
            assert!(!get_radio_support_path(&mut out));
            assert_eq!(out[0], 0);

            // Clean value deletion returns false.
            let mut hkey2: HANDLE = ptr::null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    key_w.as_ptr(),
                    0,
                    KEY_ALL_ACCESS,
                    &mut hkey2,
                ),
                ERROR_SUCCESS
            );
            let _ = RegDeleteValueW(hkey2, to_wide_z(SUPPORT_DLL_VALUE_NAME).as_ptr());
            let _ = RegCloseKey(hkey2);
            assert!(!get_radio_support_path(&mut out));
        }
    }

    #[test]
    fn dispatch_positive_negative_unaligned_guard_pages_and_free_library() {
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"C:\bth-radio196-disp");
            let _reg = RegCleanup;
            let key_w = to_wide_z(RADIO_SUPPORT_REG_KEY);
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, key_w.as_ptr());

            let mut enabled: BOOL = 0x5555_5555;
            assert_eq!(BthpIsRadioSoftwareEnabled(&mut enabled), ERROR_PATH_NOT_FOUND);
            assert_eq!(BthpEnableRadioSoftware(TRUE), ERROR_PATH_NOT_FOUND);
            assert_eq!(enabled, 0x5555_5555);

            let dll = r"C:\bth-radio196-disp\radio_sup.dll";
            write_vfs_file(dll, b"MZ-placeholder");
            set_support_reg_str(REG_SZ, dll);

            // Positive TRUE.
            let ops_true = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            let mut flag: BOOL = -1;
            assert_eq!(is_radio_software_enabled_with(&ops_true, &mut flag), ERROR_SUCCESS);
            assert_eq!(flag, TRUE);
            assert_eq!(ops_true.state.calls.load(Ordering::SeqCst), 1);
            assert_eq!(*ops_true.state.loaded_paths.lock().unwrap(), vec![dll.to_string()]);
            assert_eq!(*ops_true.state.freed_handles.lock().unwrap(), vec![0x000B_7196usize]);

            // Positive FALSE.
            let ops_false = MockOps::ok(Some(FALSE), ERROR_SUCCESS);
            flag = TRUE;
            assert_eq!(is_radio_software_enabled_with(&ops_false, &mut flag), ERROR_SUCCESS);
            assert_eq!(flag, FALSE);
            assert_eq!(ops_false.state.freed_handles.lock().unwrap().len(), 1);

            // Custom Win32 error propagated without mutating *pfEnabled.
            let ops_err = MockOps::ok(None, ERROR_NOT_READY);
            flag = 0x1234_5678;
            assert_eq!(is_radio_software_enabled_with(&ops_err, &mut flag), ERROR_NOT_READY);
            assert_eq!(flag, 0x1234_5678);
            assert_eq!(ops_err.state.freed_handles.lock().unwrap().len(), 1);

            // NULL pfEnabled is forwarded to SupportDLL callback (matches retail).
            let ops_null = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            assert_eq!(
                is_radio_software_enabled_with(&ops_null, ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(ops_null.state.calls.load(Ordering::SeqCst), 1);
            assert_eq!(ops_null.state.freed_handles.lock().unwrap().len(), 1);

            // LoadLibraryExW failure returns loader error without calling FreeLibrary.
            let mut ops_load_fail = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            ops_load_fail.load_err = Some(ERROR_BAD_EXE_FORMAT);
            assert_eq!(
                is_radio_software_enabled_with(&ops_load_fail, &mut flag),
                ERROR_BAD_EXE_FORMAT
            );
            assert!(ops_load_fail.state.freed_handles.lock().unwrap().is_empty());

            // GetProcAddress failure frees library and returns ERROR_PROC_NOT_FOUND.
            let mut ops_proc_fail = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            ops_proc_fail.proc_err = Some(ERROR_PROC_NOT_FOUND);
            assert_eq!(
                is_radio_software_enabled_with(&ops_proc_fail, &mut flag),
                ERROR_PROC_NOT_FOUND
            );
            assert_eq!(ops_proc_fail.state.calls.load(Ordering::SeqCst), 0);
            assert_eq!(ops_proc_fail.state.freed_handles.lock().unwrap().len(), 1);

            // Callback revalidation rejection frees library without invoking target.
            let mut ops_bad_cb = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            ops_bad_cb.allow_callback = false;
            assert_eq!(
                is_radio_software_enabled_with(&ops_bad_cb, &mut flag),
                ERROR_PROC_NOT_FOUND
            );
            assert_eq!(ops_bad_cb.state.calls.load(Ordering::SeqCst), 0);
            assert_eq!(ops_bad_cb.state.freed_handles.lock().unwrap().len(), 1);

            // Odd-aligned guest output buffer with sentinel bytes.
            let mut raw = [0xA5u8; 16];
            let unaligned = raw.as_mut_ptr().add(1) as *mut BOOL;
            let ops_unaligned = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            assert_eq!(
                is_radio_software_enabled_with(&ops_unaligned, unaligned),
                ERROR_SUCCESS
            );
            assert_eq!(raw[0], 0xA5);
            assert_eq!(ptr::read_unaligned(unaligned), TRUE);
            assert_eq!(raw[5], 0xA5);

            // Guard-page 0x4000 boundary: writable tail succeeds, guard & straddle fail cleanly.
            let page = 0x4000usize;
            let region = VirtualAlloc(
                ptr::null_mut(),
                page * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(page);
            let mut old = 0u32;
            assert_ne!(VirtualProtect(guard.cast(), page, PAGE_NOACCESS, &mut old), FALSE);

            let tail_ok = guard.sub(size_of::<BOOL>()) as *mut BOOL;
            ptr::write_unaligned(tail_ok, FALSE);
            let ops_tail = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            assert_eq!(is_radio_software_enabled_with(&ops_tail, tail_ok), ERROR_SUCCESS);
            assert_eq!(ptr::read_unaligned(tail_ok), TRUE);

            let ops_guard = MockOps::ok(Some(TRUE), ERROR_SUCCESS);
            assert_eq!(
                is_radio_software_enabled_with(&ops_guard, guard as *mut BOOL),
                ERROR_NOACCESS
            );
            assert_eq!(
                is_radio_software_enabled_with(&ops_guard, guard.sub(2) as *mut BOOL),
                ERROR_NOACCESS
            );
            assert_eq!(ops_guard.state.calls.load(Ordering::SeqCst), 0);
            assert_eq!(ops_guard.state.freed_handles.lock().unwrap().len(), 2);

            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), FALSE);
        }
    }
}
