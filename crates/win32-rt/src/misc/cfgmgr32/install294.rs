//! Retail-verified guest-local `cfgmgr32.dll` device-node installation exports
//! replacing Wine 12 stub declarations in `db/wine12_exports.tsv`:
//! - `CM_Install_DevNodeW`
//! - `CM_Install_DevNode_ExW`
//!
//! # Static retail Win64 ABI and behavior evidence
//! Verified read-only via `llvm-objdump` and `llvm-pdbutil` against pinned
//! Microsoft retail binaries and PDBs (never executed):
//! - **Windows 11 24H2 x64 `cfgmgr32.dll`** (`10.0.26100.1591`, ImageBase
//!   `0x180000000`, SHA-256
//!   `a8027c8671a07b130d72d145254b3417c8e816f53547b8ecde4f5fc189439bfb`) +
//!   matching x64 `cfgmgr32.pdb` (`{06403D33-2E06-61DC-757C-49CA7B197B5E}`,
//!   Age `3`), Windows 11 26H1 x64 `cfgmgr32.dll` (`10.0.28000.1516`),
//!   Windows 10 x64 `cfgmgr32.dll` (`10.0.10240.16384`), and x86
//!   `cfgmgr32.pdb` (`_CM_Install_DevNodeW@32`, `_CM_Install_DevNode_ExW@36`,
//!   `_Local_CM_Install_DevNode@32`):
//!   - `CM_Install_DevNodeW` (ord `#162`, RVA `0x23e90`):
//!     `CONFIGRET WINAPI CM_Install_DevNodeW(DEVINST dnDevInst,
//!     LPCWSTR pszDriverInfPath, LPCWSTR pszDriverNodeName,
//!     LPCWSTR pszReserved, UINT64 LogToken, PDWORD pdwInstallStatus,
//!     ULONG ulFlags)` — 7 Win64 args (32 bytes on x86 because `LogToken` is
//!     64-bit `SP_LOG_TOKEN`). Rejects `dnDevInst == 0` or unknown/illegal
//!     device instance ID (`> 200` UTF-16 units) with `CR_INVALID_DEVNODE`
//!     (`0x05`), then delegates to `Local_CM_Install_DevNode` (RVA `0x32360`).
//!   - `Local_CM_Install_DevNode` (RVA `0x32360`):
//!     Checks `(ulFlags & 0xfffffc00) != 0` (`CR_INVALID_FLAG`, `0x04`) before
//!     checking `pdwInstallStatus == NULL` (`CR_INVALID_POINTER`, `0x03`),
//!     zeroes `*pdwInstallStatus` (unwritable pointer faults to SEH
//!     `CR_FAILURE`, `0x13`), packs `(pszDriverInfPath, pszDriverNodeName)` and
//!     `(LogToken, pszReserved)` into NDR64 proc `#2` on `DeviceInstall` RPC
//!     interface `5c9a4cd7-ba75-45d2-9898-1773b3d1e5f1` v1.0.
//!   - `CM_Install_DevNode_ExW` (ord `#163`, RVA `0x2cf00`):
//!     8 Win64 args (`+ HMACHINE hMachine`, `@36` on x86). Validates local
//!     `hMachine` first (`NULL` or local machine handle; otherwise returns
//!     `CR_INVALID_POINTER`, `0x03`), then delegates to `CM_Install_DevNodeW`.
//! - **Windows 10 x64 `umpnpmgr.dll`** (`10.0.10240.16384`) + matching
//!   `umpnpmgr.pdb`:
//!   - Server proc `#2` `PNP_Local_InstallDevInst` (RVA `0x43a0`) ->
//!     `QueueDeviceInstallEntry` (RVA `0x5a70`) -> `QueueServerInstallEntry`
//!     (RVA `0x5d10`) -> `PnpInstallDevice` (RVA `0x47cc`) / `LogInstallDevice`
//!     (RVA `0xb5d8`, fields `DeviceInstanceId`, `DriverInfPath`,
//!     `DriverNodeName`, `InstallFlags`, `InstallTime`).
//!   - Enforces `pszDriverInfPath` <= `0x104` (`MAX_PATH`) units and
//!     `pszDriverNodeName` <= `0x7fff` units, writes the Win32/SetupAPI install
//!     result into `*pdwInstallStatus` while returning `CR_SUCCESS` (`0x00`),
//!     and returns `CR_NEED_RESTART` (`0x22`) when `*pdwInstallStatus == 0` and
//!     `CM_Get_DevNode_Status` reports `DN_NEED_RESTART` (`0x100`).
//!
//! # Scope and limits
//! - Runs strictly guest-local compatible-driver installation through the
//!   existing genuine `SetupDiOpenDeviceInfoW` (revalidating returned `DEVINST`),
//!   `SetupDiSetDeviceInstallParamsW` (`DI_QUIETINSTALL | DI_ENUMSINGLEINF`),
//!   `SetupDiBuildDriverInfoList` (`SPDIT_COMPATDRIVER`),
//!   `SetupDiSelectBestCompatDrv`, and `SetupDiInstallDevice` pipeline on
//!   validated registered guest devnodes with an explicit guest INF path.
//! - Only explicit non-empty `pszDriverInfPath`, `NULL`/empty
//!   `pszDriverNodeName` and `pszReserved`, and `ulFlags == 0` are supported.
//!   Unsupported valid flags (`ulFlags & 0x3ff != 0`), missing/empty INF path,
//!   or non-empty `pszDriverNodeName` / `pszReserved` write
//!   `ERROR_NOT_SUPPORTED` to `*pdwInstallStatus` and return `CR_SUCCESS`
//!   without installing. No unverified named/strong-name matching or class
//!   driver fallback is performed.
//! - Host devices (Display/HID/root) remain rejected by `SetupDiInstallDevice`
//!   with `ERROR_ACCESS_DENIED` (or `ERROR_NOT_SUPPORTED`) in `*pdwInstallStatus`;
//!   no host hardware, driver store, or external process is ever touched.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr::{null, null_mut};

use crate::misc::setupapi::{
    cfgmgr, CM_Get_DevNode_Status, CM_Get_Device_IDW, SetupDiBuildDriverInfoList,
    SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiInstallDevice,
    SetupDiOpenDeviceInfoW, SetupDiSelectBestCompatDrv, SetupDiSetDeviceInstallParamsW,
};
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_GEN_FAILURE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::types::{FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR};

const CR_SUCCESS: u32 = 0x00;
const CR_INVALID_POINTER: u32 = 0x03;
const CR_INVALID_FLAG: u32 = 0x04;
const CR_INVALID_DEVNODE: u32 = 0x05;
const CR_FAILURE: u32 = 0x13;
const CR_NEED_RESTART: u32 = 0x22;

const ALLOWED_FLAGS_MASK: u32 = 0x0000_03ff;
const DN_NEED_RESTART: u32 = 0x0000_0100;

const MAX_DEVICE_ID_UNITS: usize = 200;
const MAX_INF_PATH_UNITS: usize = 0x104;
const MAX_DRIVER_NODE_UNITS: usize = 0x7fff;

const DEVINFO_DATA_SIZE: usize = 32;
const DEVINFO_DEVINST_OFFSET: usize = 20;
const DEVINSTALL_PARAMS_W_SIZE: usize = 584;
const DEVINSTALL_DRIVER_PATH_OFFSET: usize = 60;
const PATH_UNITS: usize = 260;

const DI_ENUMSINGLEINF: u32 = 0x0001_0000;
const DI_QUIETINSTALL: u32 = 0x0080_0000;
const SPDIT_COMPATDRIVER: u32 = 2;

const ERROR_NO_SUCH_DEVINST: u32 = 0xe000_020b;

enum WideReadError {
    Fault,
    TooLong,
}

struct RestoreLastError(u32);

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

struct DevInfoSet(HANDLE);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

fn nonzero_last_error() -> u32 {
    match last_error() {
        ERROR_SUCCESS => ERROR_GEN_FAILURE,
        err => err,
    }
}

unsafe fn write_install_status(install_status: *mut u32, code: u32) -> bool {
    if !cfgmgr::accessible(install_status as usize, std::mem::size_of::<u32>(), true) {
        return false;
    }
    install_status.write_unaligned(code);
    true
}

unsafe fn read_optional_wide(
    ptr: LPCWSTR,
    max_units: usize,
) -> Result<Option<Vec<u16>>, WideReadError> {
    if ptr.is_null() {
        return Ok(None);
    }
    let base = ptr as usize;
    let mut out = Vec::new();
    for i in 0..max_units {
        let Some(addr) = base.checked_add(i * 2) else {
            return Err(WideReadError::Fault);
        };
        if !cfgmgr::accessible(addr, 2, false) {
            return Err(WideReadError::Fault);
        }
        let unit = (addr as *const u16).read_unaligned();
        if unit == 0 {
            return Ok(Some(out));
        }
        out.push(unit);
    }
    Err(WideReadError::TooLong)
}

unsafe fn run_local_install(
    dev_inst: u32,
    device_id_w: &[u16],
    inf_path: &[u16],
) -> Result<(), u32> {
    if inf_path.is_empty() {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if inf_path.len() >= PATH_UNITS {
        return Err(ERROR_INVALID_PARAMETER);
    }

    set_last_error(ERROR_SUCCESS);
    let set = DevInfoSet(SetupDiCreateDeviceInfoList(null(), null_mut()));
    if set.0 == INVALID_HANDLE_VALUE || set.0.is_null() {
        return Err(nonzero_last_error());
    }

    let mut dev_data = [0u8; DEVINFO_DATA_SIZE];
    dev_data[0..4].copy_from_slice(&(DEVINFO_DATA_SIZE as u32).to_le_bytes());
    set_last_error(ERROR_SUCCESS);
    if SetupDiOpenDeviceInfoW(
        set.0,
        device_id_w.as_ptr(),
        null_mut(),
        0,
        dev_data.as_mut_ptr(),
    ) == FALSE
    {
        return Err(nonzero_last_error());
    }
    let opened_inst = u32::from_le_bytes(
        dev_data[DEVINFO_DEVINST_OFFSET..DEVINFO_DEVINST_OFFSET + 4]
            .try_into()
            .unwrap(),
    );
    if opened_inst != dev_inst {
        return Err(ERROR_NO_SUCH_DEVINST);
    }

    let mut params = [0u8; DEVINSTALL_PARAMS_W_SIZE];
    params[0..4].copy_from_slice(&(DEVINSTALL_PARAMS_W_SIZE as u32).to_le_bytes());
    let param_flags = DI_QUIETINSTALL | DI_ENUMSINGLEINF;
    params[4..8].copy_from_slice(&param_flags.to_le_bytes());
    for (i, &unit) in inf_path.iter().enumerate() {
        let off = DEVINSTALL_DRIVER_PATH_OFFSET + i * 2;
        params[off..off + 2].copy_from_slice(&unit.to_le_bytes());
    }
    set_last_error(ERROR_SUCCESS);
    if SetupDiSetDeviceInstallParamsW(set.0, dev_data.as_ptr(), params.as_ptr()) == FALSE {
        return Err(nonzero_last_error());
    }

    set_last_error(ERROR_SUCCESS);
    if SetupDiBuildDriverInfoList(set.0, dev_data.as_mut_ptr(), SPDIT_COMPATDRIVER) == FALSE {
        return Err(nonzero_last_error());
    }
    set_last_error(ERROR_SUCCESS);
    if SetupDiSelectBestCompatDrv(set.0, dev_data.as_mut_ptr()) == FALSE {
        return Err(nonzero_last_error());
    }
    set_last_error(ERROR_SUCCESS);
    if SetupDiInstallDevice(set.0, dev_data.as_mut_ptr()) == FALSE {
        return Err(nonzero_last_error());
    }
    Ok(())
}

/// Install a driver on a validated local guest device node
/// (`cfgmgr32.dll` ord `#162`, RVA `0x23e90`).
pub unsafe extern "win64" fn CM_Install_DevNodeW(
    dev_inst: u32,
    driver_inf_path: LPCWSTR,
    driver_node_name: LPCWSTR,
    reserved_str: LPCWSTR,
    _log_token: u64,
    install_status: *mut u32,
    flags: u32,
) -> u32 {
    let _restore = RestoreLastError(last_error());

    if dev_inst == 0 {
        return CR_INVALID_DEVNODE;
    }
    let mut id_buf = [0u16; MAX_DEVICE_ID_UNITS + 1];
    if CM_Get_Device_IDW(dev_inst, id_buf.as_mut_ptr(), MAX_DEVICE_ID_UNITS as u32, 0) != CR_SUCCESS
    {
        return CR_INVALID_DEVNODE;
    }
    let id_len = id_buf
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(MAX_DEVICE_ID_UNITS);
    if id_len == 0 || id_len >= MAX_DEVICE_ID_UNITS {
        return CR_INVALID_DEVNODE;
    }

    if flags & !ALLOWED_FLAGS_MASK != 0 {
        return CR_INVALID_FLAG;
    }
    if install_status.is_null() {
        return CR_INVALID_POINTER;
    }
    if !write_install_status(install_status, ERROR_SUCCESS) {
        return CR_FAILURE;
    }

    let inf_path = match read_optional_wide(driver_inf_path, MAX_INF_PATH_UNITS) {
        Ok(value) => value,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_install_status(install_status, ERROR_INVALID_PARAMETER) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };
    let driver_node = match read_optional_wide(driver_node_name, MAX_DRIVER_NODE_UNITS) {
        Ok(value) => value,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_install_status(install_status, ERROR_INVALID_PARAMETER) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };
    let reserved = match read_optional_wide(reserved_str, MAX_DRIVER_NODE_UNITS) {
        Ok(value) => value,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_install_status(install_status, ERROR_INVALID_PARAMETER) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };

    let Some(inf_units) = inf_path.as_deref().filter(|u| !u.is_empty()) else {
        return if write_install_status(install_status, ERROR_NOT_SUPPORTED) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    };
    let has_driver_node = driver_node.as_deref().is_some_and(|u| !u.is_empty());
    let has_reserved = reserved.as_deref().is_some_and(|u| !u.is_empty());
    if flags != 0 || has_driver_node || has_reserved {
        return if write_install_status(install_status, ERROR_NOT_SUPPORTED) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    }

    match run_local_install(dev_inst, &id_buf[..=id_len], inf_units) {
        Ok(()) => {
            if !write_install_status(install_status, ERROR_SUCCESS) {
                return CR_FAILURE;
            }
            let mut status = 0u32;
            let mut problem = 0u32;
            if CM_Get_DevNode_Status(&mut status, &mut problem, dev_inst, 0) == CR_SUCCESS
                && (status & DN_NEED_RESTART) != 0
            {
                CR_NEED_RESTART
            } else {
                CR_SUCCESS
            }
        }
        Err(win32_err) => {
            let code = if win32_err == ERROR_SUCCESS {
                ERROR_GEN_FAILURE
            } else {
                win32_err
            };
            if !write_install_status(install_status, code) {
                return CR_FAILURE;
            }
            CR_SUCCESS
        }
    }
}

/// Install a driver on a validated local guest device node on the specified
/// local machine handle (`cfgmgr32.dll` ord `#163`, RVA `0x2cf00`).
pub unsafe extern "win64" fn CM_Install_DevNode_ExW(
    dev_inst: u32,
    driver_inf_path: LPCWSTR,
    driver_node_name: LPCWSTR,
    reserved_str: LPCWSTR,
    log_token: u64,
    install_status: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    if !cfgmgr::local_machine(machine) {
        return CR_INVALID_POINTER;
    }
    CM_Install_DevNodeW(
        dev_inst,
        driver_inf_path,
        driver_node_name,
        reserved_str,
        log_token,
        install_status,
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::advapi32::{RegCloseKey, RegQueryValueExW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::setupapi::{
        pSetupAccessRunOnceNodeList, pSetupDestroyRunOnceNodeList, CM_Connect_MachineW,
        CM_Disconnect_Machine, SetupDiCreateDeviceInfoW, SetupDiEnumDeviceInfo,
        SetupDiGetClassDevsA, SetupDiGetDeviceRegistryPropertyA, SetupDiOpenDevRegKey,
        SetupDiRegisterDeviceInfo, SetupDiRemoveDevice, SetupDiSetDeviceRegistryPropertyW,
    };
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
    use crate::types::TRUE;

    const GUID_DEVCLASS_DISPLAY: [u8; 16] =
        crate::com::guid("4d36e968-e325-11ce-bfc1-08002be10318").to_bytes();

    const DICD_GENERATE_ID: u32 = 1;
    const DIGCF_PRESENT: u32 = 2;
    const DIREG_DEV: u32 = 1;
    const DICS_FLAG_GLOBAL: u32 = 1;
    const SPDRP_HARDWAREID: u32 = 1;
    const SPDRP_COMPATIBLEIDS: u32 = 2;
    const KEY_QUERY_VALUE: u32 = 1;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const REG_MULTI_SZ: u32 = 7;

    const ERROR_NO_COMPAT_DRIVERS: u32 = 0xe000_0228;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_SIZE: usize = 0x4000;

    // {b4c5d6e7-2233-4455-6677-8899aabbccdd}
    const SYNTH_CLASS_GUID: [u8; 16] = [
        0xe7, 0xd6, 0xc5, 0xb4, 0x33, 0x22, 0x55, 0x44, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
        0xdd,
    ];

    struct CleanupRunOnce;
    impl Drop for CleanupRunOnce {
        fn drop(&mut self) {
            unsafe {
                pSetupDestroyRunOnceNodeList();
            }
        }
    }

    struct LocalMount {
        root: String,
        dir: PathBuf,
        files: Vec<PathBuf>,
        _guard: crate::path::tests::ScopedMountGuard,
    }

    impl LocalMount {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = format!(r"S:\Install294_{id}");
            let dir = std::env::temp_dir().join(format!(
                "pf-cm-install294-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir(&dir).unwrap();
            let guard = crate::path::tests::scoped_mount_for_test(&root, &dir);
            Self {
                root,
                dir,
                files: Vec::new(),
                _guard: guard,
            }
        }

        fn write(&mut self, name: &str, text: &str) -> String {
            let path = self.dir.join(name);
            std::fs::write(&path, text.as_bytes()).unwrap();
            self.files.push(path);
            format!(r"{}\{name}", self.root)
        }
    }

    impl Drop for LocalMount {
        fn drop(&mut self) {
            for f in &self.files {
                let _ = std::fs::remove_file(f);
            }
            let _ = std::fs::remove_dir(&self.dir);
        }
    }

    fn multi_model_inf() -> &'static str {
        r#"[Version]
Signature="$Windows NT$"
Class=Install294Class
ClassGUID={b4c5d6e7-2233-4455-6677-8899aabbccdd}
Provider=%Mfg%
DriverVer=06/15/2025,2.1.0.0

[Manufacturer]
%Mfg%=Models,NTamd64

[Models.NTamd64]
"Install294 Alpha"=AlphaInstall,ROOT\INSTALL294_HW
"Install294 Beta"=BetaInstall,ROOT\INSTALL294_ALT

[AlphaInstall.NTamd64]
AddReg=AlphaRunOnce

[AlphaInstall.NTamd64.HW]
AddReg=AlphaHwReg

[AlphaRunOnce]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,Install294Alpha,0,alpha_cmd

[AlphaHwReg]
HKR,,Install294Tag,0,"alpha_installed"
HKR,,Install294Ver,0x00010001,21

[BetaInstall.NTamd64]
AddReg=BetaRunOnce

[BetaInstall.NTamd64.HW]
AddReg=BetaHwReg

[BetaRunOnce]
HKLM,Software\Microsoft\Windows\CurrentVersion\RunOnce,Install294Beta,0,beta_cmd

[BetaHwReg]
HKR,,Install294Tag,0,"beta_installed"
HKR,,Install294Ver,0x00010001,10

[Strings]
Mfg="PortFactoryTest"
"#
    }

    unsafe fn set_dev_multi_sz(set: HANDLE, dev: &[u8; 32], prop: u32, ids: &[&str]) {
        let mut multi: Vec<u16> = Vec::new();
        for id in ids {
            multi.extend(id.encode_utf16());
            multi.push(0);
        }
        multi.push(0);
        assert_eq!(
            SetupDiSetDeviceRegistryPropertyW(
                set,
                dev.as_ptr(),
                prop,
                multi.as_ptr().cast(),
                (multi.len() * 2) as u32,
            ),
            TRUE
        );
    }

    unsafe fn make_guest_dev(
        name: &str,
        hw_ids: &[&str],
        compat_ids: &[&str],
        register: bool,
    ) -> (HANDLE, [u8; 32], u32) {
        let set = SetupDiCreateDeviceInfoList(SYNTH_CLASS_GUID.as_ptr(), null_mut());
        assert_ne!(set, INVALID_HANDLE_VALUE);
        let mut dev = [0u8; 32];
        dev[0] = 32;
        let name_w = to_wide_z(name);
        assert_eq!(
            SetupDiCreateDeviceInfoW(
                set,
                name_w.as_ptr(),
                SYNTH_CLASS_GUID.as_ptr(),
                null(),
                null_mut(),
                DICD_GENERATE_ID,
                dev.as_mut_ptr(),
            ),
            TRUE
        );
        if register {
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            if !hw_ids.is_empty() {
                set_dev_multi_sz(set, &dev, SPDRP_HARDWAREID, hw_ids);
            }
            if !compat_ids.is_empty() {
                set_dev_multi_sz(set, &dev, SPDRP_COMPATIBLEIDS, compat_ids);
            }
        }
        let dev_inst = dev.as_ptr().add(20).cast::<u32>().read_unaligned();
        (set, dev, dev_inst)
    }

    unsafe fn query_dev_param_sz(set: HANDLE, dev: &[u8; 32], value_name: &str) -> String {
        let key = SetupDiOpenDevRegKey(
            set,
            dev.as_ptr(),
            DICS_FLAG_GLOBAL,
            0,
            DIREG_DEV,
            KEY_QUERY_VALUE,
        );
        assert_ne!(key, INVALID_HANDLE_VALUE);
        let name_w = to_wide_z(value_name);
        let mut kind = 0u32;
        let mut buf = [0u16; 64];
        let mut cb = (buf.len() * 2) as u32;
        assert_eq!(
            RegQueryValueExW(
                key,
                name_w.as_ptr(),
                null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut cb,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(key);
        assert_eq!(kind, REG_SZ);
        from_wide(buf.as_ptr())
    }

    unsafe fn query_dev_param_dword(set: HANDLE, dev: &[u8; 32], value_name: &str) -> u32 {
        let key = SetupDiOpenDevRegKey(
            set,
            dev.as_ptr(),
            DICS_FLAG_GLOBAL,
            0,
            DIREG_DEV,
            KEY_QUERY_VALUE,
        );
        assert_ne!(key, INVALID_HANDLE_VALUE);
        let name_w = to_wide_z(value_name);
        let mut kind = 0u32;
        let mut raw = [0u8; 4];
        let mut cb = 4u32;
        assert_eq!(
            RegQueryValueExW(
                key,
                name_w.as_ptr(),
                null_mut(),
                &mut kind,
                raw.as_mut_ptr(),
                &mut cb,
            ),
            ERROR_SUCCESS
        );
        RegCloseKey(key);
        assert_eq!(kind, REG_DWORD);
        u32::from_le_bytes(raw)
    }

    #[test]
    fn cm_install_devnode_installs_compatible_models_and_rejects_unsupported_selectors() {
        let _cleanup = CleanupRunOnce;
        unsafe {
            pSetupDestroyRunOnceNodeList();
            let mut mount = LocalMount::new();
            let inf_path = mount.write("install294.inf", multi_model_inf());
            let inf_w = to_wide_z(&inf_path);
            let empty_w: [u16; 1] = [0];

            // Unaligned (+1) copy of INF path for wide-read coverage.
            let mut inf_unaligned = vec![0xAAu8; inf_w.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                inf_w.as_ptr().cast::<u8>(),
                inf_unaligned.as_mut_ptr().add(1),
                inf_w.len() * 2,
            );
            let inf_unaligned_ptr = inf_unaligned.as_ptr().add(1).cast::<u16>();

            let (set1, dev1, dev1_inst) =
                make_guest_dev("INST294A", &[r"ROOT\INSTALL294_HW"], &[], true);
            let (set2, dev2, dev2_inst) = make_guest_dev(
                "INST294B",
                &[r"ROOT\INSTALL294_BETA_HW"],
                &[r"ROOT\INSTALL294_ALT"],
                true,
            );

            // Unaligned pdwInstallStatus with sentinel bytes + LastError preservation.
            let mut raw = [0xCCu8; 6];
            let status_ptr = raw.as_mut_ptr().add(1).cast::<u32>();
            status_ptr.write_unaligned(0xDEAD_BEEF);
            set_last_error(0x1357);

            // 1. Positive CM_Install_DevNodeW installs Alpha on dev1 via explicit INF.
            assert_eq!(
                CM_Install_DevNodeW(
                    dev1_inst,
                    inf_unaligned_ptr,
                    null(),
                    null(),
                    0x1122_3344_5566_7788,
                    status_ptr,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status_ptr.read_unaligned(), ERROR_SUCCESS);
            assert_eq!((raw[0], raw[5]), (0xCC, 0xCC));
            assert_eq!(last_error(), 0x1357);
            assert_eq!(query_dev_param_sz(set1, &dev1, "Install294Tag"), "alpha_installed");
            assert_eq!(query_dev_param_dword(set1, &dev1, "Install294Ver"), 21);
            let head = pSetupAccessRunOnceNodeList();
            assert!(!head.is_null());
            assert_eq!(from_wide((*head).name), "Install294Alpha");
            assert_eq!(from_wide((*head).value), "alpha_cmd");
            pSetupDestroyRunOnceNodeList();

            // 2. Bogus strong names, section names, non-empty reserved, implicit/empty INF,
            //    and valid nonzero flags all write ERROR_NOT_SUPPORTED and cannot alter dev1.
            let mut machine: HANDLE = null_mut();
            assert_eq!(CM_Connect_MachineW(null(), &mut machine), CR_SUCCESS);

            let bogus_strong =
                to_wide_z(r"install294.inf:deadbeef:BetaInstall.NTamd64:9.9.9.9:root\bogus");
            let valid_like_strong =
                to_wide_z(r"install294.inf:0000:BetaInstall.NTamd64:2.1.0.0:root\install294_alt");
            let section_name = to_wide_z("BetaInstall");
            let reserved_val = to_wide_z("reserved294");

            for (inf_arg, node_arg, res_arg, flg, use_ex) in [
                (inf_w.as_ptr(), bogus_strong.as_ptr(), null(), 0u32, false),
                (inf_w.as_ptr(), bogus_strong.as_ptr(), null(), 0u32, true),
                (inf_w.as_ptr(), valid_like_strong.as_ptr(), null(), 0u32, true),
                (inf_w.as_ptr(), section_name.as_ptr(), null(), 0u32, false),
                (inf_w.as_ptr(), null(), reserved_val.as_ptr(), 0u32, false),
                (null(), null(), null(), 0u32, false),
                (empty_w.as_ptr(), null(), null(), 0u32, false),
                (inf_w.as_ptr(), null(), null(), 0x0001u32, false),
                (inf_w.as_ptr(), null(), null(), 0x0003u32, true),
                (inf_w.as_ptr(), null(), null(), 0x03ffu32, false),
            ] {
                status_ptr.write_unaligned(0xBEEF_CAFE);
                set_last_error(0x2468);
                let cr = if use_ex {
                    CM_Install_DevNode_ExW(
                        dev1_inst,
                        inf_arg,
                        node_arg,
                        res_arg,
                        0,
                        status_ptr,
                        flg,
                        machine,
                    )
                } else {
                    CM_Install_DevNodeW(dev1_inst, inf_arg, node_arg, res_arg, 0, status_ptr, flg)
                };
                assert_eq!(cr, CR_SUCCESS);
                assert_eq!(status_ptr.read_unaligned(), ERROR_NOT_SUPPORTED);
                assert_eq!(last_error(), 0x2468);
            }
            assert_eq!(query_dev_param_sz(set1, &dev1, "Install294Tag"), "alpha_installed");
            assert_eq!(query_dev_param_dword(set1, &dev1, "Install294Ver"), 21);
            assert!(pSetupAccessRunOnceNodeList().is_null());

            // 3. Positive CM_Install_DevNode_ExW with live local HMACHINE, empty non-NULL
            //    driver_node/reserved strings, and flags == 0 installs Beta on dev2 via its
            //    compatible ID, leaving dev1 untouched.
            status_ptr.write_unaligned(0xBEEF_CAFE);
            set_last_error(0x3579);
            assert_eq!(
                CM_Install_DevNode_ExW(
                    dev2_inst,
                    inf_w.as_ptr(),
                    empty_w.as_ptr(),
                    empty_w.as_ptr(),
                    0,
                    status_ptr,
                    0,
                    machine,
                ),
                CR_SUCCESS
            );
            assert_eq!(status_ptr.read_unaligned(), ERROR_SUCCESS);
            assert_eq!((raw[0], raw[5]), (0xCC, 0xCC));
            assert_eq!(last_error(), 0x3579);
            assert_eq!(query_dev_param_sz(set2, &dev2, "Install294Tag"), "beta_installed");
            assert_eq!(query_dev_param_dword(set2, &dev2, "Install294Ver"), 10);
            assert_eq!(query_dev_param_sz(set1, &dev1, "Install294Tag"), "alpha_installed");
            assert_eq!(query_dev_param_dword(set1, &dev1, "Install294Ver"), 21);
            let head2 = pSetupAccessRunOnceNodeList();
            assert!(!head2.is_null());
            assert_eq!(from_wide((*head2).name), "Install294Beta");
            assert_eq!(from_wide((*head2).value), "beta_cmd");
            pSetupDestroyRunOnceNodeList();

            // 4. Updating dev1's hardware ID to ROOT\INSTALL294_ALT and calling
            //    CM_Install_DevNode_ExW with NULL local HMACHINE transitions dev1 to Beta.
            set_dev_multi_sz(set1, &dev1, SPDRP_HARDWAREID, &[r"ROOT\INSTALL294_ALT"]);
            status_ptr.write_unaligned(0xABCD_EF01);
            assert_eq!(
                CM_Install_DevNode_ExW(
                    dev1_inst,
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    status_ptr,
                    0,
                    null_mut(),
                ),
                CR_SUCCESS
            );
            assert_eq!(status_ptr.read_unaligned(), ERROR_SUCCESS);
            assert_eq!(query_dev_param_sz(set1, &dev1, "Install294Tag"), "beta_installed");
            assert_eq!(query_dev_param_dword(set1, &dev1, "Install294Ver"), 10);
            let head3 = pSetupAccessRunOnceNodeList();
            assert!(!head3.is_null());
            assert_eq!(from_wide((*head3).name), "Install294Beta");
            assert_eq!(from_wide((*head3).value), "beta_cmd");
            pSetupDestroyRunOnceNodeList();

            // 5. Disconnected HMACHINE fails with CR_INVALID_POINTER before touching devnode/status.
            assert_eq!(CM_Disconnect_Machine(machine), CR_SUCCESS);
            status_ptr.write_unaligned(0xCAFE_1234);
            set_last_error(0x468A);
            assert_eq!(
                CM_Install_DevNode_ExW(
                    dev1_inst,
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    status_ptr,
                    0,
                    machine,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(status_ptr.read_unaligned(), 0xCAFE_1234);
            assert_eq!(last_error(), 0x468A);

            assert_eq!(SetupDiRemoveDevice(set2, dev2.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set2), TRUE);
            assert_eq!(SetupDiRemoveDevice(set1, dev1.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set1), TRUE);

            // 6. Removed devnode fails with CR_INVALID_DEVNODE.
            assert_eq!(
                CM_Install_DevNodeW(dev1_inst, inf_w.as_ptr(), null(), null(), 0, status_ptr, 0),
                CR_INVALID_DEVNODE
            );
        }
    }

    #[test]
    fn cm_install_devnode_matches_retail_validation_order_and_failure_codes() {
        let _cleanup = CleanupRunOnce;
        unsafe {
            pSetupDestroyRunOnceNodeList();
            let mut mount = LocalMount::new();
            let inf_path = mount.write("install294_neg.inf", multi_model_inf());
            let inf_w = to_wide_z(&inf_path);

            let (set, dev, dev_inst) =
                make_guest_dev("INST294N", &[r"ROOT\NO_MATCH_294"], &[], true);
            let mut status = 0x5555_5555u32;

            // 1. Bad hMachine wins even over dev_inst == 0 (retail 0x18002cf5c).
            assert_eq!(
                CM_Install_DevNode_ExW(
                    0,
                    null(),
                    null(),
                    null(),
                    0,
                    null_mut(),
                    0xffff,
                    0xDEADusize as HANDLE,
                ),
                CR_INVALID_POINTER
            );

            // 2. Zero / bogus dev_inst -> CR_INVALID_DEVNODE before flags/pointer checks.
            assert_eq!(
                CM_Install_DevNodeW(0, null(), null(), null(), 0, null_mut(), 0xffff),
                CR_INVALID_DEVNODE
            );
            assert_eq!(
                CM_Install_DevNodeW(0x7fff_ff01, null(), null(), null(), 0, &mut status, 0),
                CR_INVALID_DEVNODE
            );
            assert_eq!(status, 0x5555_5555);

            // 3. Unknown flags (> 0x3ff) checked before NULL pdwInstallStatus (retail 0x1800323fb).
            assert_eq!(
                CM_Install_DevNodeW(dev_inst, null(), null(), null(), 0, null_mut(), 0x400),
                CR_INVALID_FLAG
            );
            assert_eq!(
                CM_Install_DevNodeW(dev_inst, null(), null(), null(), 0, &mut status, 0x8000_0000),
                CR_INVALID_FLAG
            );
            assert_eq!(status, 0x5555_5555);

            // 4. NULL pdwInstallStatus -> CR_INVALID_POINTER.
            assert_eq!(
                CM_Install_DevNodeW(dev_inst, inf_w.as_ptr(), null(), null(), 0, null_mut(), 0),
                CR_INVALID_POINTER
            );

            // 5. Read-only / guard-straddling pdwInstallStatus -> CR_FAILURE (SEH).
            let ro_page = VirtualAlloc(null_mut(), PAGE_SIZE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page, PAGE_SIZE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                CM_Install_DevNodeW(dev_inst, inf_w.as_ptr(), null(), null(), 0, ro_page.cast(), 0),
                CR_FAILURE
            );
            assert!(!write_install_status(ro_page.cast(), ERROR_SUCCESS));

            let guard_pair =
                VirtualAlloc(null_mut(), PAGE_SIZE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!guard_pair.is_null());
            let no_page = guard_pair.cast::<u8>().add(PAGE_SIZE);
            assert_eq!(
                VirtualProtect(no_page.cast(), PAGE_SIZE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            // Status pointer straddling RW -> NOACCESS boundary -> CR_FAILURE.
            let straddle_status = no_page.sub(2).cast::<u32>();
            assert_eq!(
                CM_Install_DevNodeW(
                    dev_inst,
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    straddle_status,
                    0,
                ),
                CR_FAILURE
            );

            // 6. Unreadable non-null string pointer (including guard straddle and even with
            //    valid nonzero flags) -> CR_FAILURE after zeroing *install_status.
            no_page.sub(4).cast::<u16>().write_unaligned(b'A' as u16);
            no_page.sub(2).cast::<u16>().write_unaligned(b'B' as u16);
            let no_wide: LPCWSTR = no_page.cast::<u16>();
            let straddle_str: LPCWSTR = no_page.sub(4).cast::<u16>();

            for (inf_p, node_p, res_p, flg) in [
                (no_wide, null(), null(), 0u32),
                (straddle_str, null(), null(), 0x0001u32),
                (null(), no_wide, null(), 0u32),
                (null(), null(), no_wide, 0u32),
            ] {
                status = 0x7777_7777;
                assert_eq!(
                    CM_Install_DevNodeW(dev_inst, inf_p, node_p, res_p, 0, &mut status, flg),
                    CR_FAILURE
                );
                assert_eq!(status, ERROR_SUCCESS);
            }
            assert_eq!(VirtualFree(guard_pair, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);

            // 7. Overlong INF path (>= MAX_PATH=260) and overlong driver node (>= 0x7fff) ->
            //    CR_SUCCESS with ERROR_INVALID_PARAMETER.
            let mut overlong_inf = vec![b'A' as u16; MAX_INF_PATH_UNITS + 4];
            overlong_inf.push(0);
            assert_eq!(
                CM_Install_DevNodeW(
                    dev_inst,
                    overlong_inf.as_ptr(),
                    null(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_INVALID_PARAMETER);

            let mut overlong_node = vec![b'N' as u16; MAX_DRIVER_NODE_UNITS + 2];
            overlong_node.push(0);
            assert_eq!(
                CM_Install_DevNodeW(
                    dev_inst,
                    inf_w.as_ptr(),
                    overlong_node.as_ptr(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_INVALID_PARAMETER);

            // 8. Missing INF file -> CR_SUCCESS with ERROR_FILE_NOT_FOUND.
            let missing_w = to_wide_z(&format!(r"{}\does_not_exist.inf", mount.root));
            assert_eq!(
                CM_Install_DevNodeW(
                    dev_inst,
                    missing_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_FILE_NOT_FOUND);

            // 9. Non-matching hardware ID -> CR_SUCCESS with ERROR_NO_COMPAT_DRIVERS
            //    (no class driver fallback even though ClassGUID matches).
            assert_eq!(
                CM_Install_DevNodeW(dev_inst, inf_w.as_ptr(), null(), null(), 0, &mut status, 0),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_NO_COMPAT_DRIVERS);

            // 10. Non-empty driver_node_name -> CR_SUCCESS with ERROR_NOT_SUPPORTED.
            let bad_node = to_wide_z("NoSuchInstallSection");
            assert_eq!(
                CM_Install_DevNodeW(
                    dev_inst,
                    inf_w.as_ptr(),
                    bad_node.as_ptr(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_NOT_SUPPORTED);

            // 11. Phantom (unregistered) guest devnode -> CR_SUCCESS with ERROR_NO_SUCH_DEVINST.
            let (pset, _pdev, phantom_inst) =
                make_guest_dev("INST294P", &[r"ROOT\INSTALL294_HW"], &[], false);
            assert_eq!(
                CM_Install_DevNodeW(
                    phantom_inst,
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(status, ERROR_NO_SUCH_DEVINST);
            assert_eq!(SetupDiDestroyDeviceInfoList(pset), TRUE);

            // 12. Host display device with a matching compatible INF rejects driver
            //     installation via SetupDiInstallDevice and never populates RunOnce.
            let host_set = SetupDiGetClassDevsA(
                GUID_DEVCLASS_DISPLAY.as_ptr(),
                null(),
                null_mut(),
                DIGCF_PRESENT,
            );
            assert_ne!(host_set, INVALID_HANDLE_VALUE);
            let mut host_dev = [0u8; 32];
            host_dev[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(host_set, 0, host_dev.as_mut_ptr()), TRUE);
            let host_inst = host_dev.as_ptr().add(20).cast::<u32>().read_unaligned();

            let mut hw_type = 0u32;
            let mut hw_buf = [0u8; 512];
            let mut hw_req = 0u32;
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyA(
                    host_set,
                    host_dev.as_ptr(),
                    SPDRP_HARDWAREID,
                    &mut hw_type,
                    hw_buf.as_mut_ptr(),
                    hw_buf.len() as u32,
                    &mut hw_req,
                ),
                TRUE
            );
            assert_eq!(hw_type, REG_MULTI_SZ);
            let first_end = hw_buf.iter().position(|&b| b == 0).unwrap();
            let host_hwid = std::str::from_utf8(&hw_buf[..first_end]).unwrap();
            assert!(!host_hwid.is_empty());

            let host_inf = mount.write(
                "host_disp.inf",
                &format!(
                    "[Version]\n\
                     Signature=\"$Windows NT$\"\n\
                     Class=Display\n\
                     ClassGUID={{4d36e968-e325-11ce-bfc1-08002be10318}}\n\
                     Provider=\"Test\"\n\
                     DriverVer=01/01/2025,1.0.0.0\n\
                     \n\
                     [Manufacturer]\n\
                     \"Test\"=M,NTamd64\n\
                     \n\
                     [M.NTamd64]\n\
                     \"HostDisp\"=HostInst,{host_hwid}\n\
                     \n\
                     [HostInst.NTamd64]\n\
                     AddReg=HostReg\n\
                     \n\
                     [HostReg]\n\
                     HKLM,Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce,NeverHost,0,nope\n"
                ),
            );
            let host_inf_w = to_wide_z(&host_inf);
            status = 0xDEAD_BEEF;
            assert_eq!(
                CM_Install_DevNodeW(
                    host_inst,
                    host_inf_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    &mut status,
                    0,
                ),
                CR_SUCCESS
            );
            assert!(matches!(status, ERROR_ACCESS_DENIED | ERROR_NOT_SUPPORTED));
            assert!(pSetupAccessRunOnceNodeList().is_null());
            assert_eq!(SetupDiDestroyDeviceInfoList(host_set), TRUE);

            // 13. Nonzero install-error propagation helper never emits ERROR_SUCCESS.
            let prev = last_error();
            set_last_error(ERROR_SUCCESS);
            assert_eq!(nonzero_last_error(), ERROR_GEN_FAILURE);
            set_last_error(ERROR_ACCESS_DENIED);
            assert_eq!(nonzero_last_error(), ERROR_ACCESS_DENIED);
            set_last_error(prev);

            assert_eq!(SetupDiRemoveDevice(set, dev.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
