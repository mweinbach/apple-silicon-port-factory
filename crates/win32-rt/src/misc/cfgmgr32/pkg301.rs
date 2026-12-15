//! Retail-verified guest-local `cfgmgr32.dll` driver-package staging and
//! deletion exports replacing Wine 12 stub declarations in
//! `db/wine12_exports.tsv`:
//! - `CM_Add_Driver_PackageW`
//! - `CM_Add_Driver_Package_ExW`
//! - `CM_Delete_Driver_PackageW`
//! - `CM_Delete_Driver_Package_ExW`
//!
//! # Static retail Win64 ABI and behavior evidence
//! Verified read-only via `llvm-objdump` and MSF/PDB public-stream inspection
//! against pinned Microsoft retail binaries and PDBs (never executed):
//! - **Windows 11 24H2 x64 `cfgmgr32.dll`** (`10.0.26100.1591`, ImageBase
//!   `0x180000000`, SHA-256
//!   `a8027c8671a07b130d72d145254b3417c8e816f53547b8ecde4f5fc189439bfb`) +
//!   matching x64 `cfgmgr32.pdb`, Windows 11 26H1 x64 `cfgmgr32.dll`
//!   (`2aa0a9e4a3c982f5a3885c6239c5b234d02dac1422b879bb35eb677fc6c45ae0`),
//!   Windows 10 x64 `cfgmgr32.dll`
//!   (`da667fe92060aca07fd1a8f2d81e434e9250aeb4f29711aff6b97571ccb191ac`), and
//!   x86 `cfgmgr32.dll` / `cfgmgr32.pdb` (`_CM_Add_Driver_PackageW@40`,
//!   `_CM_Add_Driver_Package_ExW@44`, `_Local_CM_Add_Driver_Package@40`,
//!   `_CM_Delete_Driver_PackageW@24`, `_CM_Delete_Driver_Package_ExW@28`,
//!   `_Local_CM_Delete_Driver_Package@24`):
//!   - `CM_Add_Driver_PackageW` (Win11 ord `#11`, RVA `0x22aa0`, inner
//!     `Local_CM_Add_Driver_Package` RVA `0x22bc0`, NDR64 proc `#5`):
//!     `CONFIGRET WINAPI CM_Add_Driver_PackageW(LPCWSTR pszDriverInfPath,
//!     LPCWSTR pszSourceMediaLocation, USHORT ProcessorArchitecture,
//!     LPCWSTR pszClientDesktop, UINT64 LogToken, LPWSTR pszDriverStoreInfPath,
//!     PULONG pulDriverStoreInfPathLen, PDWORD pdwAddStatus, ULONG ulFlags)` —
//!     9 Win64 args (40 bytes on x86 because `LogToken` is 64-bit).
//!     Validates required non-null pointers (`pszDriverInfPath`,
//!     `pulDriverStoreInfPathLen`, `pszDriverStoreInfPath`, `pdwAddStatus` ->
//!     `CR_INVALID_POINTER`, `0x03`), requires `*pulDriverStoreInfPathLen >=
//!     0x104` (`CR_BUFFER_SMALL`, `0x1a`, leaving `*pulDriverStoreInfPathLen`
//!     unchanged), zeroes `*pulDriverStoreInfPathLen`, validates
//!     `ProcessorArchitecture` in `{0 (INTEL), 5 (ARM), 6 (IA64), 9 (AMD64),
//!     12 (ARM64)}` (`CR_INVALID_DATA`, `0x1f`), and writes the updated
//!     NUL-inclusive UTF-16 length back into `*pulDriverStoreInfPathLen` only
//!     when `CONFIGRET == CR_SUCCESS` and `*pdwAddStatus == ERROR_SUCCESS`.
//!   - `CM_Add_Driver_Package_ExW` (Win11 ord `#12`, RVA `0x27180`):
//!     10 Win64 args (`+ HMACHINE hMachine`, `@44` on x86). Validates local
//!     `hMachine` (`NULL` or `0x484d5050`; else `CR_INVALID_POINTER`, `0x03`),
//!     then delegates to `CM_Add_Driver_PackageW`.
//!   - `CM_Delete_Driver_PackageW` (Win11 ord `#38`, RVA `0x272a0`, inner
//!     `Local_CM_Delete_Driver_Package` RVA `0x2d534`, NDR64 proc `#6`):
//!     `CONFIGRET WINAPI CM_Delete_Driver_PackageW(LPCWSTR pszDriverInfPath,
//!     LPCWSTR pszClientDesktop, UINT64 LogToken, PDWORD pdwDeleteStatus,
//!     ULONG ulFlags)` — 5 Win64 args (24 bytes on x86). Validates non-null
//!     `pszDriverInfPath` and `pdwDeleteStatus` (`CR_INVALID_POINTER`, `0x03`).
//!   - `CM_Delete_Driver_Package_ExW` (Win11 ord `#39`, RVA `0x27390`):
//!     6 Win64 args (`+ HMACHINE hMachine`, `@28` on x86). Validates local
//!     `hMachine` (`CR_INVALID_POINTER`, `0x03`), then delegates to
//!     `CM_Delete_Driver_PackageW`.
//! - **Windows 10 x64 `umpnpmgr.dll`** (`b73dcffa60886f10765e4b76a58cff18c08cafee620700361fc8fec7e80b5958`)
//!   + matching `umpnpmgr.pdb` (`PNP_Local_AddDriverPackage` RVA `0x9e10`,
//!   `PnpAddDriverPackage` RVA `0xa1fc`, `PNP_Local_DeleteDriverPackage` RVA
//!   `0xa040`, `PnpDeleteDriverPackage` RVA `0xad40`) and **Windows 11 x64
//!   `setupapi.dll`** (`pSetupImportDriverPackage` RVA `0x21930`, call site
//!   `0x21e9a`; `DriverStoreAddDriverPackageW` RVA `0xbbb70`):
//!   - Zeroes `*pdwAddStatus` / `*pdwDeleteStatus` and `pszDriverStoreInfPath[0]`
//!     on entry, enforces UTF-16 length caps (`0x104` for INF and desktop paths,
//!     `0x20a` for optional source media location -> `ERROR_INVALID_DATA` in the
//!     status word while returning `CR_SUCCESS`), defaults NULL `pszClientDesktop`
//!     to `"WinSta0\\Default"`, and sets `*pulDriverStoreInfPathLen` to
//!     `wcslen(staged) + 1`.
//!
//! # Scope and limits
//! - Operates strictly on guest `C:\` paths mapped under the virtual drive root
//!   (`C:\Windows\system32\DriverStore\FileRepository` and `C:\Windows\inf`),
//!   proving every directory/file descriptor at operation time via `openat`
//!   (`O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC`), `fstat` device-ID checks, and
//!   Apple `F_GETPATH` containment checks.
//! - Prohibits host POSIX paths, host root `/`, `Z:\` and non-`C:` drives, UNC
//!   shares, NT/Win32 device paths, `%` expansions, path traversal, guest DOS
//!   symlinks, host symlinks, nested/external mounts, protected host paths,
//!   inbox non-OEM INF deletion, and INFs targeting or bound to live host
//!   Display/HID devices.
//! - Allows `PROCESSOR_ARCHITECTURE_AMD64` (`9`) only in line with
//!   `setupapi::inf::store`; other valid retail architectures (`0`, `5`, `6`,
//!   `12`) return `CR_SUCCESS` with `ERROR_NOT_SUPPORTED`.
//! - Validates the exact INF byte snapshot in memory without re-reading disk
//!   paths; cataloged INF requests are rejected with `ERROR_NOT_SUPPORTED`
//!   because catalog ownership and trust verification are not guaranteed by
//!   existing APIs.
//! - Rejects unsupported add flags (`ulFlags != 0` on Add -> `ERROR_NOT_SUPPORTED`
//!   for known retail bits, `ERROR_INVALID_FLAGS` for unknown bits).
//! - Enforces exclusive package creation, owned-package tracking against
//!   shared/unowned lookalike directories, exact `InfPath` matching (never bare
//!   staged-INF leaf matching), fail-closed inventory limits, and no-clobber
//!   rollback that never removes or pollutes shared roots.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, OsStr};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::misc::setupapi::{
    cfgmgr, primary_display_adapter, SetupCloseInfFile, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
    SetupDiOpenDevRegKey, SetupGetInfDriverStoreLocationW, SetupOpenInfFileW,
};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DIR_NOT_EMPTY, ERROR_FILE_NOT_FOUND,
    ERROR_GEN_FAILURE, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_FLAGS,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_FOUND,
    ERROR_NOT_SUPPORTED, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
};
use crate::types::{FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPWSTR};

const CR_SUCCESS: u32 = 0x00;
const CR_INVALID_POINTER: u32 = 0x03;
const CR_FAILURE: u32 = 0x13;
const CR_BUFFER_SMALL: u32 = 0x1a;
const CR_INVALID_DATA: u32 = 0x1f;

const PROCESSOR_ARCHITECTURE_INTEL: u16 = 0;
const PROCESSOR_ARCHITECTURE_ARM: u16 = 5;
const PROCESSOR_ARCHITECTURE_IA64: u16 = 6;
const PROCESSOR_ARCHITECTURE_AMD64: u16 = 9;
const PROCESSOR_ARCHITECTURE_ARM64: u16 = 12;

const MAX_PATH_UNITS: usize = 0x104;
const MAX_MEDIA_PATH_UNITS: usize = 0x20a;
const MAX_INF_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INF_ENTRIES: usize = 1 << 18;
const MAX_SCAN_ENTRIES: usize = 8_192;
const MAX_SCAN_BYTES: u64 = MAX_INF_BYTES * 8;
const MAX_OEM_INDEX: u32 = 65_536;
const MAX_MANUFACTURERS: usize = 256;
const MAX_MODEL_LINES: usize = 2_048;
const MAX_LINE_FIELDS: usize = 64;
const MAX_HOST_DEVICES: u32 = 256;
const MAX_HOST_PROP_BYTES: usize = 64 * 1024;
const MAX_CLASS_KEYS: u32 = 256;
const MAX_CLASS_SUBKEYS: u32 = 256;
const MAX_REG_SZ_BYTES: u32 = 4096;

const INF_STYLE_WIN4: u32 = 2;
const ERROR_READ_FAULT: u32 = 30;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_EXPECTED_SECTION_NAME: u32 = 0xe000_0000;
const ERROR_BAD_SECTION_NAME_LINE: u32 = 0xe000_0001;
const ERROR_SECTION_NAME_TOO_LONG: u32 = 0xe000_0002;
const ERROR_WRONG_INF_STYLE: u32 = 0xe000_0100;
const ERROR_NOT_AN_INSTALLED_OEM_INF: u32 = 0xe000_023c;
const ERROR_INF_IN_USE_BY_DEVICES: u32 = 0xe000_023d;

// Retail add flags observed in setupapi!DriverStoreAddDriverPackageW &
// pSetupImportDriverPackage. Only ulFlags == 0 is implemented; all nonzero
// known retail bits fail closed with ERROR_NOT_SUPPORTED and unknown bits
// fail closed with ERROR_INVALID_FLAGS.
const KNOWN_RETAIL_ADD_FLAGS: u32 = 0x0001 | 0x0008 | 0x0020 | 0xd544;
const SUOI_FORCEDELETE: u32 = 0x0000_0001;

const CLASS_REG_ROOT: &str = r"SYSTEM\CurrentControlSet\Control\Class";
const DISPLAY_CLASS_GUID_STR: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";
const HID_CLASS_GUID_STR: &str = "{745a17a0-74d3-11d0-b6fe-00a0c90f57da}";

const GUID_DEVCLASS_DISPLAY: [u8; 16] = [
    0x68, 0xe9, 0x36, 0x4d, 0x25, 0xe3, 0xce, 0x11, 0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18,
];
const GUID_HIDCLASS: [u8; 16] = [
    0xa0, 0x17, 0x5a, 0x74, 0xd3, 0x74, 0xd0, 0x11, 0xb6, 0xfe, 0x00, 0xa0, 0xc9, 0x0f, 0x57, 0xda,
];

const DIGCF_PRESENT: u32 = 0x02;
const DICS_FLAG_GLOBAL: u32 = 0x01;
const DIREG_DRV: u32 = 0x02;
const SPDRP_HARDWAREID: u32 = 0x01;
const SPDRP_COMPATIBLEIDS: u32 = 0x02;
const DEVINFO_DATA_SIZE: usize = 32;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const REG_SZ: u32 = 1;
const REG_MULTI_SZ: u32 = 7;

#[derive(Clone)]
struct OwnedPackage {
    vroot_canon: PathBuf,
    staged_guest_inf: String,
    pkg_dir_name: String,
    staged_leaf: String,
    oem_leaf: String,
    dir_dev_ino: (u64, u64),
    inf_dev_ino: (u64, u64),
    oem_dev_ino: (u64, u64),
    inf_hash: u64,
    inf_len: usize,
}

static STORE_TX: OnceLock<Mutex<Vec<OwnedPackage>>> = OnceLock::new();

fn store_tx() -> &'static Mutex<Vec<OwnedPackage>> {
    STORE_TX.get_or_init(|| Mutex::new(Vec::new()))
}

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

struct OwnedInf(HANDLE);

impl Drop for OwnedInf {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            SetupCloseInfFile(self.0);
        }
    }
}

struct OwnedDevInfoSet(HANDLE);

impl Drop for OwnedDevInfoSet {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct OwnedRegKey(HANDLE);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Owned POSIX directory descriptor anchored via `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`.
struct OwnedDirFd(libc::c_int);

impl OwnedDirFd {
    fn raw(&self) -> libc::c_int {
        self.0
    }

    fn dup_cloexec(&self) -> Result<Self, u32> {
        let fd = unsafe { libc::dup(self.0) };
        if fd < 0 {
            return Err(last_errno_to_win32());
        }
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
        Ok(Self(fd))
    }
}

impl Drop for OwnedDirFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                let _ = libc::close(self.0);
            }
        }
    }
}

struct OwnedDirIter(*mut libc::DIR);

impl Drop for OwnedDirIter {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = libc::closedir(self.0);
            }
        }
    }
}

#[derive(Clone)]
struct VirtualRoot {
    raw_root: PathBuf,
    canon_root: PathBuf,
    dev: u64,
}

fn errno_to_pkg_err(errno: i32) -> u32 {
    match errno {
        libc::ENOENT => ERROR_FILE_NOT_FOUND,
        libc::ENOTDIR => ERROR_PATH_NOT_FOUND,
        libc::EEXIST => ERROR_ALREADY_EXISTS,
        libc::ENOTEMPTY => ERROR_DIR_NOT_EMPTY,
        libc::EACCES | libc::EPERM | libc::EROFS | libc::ELOOP | libc::EISDIR => {
            ERROR_ACCESS_DENIED
        }
        libc::ENOMEM => ERROR_NOT_ENOUGH_MEMORY,
        _ => ERROR_READ_FAULT,
    }
}

fn last_errno_to_win32() -> u32 {
    errno_to_pkg_err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
}

fn io_error_to_win32(e: std::io::Error) -> u32 {
    if let Some(code) = e.raw_os_error() {
        return errno_to_pkg_err(code);
    }
    match e.kind() {
        std::io::ErrorKind::NotFound => ERROR_FILE_NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => ERROR_ACCESS_DENIED,
        std::io::ErrorKind::AlreadyExists => ERROR_ALREADY_EXISTS,
        _ => ERROR_READ_FAULT,
    }
}

fn path_components_lower(p: &Path) -> Vec<String> {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect()
}

fn path_eq_or_under_ci(candidate: &Path, root: &Path) -> bool {
    let cc = path_components_lower(candidate);
    let rc = path_components_lower(root);
    !rc.is_empty() && cc.len() >= rc.len() && cc[..rc.len()] == rc[..]
}

fn is_forbidden_root_dir(canon: &Path) -> bool {
    if canon == Path::new("/") || canon.parent().is_none() {
        return true;
    }
    let lower = canon.to_string_lossy().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "/" | "/tmp"
            | "/private"
            | "/private/tmp"
            | "/var"
            | "/private/var"
            | "/users"
            | "/etc"
            | "/private/etc"
            | "/usr"
            | "/bin"
            | "/sbin"
            | "/dev"
            | "/system"
            | "/library"
            | "/volumes"
    )
}

fn cstring_from_path(p: &Path) -> Result<CString, u32> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| ERROR_INVALID_PARAMETER)
}

fn cstring_from_name(name: &str) -> Result<CString, u32> {
    if name.is_empty() || name.contains(['/', '\0']) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    CString::new(name.as_bytes()).map_err(|_| ERROR_INVALID_PARAMETER)
}

fn fd_stat(fd: libc::c_int) -> Result<libc::stat, u32> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(last_errno_to_win32());
    }
    Ok(st)
}

fn fstatat_nofollow(parent_fd: libc::c_int, name: &str) -> Result<libc::stat, u32> {
    let cname = cstring_from_name(name)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(parent_fd, cname.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0
    {
        return Err(last_errno_to_win32());
    }
    Ok(st)
}

fn stat_is_dir(st: &libc::stat) -> bool {
    (st.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFDIR as u32
}

fn stat_is_reg(st: &libc::stat) -> bool {
    (st.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFREG as u32
}

fn stat_is_symlink(st: &libc::stat) -> bool {
    (st.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFLNK as u32
}

#[cfg(target_vendor = "apple")]
fn fd_canonical_path(fd: libc::c_int) -> Result<PathBuf, u32> {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) } != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    if len == 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(PathBuf::from(OsStr::from_bytes(&buf[..len])))
}

/// Prove at operation time that an open directory fd is a real directory on the
/// virtual drive root's filesystem, canonically contained inside `vroot`, and
/// not protected against traversal.
fn prove_dir_fd(fd: libc::c_int, vroot: &VirtualRoot) -> Result<(u64, u64), u32> {
    let st = fd_stat(fd)?;
    if !stat_is_dir(&st) || (st.st_dev as u64) != vroot.dev {
        return Err(ERROR_ACCESS_DENIED);
    }
    if crate::path::is_protected_traversal_fd(fd) {
        return Err(ERROR_ACCESS_DENIED);
    }
    #[cfg(target_vendor = "apple")]
    {
        let actual = fd_canonical_path(fd)?;
        if actual == Path::new("/")
            || !path_eq_or_under_ci(&actual, &vroot.canon_root)
            || crate::path::is_host_private_keystore_path(&actual)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok((st.st_dev as u64, st.st_ino as u64))
}

/// Prove at operation time that an open regular file fd is on `vroot.dev`,
/// canonically contained inside `vroot`, and not a protected host object.
fn prove_reg_fd(fd: libc::c_int, vroot: &VirtualRoot, for_write: bool) -> Result<libc::stat, u32> {
    let st = fd_stat(fd)?;
    if !stat_is_reg(&st) || (st.st_dev as u64) != vroot.dev {
        return Err(ERROR_ACCESS_DENIED);
    }
    if for_write && crate::path::is_protected_fd(fd) {
        return Err(ERROR_ACCESS_DENIED);
    }
    #[cfg(target_vendor = "apple")]
    {
        let actual = fd_canonical_path(fd)?;
        if actual == Path::new("/")
            || !path_eq_or_under_ci(&actual, &vroot.canon_root)
            || crate::path::is_host_private_keystore_path(&actual)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        if for_write
            && (crate::path::is_protected_host_write(&actual)
                || crate::path::is_protected_host_remove_or_rename(&actual))
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(st)
}

fn list_dir_names_at(dir_fd: &OwnedDirFd, max_entries: usize) -> Result<Vec<String>, u32> {
    let dup = dir_fd.dup_cloexec()?;
    let raw_fd = dup.raw();
    std::mem::forget(dup);
    let dirp = unsafe { libc::fdopendir(raw_fd) };
    if dirp.is_null() {
        unsafe {
            let _ = libc::close(raw_fd);
        }
        return Err(last_errno_to_win32());
    }
    let guard = OwnedDirIter(dirp);
    let mut names = Vec::new();
    let mut seen = 0usize;
    loop {
        #[cfg(target_vendor = "apple")]
        unsafe {
            *libc::__error() = 0;
        }
        let ent = unsafe { libc::readdir(guard.0) };
        if ent.is_null() {
            #[cfg(target_vendor = "apple")]
            {
                let err = unsafe { *libc::__error() };
                if err != 0 {
                    return Err(errno_to_pkg_err(err));
                }
            }
            break;
        }
        let cstr = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        let Ok(name) = cstr.to_str() else {
            return Err(ERROR_INVALID_DATA);
        };
        if name == "." || name == ".." {
            continue;
        }
        seen += 1;
        if seen > max_entries {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

fn resolve_entry_name_ci(dir_fd: &OwnedDirFd, target: &str) -> Result<Option<String>, u32> {
    match fstatat_nofollow(dir_fd.raw(), target) {
        Ok(st) => {
            if stat_is_symlink(&st) {
                return Err(ERROR_ACCESS_DENIED);
            }
            return Ok(Some(target.to_owned()));
        }
        Err(ERROR_FILE_NOT_FOUND) => {}
        Err(e) => return Err(e),
    }
    let names = list_dir_names_at(dir_fd, MAX_SCAN_ENTRIES)?;
    for name in names {
        if name.eq_ignore_ascii_case(target) {
            let st = fstatat_nofollow(dir_fd.raw(), &name)?;
            if stat_is_symlink(&st) {
                return Err(ERROR_ACCESS_DENIED);
            }
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn open_child_dir_at(
    parent_fd: &OwnedDirFd,
    comp: &str,
    vroot: &VirtualRoot,
) -> Result<(OwnedDirFd, String, (u64, u64)), u32> {
    let Some(actual) = resolve_entry_name_ci(parent_fd, comp)? else {
        return Err(ERROR_FILE_NOT_FOUND);
    };
    let cname = cstring_from_name(&actual)?;
    let fd = unsafe {
        libc::openat(
            parent_fd.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if let Ok(st) = fstatat_nofollow(parent_fd.raw(), &actual) {
            if stat_is_symlink(&st) || !stat_is_dir(&st) {
                return Err(ERROR_ACCESS_DENIED);
            }
        }
        return Err(errno_to_pkg_err(errno));
    }
    let child = OwnedDirFd(fd);
    let dev_ino = prove_dir_fd(child.raw(), vroot)?;
    Ok((child, actual, dev_ino))
}

fn create_dir_exclusive_at(
    parent_fd: &OwnedDirFd,
    name: &str,
    vroot: &VirtualRoot,
) -> Result<(OwnedDirFd, (u64, u64)), u32> {
    prove_dir_fd(parent_fd.raw(), vroot)?;
    let cname = cstring_from_name(name)?;
    if unsafe { libc::mkdirat(parent_fd.raw(), cname.as_ptr(), 0o755 as libc::mode_t) } != 0 {
        return Err(last_errno_to_win32());
    }
    let fd = unsafe {
        libc::openat(
            parent_fd.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let err = last_errno_to_win32();
        let _ = unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) };
        return Err(err);
    }
    let child = OwnedDirFd(fd);
    let dev_ino = match prove_dir_fd(child.raw(), vroot) {
        Ok(di) => di,
        Err(e) => {
            drop(child);
            let _ = unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) };
            return Err(e);
        }
    };
    if crate::path::is_protected_fd(child.raw()) {
        drop(child);
        let _ = unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) };
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok((child, dev_ino))
}

fn write_file_exclusive_at(
    parent_fd: &OwnedDirFd,
    name: &str,
    data: &[u8],
    vroot: &VirtualRoot,
) -> Result<(u64, u64), u32> {
    prove_dir_fd(parent_fd.raw(), vroot)?;
    let cname = cstring_from_name(name)?;
    let fd = unsafe {
        libc::openat(
            parent_fd.raw(),
            cname.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            0o644 as libc::c_uint,
        )
    };
    if fd < 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != libc::EEXIST {
            if let Ok(st) = fstatat_nofollow(parent_fd.raw(), name) {
                if stat_is_symlink(&st) {
                    return Err(ERROR_ACCESS_DENIED);
                }
            }
        }
        return Err(errno_to_pkg_err(errno));
    }
    let mut file = unsafe { fs::File::from_raw_fd(fd) };
    let st = match prove_reg_fd(fd, vroot, true) {
        Ok(s) => s,
        Err(e) => {
            drop(file);
            let _ = unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), 0) };
            return Err(e);
        }
    };
    let dev_ino = (st.st_dev as u64, st.st_ino as u64);
    if let Err(e) = file.write_all(data).and_then(|()| file.flush()) {
        drop(file);
        let _ = unlink_verified_file_at(parent_fd, name, dev_ino, vroot);
        return Err(io_error_to_win32(e));
    }
    Ok(dev_ino)
}

fn read_file_bounded_at(
    parent_fd: &OwnedDirFd,
    name: &str,
    max: u64,
    vroot: &VirtualRoot,
) -> Result<(Vec<u8>, (u64, u64), String), u32> {
    prove_dir_fd(parent_fd.raw(), vroot)?;
    let Some(actual) = resolve_entry_name_ci(parent_fd, name)? else {
        return Err(ERROR_FILE_NOT_FOUND);
    };
    let cname = cstring_from_name(&actual)?;
    let fd = unsafe {
        libc::openat(
            parent_fd.raw(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(last_errno_to_win32());
    }
    let file = unsafe { fs::File::from_raw_fd(fd) };
    let st = prove_reg_fd(fd, vroot, false)?;
    if st.st_size < 0 || (st.st_size as u64) > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let expected_len = st.st_size as usize;
    let dev_ino = (st.st_dev as u64, st.st_ino as u64);
    let mut data = Vec::new();
    data.try_reserve_exact(expected_len)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(io_error_to_win32)?;
    if data.len() as u64 > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok((data, dev_ino, actual))
}

fn unlink_verified_file_at(
    parent_fd: &OwnedDirFd,
    name: &str,
    expected_dev_ino: (u64, u64),
    vroot: &VirtualRoot,
) -> Result<(), u32> {
    prove_dir_fd(parent_fd.raw(), vroot)?;
    let st = fstatat_nofollow(parent_fd.raw(), name)?;
    if !stat_is_reg(&st)
        || (st.st_dev as u64) != vroot.dev
        || (st.st_dev as u64, st.st_ino as u64) != expected_dev_ino
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let cname = cstring_from_name(name)?;
    if unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), 0) } != 0 {
        return Err(last_errno_to_win32());
    }
    Ok(())
}

fn rmdir_verified_at(
    parent_fd: &OwnedDirFd,
    name: &str,
    expected_dev_ino: (u64, u64),
    vroot: &VirtualRoot,
) -> Result<(), u32> {
    prove_dir_fd(parent_fd.raw(), vroot)?;
    let st = fstatat_nofollow(parent_fd.raw(), name)?;
    if !stat_is_dir(&st)
        || (st.st_dev as u64) != vroot.dev
        || (st.st_dev as u64, st.st_ino as u64) != expected_dev_ino
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let cname = cstring_from_name(name)?;
    if unsafe { libc::unlinkat(parent_fd.raw(), cname.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Err(last_errno_to_win32());
    }
    Ok(())
}

/// No-clobber transactional rollback guard for `CM_Add_Driver_PackageW`.
/// Records only the exclusively-created package directory and exclusively-created
/// files (never shared roots) together with their exact `(dev, ino)` so drop
/// never removes shared roots or externally replaced entries.
struct AddRollback {
    vroot: VirtualRoot,
    files: Vec<(OwnedDirFd, String, (u64, u64))>,
    dirs: Vec<(OwnedDirFd, String, (u64, u64))>,
    committed: bool,
}

impl AddRollback {
    fn new(vroot: VirtualRoot) -> Self {
        Self {
            vroot,
            files: Vec::new(),
            dirs: Vec::new(),
            committed: false,
        }
    }

    fn record_file(
        &mut self,
        parent: &OwnedDirFd,
        name: String,
        dev_ino: (u64, u64),
    ) -> Result<(), u32> {
        self.files.push((parent.dup_cloexec()?, name, dev_ino));
        Ok(())
    }

    fn record_dir(
        &mut self,
        parent: &OwnedDirFd,
        name: String,
        dev_ino: (u64, u64),
    ) -> Result<(), u32> {
        self.dirs.push((parent.dup_cloexec()?, name, dev_ino));
        Ok(())
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for AddRollback {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for (parent, name, dev_ino) in self.files.iter().rev() {
            let _ = unlink_verified_file_at(parent, name, *dev_ino, &self.vroot);
        }
        for (parent, name, dev_ino) in self.dirs.iter().rev() {
            let _ = rmdir_verified_at(parent, name, *dev_ino, &self.vroot);
        }
    }
}

fn driver_store_root() -> String {
    format!(r"{SYSTEM_DIR}\DriverStore")
}

fn repository_root() -> String {
    format!(r"{SYSTEM_DIR}\DriverStore\FileRepository")
}

fn system_inf_root() -> String {
    format!(r"{WINDOWS_DIR}\inf")
}

fn is_valid_retail_arch(arch: u16) -> bool {
    matches!(
        arch,
        PROCESSOR_ARCHITECTURE_INTEL
            | PROCESSOR_ARCHITECTURE_ARM
            | PROCESSOR_ARCHITECTURE_IA64
            | PROCESSOR_ARCHITECTURE_AMD64
            | PROCESSOR_ARCHITECTURE_ARM64
    )
}

fn is_reserved_dos_device(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name);
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_valid_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '%'])
        && !name.chars().any(char::is_control)
        && !is_reserved_dos_device(name)
}

fn is_inf_leaf(leaf: &str) -> bool {
    leaf.len() > 4 && leaf.to_ascii_lowercase().ends_with(".inf") && is_valid_component(leaf)
}

fn is_oem_published_leaf(leaf: &str) -> bool {
    if !is_valid_component(leaf) {
        return false;
    }
    let lower = leaf.to_ascii_lowercase();
    lower
        .strip_prefix("oem")
        .and_then(|n| n.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

/// Match `setupapi::inf::store::package_dir` (AMD64 / neutral / legacy hex only).
fn is_amd64_package_dir(dir: &str, leaf: &str) -> bool {
    if !is_inf_leaf(leaf) || !is_valid_component(dir) {
        return false;
    }
    let lower = dir.to_ascii_lowercase();
    let name = leaf.to_ascii_lowercase();
    let Some(suffix) = lower
        .strip_prefix(&name)
        .or_else(|| lower.strip_prefix(&name[..name.len() - 4]))
        .and_then(|s| s.strip_prefix('_'))
    else {
        return false;
    };
    let hash = suffix
        .strip_prefix("amd64_")
        .or_else(|| suffix.strip_prefix("neutral_"))
        .unwrap_or(suffix);
    !hash.is_empty() && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Strictly validate an absolute guest `C:\...` path ONLY. Rejects POSIX host
/// paths, UNC shares, NT/Win32 device paths, `%` expansions, forward slashes,
/// `.` / `..` traversal, reserved DOS names, non-`C:` drives (including `Z:\`),
/// removable volumes, and guest DOS symlinks/junctions.
fn validate_guest_c_path(path: &str, allow_trailing_sep: bool) -> Result<String, u32> {
    if path.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    if path.contains('/') || path.contains('%') || path.starts_with('\\') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1..3] != *b":\\" {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !bytes[0].eq_ignore_ascii_case(&b'c') {
        return Err(ERROR_ACCESS_DENIED);
    }
    let trimmed = if bytes.len() > 3 && path.ends_with('\\') {
        if !allow_trailing_sep {
            return Err(ERROR_INVALID_PARAMETER);
        }
        &path[..path.len() - 1]
    } else {
        path
    };
    if trimmed.len() > 3 && !trimmed[3..].split('\\').all(is_valid_component) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let canonical = format!("C:{}", &trimmed[2..]);
    if crate::path::is_removable(&canonical) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let resolved_dos = crate::kernel32::file::guest_dos_target(canonical.clone());
    if !resolved_dos.eq_ignore_ascii_case(&canonical) {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(canonical)
}

/// Resolve the active virtual drive root from the `C:` mount in the VFS mount
/// table, rejecting unmounted `C:`, host-root mounts, symlinked mounts, and
/// top-level host directories.
fn resolve_virtual_root() -> Result<(VirtualRoot, OwnedDirFd), u32> {
    let mounts = crate::path::list_mounts();
    let Some((_, c_host)) = mounts
        .iter()
        .find(|(prefix, _)| prefix.eq_ignore_ascii_case("C:"))
    else {
        return Err(ERROR_PATH_NOT_FOUND);
    };
    if !c_host.is_absolute() || c_host == Path::new("/") || c_host.parent().is_none() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let c_meta = fs::symlink_metadata(c_host).map_err(io_error_to_win32)?;
    if c_meta.is_symlink() || !c_meta.is_dir() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let canon_c = fs::canonicalize(c_host).map_err(io_error_to_win32)?;
    if is_forbidden_root_dir(&canon_c) {
        return Err(ERROR_ACCESS_DENIED);
    }

    // Standard `init_translator_mounts` layout mounts `C:\` -> `<root>/drive_c`
    // alongside `<root>/Windows` and `<root>/Temp`. When `C:\` points to a
    // non-symlink `drive_c` under a dedicated translator root, anchor at `<root>`;
    // otherwise anchor directly at `C:\`.
    let (raw_root, root_path) = if c_host.file_name() == Some(OsStr::new("drive_c")) {
        if let Some(parent) = c_host.parent() {
            let p_meta = fs::symlink_metadata(parent).map_err(io_error_to_win32)?;
            if p_meta.is_symlink() || !p_meta.is_dir() {
                return Err(ERROR_ACCESS_DENIED);
            }
            let canon_p = fs::canonicalize(parent).map_err(io_error_to_win32)?;
            if is_forbidden_root_dir(&canon_p) || canon_c != canon_p.join("drive_c") {
                return Err(ERROR_ACCESS_DENIED);
            }
            (parent.to_path_buf(), canon_p)
        } else {
            return Err(ERROR_ACCESS_DENIED);
        }
    } else {
        (c_host.clone(), canon_c)
    };

    let cpath = cstring_from_path(&root_path)?;
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(last_errno_to_win32());
    }
    let root_fd = OwnedDirFd(fd);
    let st = fd_stat(root_fd.raw())?;
    if !stat_is_dir(&st) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let vroot = VirtualRoot {
        raw_root,
        canon_root: root_path,
        dev: st.st_dev as u64,
    };
    prove_dir_fd(root_fd.raw(), &vroot)?;
    Ok((vroot, root_fd))
}

fn find_longest_c_mount(canonical: &str) -> Option<(String, PathBuf)> {
    let bytes = canonical.as_bytes();
    crate::path::list_mounts()
        .into_iter()
        .filter(|(prefix, _)| {
            (prefix.eq_ignore_ascii_case("C:")
                || prefix
                    .get(..3)
                    .is_some_and(|p| p.eq_ignore_ascii_case("C:\\")))
                && canonical
                    .get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                && matches!(bytes.get(prefix.len()), None | Some(b'\\'))
        })
        .max_by_key(|(prefix, _)| prefix.len())
}

fn has_submount_at_or_under(guest_prefix: &str) -> bool {
    let target = guest_prefix.trim_end_matches('\\');
    crate::path::list_mounts().into_iter().any(|(prefix, _)| {
        let p = prefix.trim_end_matches('\\');
        if p.eq_ignore_ascii_case(target) {
            return true;
        }
        p.len() > target.len()
            && p.get(..target.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(target))
            && p.as_bytes().get(target.len()) == Some(&b'\\')
    })
}

fn check_store_mount_boundaries() -> Result<(), u32> {
    if has_submount_at_or_under(&system_inf_root())
        || has_submount_at_or_under(&driver_store_root())
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(())
}

/// Open the longest-matching `C:\` mount for `canonical`, proving every step
/// from `vroot` down to the mount target via `openat(O_DIRECTORY | O_NOFOLLOW)`
/// on the same filesystem without crossing external mounts or symlinks.
fn open_mount_for_c_path(
    canonical: &str,
) -> Result<(VirtualRoot, OwnedDirFd, Vec<String>), u32> {
    let (vroot, root_fd) = resolve_virtual_root()?;
    let (mount_prefix, mount_host) =
        find_longest_c_mount(canonical).ok_or(ERROR_PATH_NOT_FOUND)?;
    if !mount_host.is_absolute() || mount_host == Path::new("/") {
        return Err(ERROR_ACCESS_DENIED);
    }
    let m_meta = fs::symlink_metadata(&mount_host).map_err(io_error_to_win32)?;
    if m_meta.is_symlink() || !m_meta.is_dir() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let canon_mount = fs::canonicalize(&mount_host).map_err(io_error_to_win32)?;
    if is_forbidden_root_dir(&canon_mount) || !path_eq_or_under_ci(&canon_mount, &vroot.canon_root)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Walk the mount host's lexical components relative to the virtual root so
    // any symlink parent below the virtual root is caught by O_NOFOLLOW.
    let rel_mount = mount_host
        .strip_prefix(&vroot.raw_root)
        .or_else(|_| mount_host.strip_prefix(&vroot.canon_root))
        .map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut cur_fd = root_fd;
    for comp in rel_mount.components() {
        let Some(name) = comp.as_os_str().to_str() else {
            return Err(ERROR_ACCESS_DENIED);
        };
        if !is_valid_component(name) {
            return Err(ERROR_ACCESS_DENIED);
        }
        let (next_fd, _, _) = open_child_dir_at(&cur_fd, name, &vroot)?;
        cur_fd = next_fd;
    }

    let rest = canonical[mount_prefix.len()..].trim_start_matches('\\');
    let comps: Vec<String> = rest
        .split('\\')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    Ok((vroot, cur_fd, comps))
}

fn open_existing_dir_under_c(
    guest: &str,
    allow_trailing_sep: bool,
) -> Result<(VirtualRoot, OwnedDirFd, (u64, u64)), u32> {
    let canonical = validate_guest_c_path(guest, allow_trailing_sep)?;
    let (vroot, mut cur_fd, comps) = open_mount_for_c_path(&canonical)?;
    let mut dev_ino = prove_dir_fd(cur_fd.raw(), &vroot)?;
    for comp in &comps {
        let (next_fd, _, di) = open_child_dir_at(&cur_fd, comp, &vroot)?;
        cur_fd = next_fd;
        dev_ino = di;
    }
    Ok((vroot, cur_fd, dev_ino))
}

/// Ensure a shared system root directory (such as `C:\Windows\inf` or
/// `C:\Windows\system32\DriverStore\FileRepository`) exists under the virtual
/// drive root. Created shared roots are never registered in `AddRollback`.
fn ensure_shared_root_dir(guest: &str) -> Result<(VirtualRoot, OwnedDirFd), u32> {
    check_store_mount_boundaries()?;
    let canonical = validate_guest_c_path(guest, false)?;
    let (vroot, mut cur_fd, comps) = open_mount_for_c_path(&canonical)?;
    for comp in &comps {
        match open_child_dir_at(&cur_fd, comp, &vroot) {
            Ok((next_fd, _, _)) => {
                cur_fd = next_fd;
            }
            Err(ERROR_FILE_NOT_FOUND) => {
                let cname = cstring_from_name(comp)?;
                if unsafe { libc::mkdirat(cur_fd.raw(), cname.as_ptr(), 0o755 as libc::mode_t) }
                    != 0
                {
                    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    if errno != libc::EEXIST {
                        return Err(errno_to_pkg_err(errno));
                    }
                }
                let (next_fd, _, _) = open_child_dir_at(&cur_fd, comp, &vroot)?;
                cur_fd = next_fd;
            }
            Err(e) => return Err(e),
        }
    }
    Ok((vroot, cur_fd))
}

fn read_guest_c_file_snapshot(
    guest: &str,
    max_bytes: u64,
) -> Result<(VirtualRoot, Vec<u8>, (u64, u64)), u32> {
    let canonical = validate_guest_c_path(guest, false)?;
    let Some((parent, leaf)) = canonical.rsplit_once('\\') else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if !is_valid_component(leaf) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let parent_guest = if parent.len() == 2 {
        &canonical[..3]
    } else {
        parent
    };
    let (vroot, parent_fd, _) = open_existing_dir_under_c(parent_guest, true)?;
    let (bytes, dev_ino, _) = read_file_bounded_at(&parent_fd, leaf, max_bytes, &vroot)?;
    Ok((vroot, bytes, dev_ino))
}

// ============================================================================
// In-memory INF snapshot parser & validator (zero disk re-reads)
// ============================================================================

struct InfLine {
    key: Option<String>,
    values: Vec<String>,
}

impl InfLine {
    fn field(&self, index: usize) -> Option<&str> {
        match index {
            0 => self
                .key
                .as_deref()
                .or_else(|| (self.values.len() == 1).then(|| self.values[0].as_str())),
            _ => self.values.get(index - 1).map(String::as_str),
        }
    }
}

struct InfSection {
    lines: Vec<InfLine>,
}

struct ParsedInf {
    sections: Vec<InfSection>,
    section_map: HashMap<String, usize>,
    strings: HashMap<String, String>,
}

fn truncate_utf16(text: &str, max_units: usize) -> &str {
    if text.len() <= max_units {
        return text;
    }
    let mut left = max_units;
    for (i, c) in text.char_indices() {
        if c.len_utf16() > left {
            return &text[..i];
        }
        left -= c.len_utf16();
    }
    text
}

fn decode_inf_bytes(bytes: &[u8]) -> String {
    let wide = bytes.starts_with(&[0xff, 0xfe])
        || (bytes.len() >= 4
            && bytes.len() % 2 == 0
            && bytes
                .iter()
                .take(128)
                .skip(1)
                .step_by(2)
                .filter(|&&c| c == 0)
                .count()
                > bytes.len().min(128) / 4);
    let text = if wide {
        let raw = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .into_owned()
    };
    text.split('\u{1a}')
        .next()
        .unwrap_or_default()
        .replace('\0', " ")
}

fn inf_physical_line(text: &str) -> (&str, bool) {
    let mut quoted = false;
    let mut part = text.trim_start();
    for (i, ch) in part.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                part = &part[..i];
                break;
            }
            _ => {}
        }
    }
    if quoted {
        return (part.trim_end_matches('\r'), false);
    }
    let part = part.trim_end();
    if part.ends_with('\\') {
        (
            part.trim_end_matches(|c: char| c.is_whitespace() || c == '\\'),
            true,
        )
    } else {
        (part, false)
    }
}

fn parse_inf_line(text: &str, budget: &mut usize) -> Result<InfLine, u32> {
    let mut key = None;
    let mut values = Vec::new();
    let mut field = String::new();
    let mut end = 0usize;
    let mut quoted = false;
    let mut iter = text.chars().peekable();
    let mut finish_field = |raw: &str| -> Result<String, u32> {
        *budget = budget.checked_sub(1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(truncate_utf16(raw, 511).to_owned())
    };
    while let Some(ch) = iter.next() {
        match ch {
            '"' if quoted && iter.peek() == Some(&'"') => {
                iter.next();
                field.push('"');
                end = field.len();
            }
            '"' => {
                quoted = !quoted;
                end = field.len();
            }
            ',' | '=' if !quoted && (ch == ',' || (key.is_none() && values.is_empty())) => {
                let parsed = finish_field(&field[..end])?;
                if ch == '=' {
                    key = Some(parsed);
                } else {
                    values.push(parsed);
                }
                field.clear();
                end = 0;
            }
            ch if !quoted && ch.is_whitespace() => {
                if !field.is_empty() {
                    field.push(ch);
                }
            }
            ch => {
                field.push(ch);
                end = field.len();
            }
        }
    }
    values.push(finish_field(&field[..end])?);
    Ok(InfLine { key, values })
}

impl ParsedInf {
    fn parse(bytes: &[u8]) -> Result<Self, u32> {
        let mut inf = Self {
            sections: Vec::new(),
            section_map: HashMap::new(),
            strings: HashMap::new(),
        };
        let text = decode_inf_bytes(bytes);
        let mut source = text.split('\n');
        let mut cur_section: Option<usize> = None;
        let mut had_stray = false;
        let mut budget = MAX_INF_ENTRIES;

        while let Some(raw) = source.next() {
            let trimmed = raw.trim_start();
            if let Some(rest) = trimmed.strip_prefix('[') {
                let (name, _) = rest.split_once(']').ok_or(ERROR_BAD_SECTION_NAME_LINE)?;
                if name.encode_utf16().count() > 255 {
                    return Err(ERROR_SECTION_NAME_TOO_LONG);
                }
                budget = budget.checked_sub(1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                let idx = *inf
                    .section_map
                    .entry(name.to_lowercase())
                    .or_insert_with(|| {
                        inf.sections.push(InfSection { lines: Vec::new() });
                        inf.sections.len() - 1
                    });
                cur_section = Some(idx);
                continue;
            }
            let (first, mut more) = inf_physical_line(raw);
            if first.is_empty() && !more {
                continue;
            }
            let mut joined = first.to_owned();
            while more {
                let Some(next) = source.next() else {
                    break;
                };
                let (part, continued) = inf_physical_line(next);
                joined.push_str(part);
                more = continued;
                if joined.len() > 64 * 1024 {
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
            }
            if joined.is_empty() {
                continue;
            }
            let Some(idx) = cur_section else {
                had_stray = true;
                continue;
            };
            let line = parse_inf_line(&joined, &mut budget)?;
            inf.sections[idx].lines.push(line);
        }

        if let Some(&idx) = inf.section_map.get("strings") {
            for line in &inf.sections[idx].lines {
                if let (Some(k), Some(v)) = (line.field(0), line.field(1)) {
                    inf.strings
                        .entry(k.to_lowercase())
                        .or_insert_with(|| v.to_owned());
                }
            }
        } else if had_stray {
            return Err(ERROR_EXPECTED_SECTION_NAME);
        }

        let signature = inf.value("version", "signature").unwrap_or_default();
        if !["$Chicago$", "$Windows NT$", "$Windows 95$"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&signature))
        {
            return Err(ERROR_WRONG_INF_STYLE);
        }

        Ok(inf)
    }

    fn expand(&self, text: &str) -> String {
        let mut rest = text;
        let mut out = String::new();
        while let Some((before, tail)) = rest.split_once('%') {
            let Some((key, after)) = tail.split_once('%') else {
                break;
            };
            out.push_str(before);
            if key.is_empty() {
                out.push('%');
            } else if let Some(val) = self.strings.get(&key.to_lowercase()) {
                out.push_str(val);
            } else {
                out.push('%');
                out.push_str(key);
                out.push('%');
            }
            rest = after;
            if out.len() > 4 * 4097 {
                break;
            }
        }
        out.push_str(rest);
        truncate_utf16(&out, 4097).to_owned()
    }

    fn section_lines(&self, name: &str) -> Option<&[InfLine]> {
        self.section_map
            .get(&name.to_lowercase())
            .map(|&idx| self.sections[idx].lines.as_slice())
    }

    fn value(&self, section: &str, key: &str) -> Option<String> {
        let lines = self.section_lines(section)?;
        for line in lines {
            if let Some(k) = line.field(0) {
                if self.expand(k).eq_ignore_ascii_case(key) {
                    return line.field(1).map(|v| self.expand(v));
                }
            }
        }
        None
    }

    /// True if `[Version]` contains any non-empty `CatalogFile` or `CatalogFile.*`
    /// directive.
    fn has_catalog_directive(&self) -> bool {
        let Some(lines) = self.section_lines("version") else {
            return false;
        };
        for line in lines {
            let Some(raw_key) = line.field(0) else {
                continue;
            };
            let key = self.expand(raw_key);
            let trimmed_key = key.trim();
            let is_cat = trimmed_key.eq_ignore_ascii_case("CatalogFile")
                || trimmed_key
                    .get(..12)
                    .is_some_and(|p| p.eq_ignore_ascii_case("CatalogFile."));
            if !is_cat {
                continue;
            }
            if let Some(raw_val) = line.field(1) {
                if !self.expand(raw_val).trim().is_empty() {
                    return true;
                }
            }
        }
        false
    }

    /// Reject any INF that targets a live host Display or HID device HWID,
    /// failing closed if `[Manufacturer]` or model sections exceed scan limits.
    fn targets_host_device(&self, host_hwids: &HashSet<String>) -> Result<bool, u32> {
        let Some(mfg_lines) = self.section_lines("manufacturer") else {
            return Ok(false);
        };
        if mfg_lines.len() > MAX_MANUFACTURERS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }

        let mut model_sections = Vec::new();
        let mut seen_sections = HashSet::new();
        for line in mfg_lines {
            if line.values.len() > MAX_LINE_FIELDS {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let Some(raw_base) = line.values.first() else {
                continue;
            };
            let base = self.expand(raw_base).trim().to_owned();
            if base.is_empty() {
                continue;
            }
            if seen_sections.insert(base.to_ascii_lowercase()) {
                model_sections.push(base.clone());
            }
            for raw_deco in line.values.iter().skip(1) {
                let deco = self.expand(raw_deco);
                let deco = deco.trim();
                if !deco.is_empty() {
                    let decorated = format!("{base}.{deco}");
                    if seen_sections.insert(decorated.to_ascii_lowercase()) {
                        model_sections.push(decorated);
                    }
                }
            }
        }

        let mut total_lines = 0usize;
        for sec in model_sections {
            let Some(lines) = self.section_lines(&sec) else {
                continue;
            };
            for line in lines {
                total_lines += 1;
                if total_lines > MAX_MODEL_LINES || line.values.len() > MAX_LINE_FIELDS {
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
                for raw_hwid in line.values.iter().skip(1) {
                    let hwid = self.expand(raw_hwid);
                    let norm = hwid.trim().to_ascii_lowercase();
                    if !norm.is_empty() && host_hwids.contains(&norm) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

unsafe fn write_u32_checked(ptr: *mut u32, value: u32) -> bool {
    if !cfgmgr::accessible(ptr as usize, std::mem::size_of::<u32>(), true) {
        return false;
    }
    ptr.write_unaligned(value);
    true
}

unsafe fn write_wide_checked(dst: LPWSTR, units: &[u16]) -> bool {
    let Some(bytes) = units.len().checked_mul(2) else {
        return false;
    };
    if !cfgmgr::accessible(dst as usize, bytes, true) {
        return false;
    }
    for (i, &unit) in units.iter().enumerate() {
        dst.add(i).write_unaligned(unit);
    }
    true
}

unsafe fn read_bounded_wide(ptr: LPCWSTR, max_units: usize) -> Result<String, WideReadError> {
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
            return Ok(String::from_utf16_lossy(&out));
        }
        out.push(unit);
    }
    Err(WideReadError::TooLong)
}

unsafe fn read_optional_wide(
    ptr: LPCWSTR,
    max_units: usize,
) -> Result<Option<String>, WideReadError> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_bounded_wide(ptr, max_units).map(Some)
}

fn parse_multi_sz_wide(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for pair in bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            if cur.is_empty() {
                break;
            }
            out.push(String::from_utf16_lossy(&cur));
            cur.clear();
        } else {
            cur.push(unit);
        }
    }
    if !cur.is_empty() {
        out.push(String::from_utf16_lossy(&cur));
    }
    out
}

/// Collect hardware/compatible IDs of all present host Display and HID devices,
/// failing closed on over-limit device inventories or unexpected SetupAPI errors.
unsafe fn collect_host_device_hwids() -> Result<HashSet<String>, u32> {
    let mut hwids = HashSet::new();
    let display = primary_display_adapter();
    if !display.pci_id.is_empty() {
        hwids.insert(display.pci_id.to_ascii_lowercase());
    }
    for class_guid in [&GUID_DEVCLASS_DISPLAY, &GUID_HIDCLASS] {
        set_last_error(ERROR_SUCCESS);
        let set = OwnedDevInfoSet(SetupDiGetClassDevsW(
            class_guid.as_ptr(),
            null(),
            null_mut(),
            DIGCF_PRESENT,
        ));
        if set.0.is_null() || set.0 == INVALID_HANDLE_VALUE {
            return Err(match last_error() {
                ERROR_SUCCESS => ERROR_ACCESS_DENIED,
                err => err,
            });
        }
        for idx in 0..=MAX_HOST_DEVICES {
            let mut dev = [0u8; DEVINFO_DATA_SIZE];
            dev[0..4].copy_from_slice(&(DEVINFO_DATA_SIZE as u32).to_le_bytes());
            set_last_error(ERROR_SUCCESS);
            if SetupDiEnumDeviceInfo(set.0, idx, dev.as_mut_ptr()) == FALSE {
                let err = last_error();
                if err == ERROR_NO_MORE_ITEMS {
                    break;
                }
                return Err(if err == ERROR_SUCCESS {
                    ERROR_GEN_FAILURE
                } else {
                    err
                });
            }
            if idx == MAX_HOST_DEVICES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            for prop in [SPDRP_HARDWAREID, SPDRP_COMPATIBLEIDS] {
                let mut reg_ty = 0u32;
                let mut req = 0u32;
                let mut buf = vec![0u8; 2048];
                set_last_error(ERROR_SUCCESS);
                let mut ok = SetupDiGetDeviceRegistryPropertyW(
                    set.0,
                    dev.as_ptr(),
                    prop,
                    &mut reg_ty,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                );
                if ok == FALSE && last_error() == ERROR_INSUFFICIENT_BUFFER {
                    let needed = req as usize;
                    if needed == 0 || needed > MAX_HOST_PROP_BYTES {
                        return Err(ERROR_NOT_ENOUGH_MEMORY);
                    }
                    buf.resize(needed, 0);
                    set_last_error(ERROR_SUCCESS);
                    ok = SetupDiGetDeviceRegistryPropertyW(
                        set.0,
                        dev.as_ptr(),
                        prop,
                        &mut reg_ty,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut req,
                    );
                }
                if ok != FALSE {
                    if reg_ty == REG_MULTI_SZ || reg_ty == REG_SZ {
                        let valid_len = (req as usize).min(buf.len());
                        for id in parse_multi_sz_wide(&buf[..valid_len]) {
                            let lower = id.trim().to_ascii_lowercase();
                            if !lower.is_empty() {
                                hwids.insert(lower);
                            }
                        }
                    }
                } else {
                    let err = last_error();
                    if !matches!(
                        err,
                        ERROR_INVALID_DATA | ERROR_NOT_FOUND | ERROR_FILE_NOT_FOUND
                    ) {
                        return Err(if err == ERROR_SUCCESS {
                            ERROR_GEN_FAILURE
                        } else {
                            err
                        });
                    }
                }
            }
        }
    }
    Ok(hwids)
}

fn fnv1a_64_package_hash(arch: u16, leaf_lower: &str, inf: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&arch.to_le_bytes());
    mix(leaf_lower.as_bytes());
    mix(&[0xff]);
    mix(inf);
    h
}

struct StagedScanHit {
    guest_inf: String,
    leaf: String,
    dir_dev_ino: (u64, u64),
    inf_dev_ino: (u64, u64),
    entry_count: usize,
}

/// Scan `FileRepository` strictly through verified `DirFd` descriptors for
/// AMD64 packages whose INF content matches `inf_bytes`, failing closed on
/// over-limit inventories or symlink/mount hazards.
fn scan_staged_by_bytes(
    vroot: &VirtualRoot,
    repo_fd: &OwnedDirFd,
    inf_bytes: &[u8],
) -> Result<Vec<StagedScanHit>, u32> {
    let repo_root = repository_root();
    let mut entries_seen = 0usize;
    let mut bytes_left = MAX_SCAN_BYTES;
    let mut hits = Vec::new();

    let dir_names = list_dir_names_at(repo_fd, MAX_SCAN_ENTRIES)?;
    for dir_name in dir_names {
        entries_seen += 1;
        if entries_seen > MAX_SCAN_ENTRIES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        if !is_valid_component(&dir_name) {
            continue;
        }
        let st = match fstatat_nofollow(repo_fd.raw(), &dir_name) {
            Ok(s) => s,
            Err(ERROR_FILE_NOT_FOUND) => continue,
            Err(e) => return Err(e),
        };
        if stat_is_symlink(&st) {
            return Err(ERROR_ACCESS_DENIED);
        }
        if !stat_is_dir(&st) {
            continue;
        }
        let (dir_fd, _, dir_dev_ino) = open_child_dir_at(repo_fd, &dir_name, vroot)?;
        let file_names = list_dir_names_at(&dir_fd, MAX_SCAN_ENTRIES)?;
        let entry_count = file_names.len();
        for leaf in file_names {
            entries_seen += 1;
            if entries_seen > MAX_SCAN_ENTRIES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            if !is_amd64_package_dir(&dir_name, &leaf) {
                continue;
            }
            let fst = match fstatat_nofollow(dir_fd.raw(), &leaf) {
                Ok(s) => s,
                Err(ERROR_FILE_NOT_FOUND) => continue,
                Err(e) => return Err(e),
            };
            if stat_is_symlink(&fst) {
                return Err(ERROR_ACCESS_DENIED);
            }
            if !stat_is_reg(&fst) || fst.st_size < 0 || (fst.st_size as u64) != inf_bytes.len() as u64
            {
                continue;
            }
            let cap = bytes_left.min(MAX_INF_BYTES);
            if cap < inf_bytes.len() as u64 {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let (cand_bytes, inf_dev_ino, actual_leaf) =
                read_file_bounded_at(&dir_fd, &leaf, cap, vroot)?;
            bytes_left -= cand_bytes.len() as u64;
            if cand_bytes == inf_bytes {
                hits.push(StagedScanHit {
                    guest_inf: format!(r"{repo_root}\{dir_name}\{actual_leaf}"),
                    leaf: actual_leaf,
                    dir_dev_ino,
                    inf_dev_ino,
                    entry_count,
                });
            }
        }
    }
    Ok(hits)
}

struct PublishedScanHit {
    oem_leaf: String,
    dev_ino: (u64, u64),
}

/// Scan `C:\Windows\inf` through a verified `DirFd` for all `oemN.inf` files
/// matching `inf_bytes`, failing closed on over-limit inventories.
fn scan_published_oem_by_bytes(
    vroot: &VirtualRoot,
    infs_fd: &OwnedDirFd,
    inf_bytes: &[u8],
) -> Result<Vec<PublishedScanHit>, u32> {
    let mut bytes_left = MAX_SCAN_BYTES;
    let mut hits = Vec::new();
    let names = list_dir_names_at(infs_fd, MAX_SCAN_ENTRIES)?;
    for leaf in names {
        if !is_oem_published_leaf(&leaf) {
            continue;
        }
        let st = match fstatat_nofollow(infs_fd.raw(), &leaf) {
            Ok(s) => s,
            Err(ERROR_FILE_NOT_FOUND) => continue,
            Err(e) => return Err(e),
        };
        if stat_is_symlink(&st) {
            return Err(ERROR_ACCESS_DENIED);
        }
        if !stat_is_reg(&st) || st.st_size < 0 || (st.st_size as u64) != inf_bytes.len() as u64 {
            continue;
        }
        let cap = bytes_left.min(MAX_INF_BYTES);
        if cap < inf_bytes.len() as u64 {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let (data, dev_ino, actual_leaf) = read_file_bounded_at(infs_fd, &leaf, cap, vroot)?;
        bytes_left -= data.len() as u64;
        if data == inf_bytes {
            hits.push(PublishedScanHit {
                oem_leaf: actual_leaf,
                dev_ino,
            });
        }
    }
    Ok(hits)
}

/// Fail-closed check for a matching non-OEM inbox INF in `C:\Windows\inf`.
fn has_matching_inbox_inf(
    vroot: &VirtualRoot,
    infs_fd: &OwnedDirFd,
    original_leaf: &str,
    inf_bytes: &[u8],
) -> Result<bool, u32> {
    if is_oem_published_leaf(original_leaf) {
        return Ok(false);
    }
    match read_file_bounded_at(infs_fd, original_leaf, MAX_INF_BYTES, vroot) {
        Ok((bytes, _, _)) => Ok(bytes == inf_bytes),
        Err(ERROR_FILE_NOT_FOUND) => Ok(false),
        Err(e) => Err(e),
    }
}

fn publish_oem_exclusive(
    vroot: &VirtualRoot,
    infs_fd: &OwnedDirFd,
    inf_bytes: &[u8],
    rollback: &mut AddRollback,
) -> Result<(String, (u64, u64)), u32> {
    for n in 0..MAX_OEM_INDEX {
        let oem_leaf = format!("oem{n}.inf");
        match write_file_exclusive_at(infs_fd, &oem_leaf, inf_bytes, vroot) {
            Ok(dev_ino) => {
                rollback.record_file(infs_fd, oem_leaf.clone(), dev_ino)?;
                return Ok((oem_leaf, dev_ino));
            }
            Err(ERROR_ALREADY_EXISTS) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ERROR_NOT_ENOUGH_MEMORY)
}

fn allocate_and_create_pkg_dir_exclusive(
    vroot: &VirtualRoot,
    repo_fd: &OwnedDirFd,
    leaf_lower: &str,
    hash: u64,
    rollback: &mut AddRollback,
) -> Result<(String, OwnedDirFd, (u64, u64)), u32> {
    for salt in 0u32..64 {
        let dir_name = if salt == 0 {
            format!("{leaf_lower}_amd64_{hash:016x}")
        } else {
            format!("{leaf_lower}_amd64_{:016x}", hash.wrapping_add(u64::from(salt)))
        };
        match create_dir_exclusive_at(repo_fd, &dir_name, vroot) {
            Ok((dir_fd, dev_ino)) => {
                rollback.record_dir(repo_fd, dir_name.clone(), dev_ino)?;
                return Ok((dir_name, dir_fd, dev_ino));
            }
            Err(ERROR_ALREADY_EXISTS) => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ERROR_NOT_ENOUGH_MEMORY)
}

unsafe fn verify_staged_via_setupapi(staged_guest_inf: &str, oem_leaf: &str) -> Result<(), u32> {
    let staged_w = to_wide_z(staged_guest_inf);
    set_last_error(ERROR_SUCCESS);
    let hinf = OwnedInf(SetupOpenInfFileW(
        staged_w.as_ptr(),
        null(),
        INF_STYLE_WIN4,
        null_mut(),
    ));
    if hinf.0.is_null() || hinf.0 == INVALID_HANDLE_VALUE {
        return Err(match last_error() {
            ERROR_SUCCESS => ERROR_WRONG_INF_STYLE,
            err => err,
        });
    }
    drop(hinf);

    let oem_w = to_wide_z(oem_leaf);
    let mut loc = [0u16; MAX_PATH_UNITS];
    let mut req = 0u32;
    set_last_error(ERROR_SUCCESS);
    if SetupGetInfDriverStoreLocationW(
        oem_w.as_ptr(),
        null(),
        null(),
        loc.as_mut_ptr(),
        loc.len() as u32,
        &mut req,
    ) == FALSE
    {
        return Err(match last_error() {
            ERROR_SUCCESS => ERROR_GEN_FAILURE,
            err => err,
        });
    }
    let end = loc.iter().position(|&u| u == 0).unwrap_or(loc.len());
    let resolved = String::from_utf16_lossy(&loc[..end]);
    if !resolved.eq_ignore_ascii_case(staged_guest_inf) {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(())
}

unsafe fn query_reg_sz_checked(key: HANDLE, value_name: &str) -> Result<Option<String>, u32> {
    let name_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut cb = 0u32;
    let st = RegQueryValueExW(key, name_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut cb);
    if st == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if st != ERROR_SUCCESS {
        return Err(st);
    }
    if ty != REG_SZ {
        return Ok(None);
    }
    if cb == 0 {
        return Ok(None);
    }
    if cb > MAX_REG_SZ_BYTES || cb % 2 != 0 {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut raw = vec![0u8; cb as usize];
    let st2 = RegQueryValueExW(
        key,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    if st2 != ERROR_SUCCESS {
        return Err(st2);
    }
    if ty != REG_SZ {
        return Ok(None);
    }
    let units: Vec<u16> = raw[..(cb as usize).min(raw.len())]
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    let trimmed = text.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

/// Match an installed device `InfPath` strictly against this specific package's
/// published OEM leaf (`oemN.inf`), full published OEM path (`C:\Windows\inf\oemN.inf`),
/// or exact staged DriverStore path. Never match bare staged-INF leaf names or
/// unrelated directories.
fn inf_path_matches_package(installed: &str, oem_leaf: Option<&str>, staged_guest_inf: &str) -> bool {
    let installed = installed.trim();
    if installed.is_empty() {
        return false;
    }
    if installed.eq_ignore_ascii_case(staged_guest_inf) {
        return true;
    }
    if let Some(oem) = oem_leaf {
        if installed.eq_ignore_ascii_case(oem) {
            return true;
        }
        let full_oem = format!(r"{}\{oem}", system_inf_root());
        if installed.eq_ignore_ascii_case(&full_oem) {
            return true;
        }
    }
    false
}

enum DeviceUsage {
    Unused,
    SyntheticGuest,
    HostDevice,
}

/// Inspect live Display devices and `HKLM\SYSTEM\CurrentControlSet\Control\Class`
/// for active `InfPath` bindings, failing closed on over-limit inventories or
/// unexpected errors.
unsafe fn check_package_device_usage(
    oem_leaf: Option<&str>,
    staged_guest_inf: &str,
) -> Result<DeviceUsage, u32> {
    // 1. Check the live host Display adapter driver key directly via SetupAPI.
    set_last_error(ERROR_SUCCESS);
    let display_set = OwnedDevInfoSet(SetupDiGetClassDevsW(
        GUID_DEVCLASS_DISPLAY.as_ptr(),
        null(),
        null_mut(),
        DIGCF_PRESENT,
    ));
    if display_set.0.is_null() || display_set.0 == INVALID_HANDLE_VALUE {
        return Err(match last_error() {
            ERROR_SUCCESS => ERROR_ACCESS_DENIED,
            err => err,
        });
    }
    for idx in 0..=MAX_HOST_DEVICES {
        let mut dev = [0u8; DEVINFO_DATA_SIZE];
        dev[0..4].copy_from_slice(&(DEVINFO_DATA_SIZE as u32).to_le_bytes());
        set_last_error(ERROR_SUCCESS);
        if SetupDiEnumDeviceInfo(display_set.0, idx, dev.as_mut_ptr()) == FALSE {
            let err = last_error();
            if err == ERROR_NO_MORE_ITEMS {
                break;
            }
            return Err(if err == ERROR_SUCCESS {
                ERROR_GEN_FAILURE
            } else {
                err
            });
        }
        if idx == MAX_HOST_DEVICES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let key = OwnedRegKey(SetupDiOpenDevRegKey(
            display_set.0,
            dev.as_ptr(),
            DICS_FLAG_GLOBAL,
            0,
            DIREG_DRV,
            KEY_QUERY_VALUE,
        ));
        if !key.0.is_null() && key.0 != INVALID_HANDLE_VALUE {
            if let Some(inf) = query_reg_sz_checked(key.0, "InfPath")? {
                if inf_path_matches_package(&inf, oem_leaf, staged_guest_inf) {
                    return Ok(DeviceUsage::HostDevice);
                }
            }
        }
    }

    // 2. Scan HKLM\SYSTEM\CurrentControlSet\Control\Class\<ClassGuid>\<Ordinal>\InfPath.
    let mut found_guest = false;
    let class_root_w = to_wide_z(CLASS_REG_ROOT);
    let mut root_h = null_mut();
    let root_st = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        class_root_w.as_ptr(),
        0,
        KEY_ENUMERATE_SUB_KEYS,
        &mut root_h,
    );
    if root_st == ERROR_FILE_NOT_FOUND {
        return Ok(DeviceUsage::Unused);
    }
    if root_st != ERROR_SUCCESS {
        return Err(root_st);
    }
    let root_key = OwnedRegKey(root_h);
    for class_idx in 0..=MAX_CLASS_KEYS {
        let mut cls_name = [0u16; 256];
        let mut cls_len = cls_name.len() as u32;
        let st = RegEnumKeyExW(
            root_key.0,
            class_idx,
            cls_name.as_mut_ptr(),
            &mut cls_len,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if st == ERROR_NO_MORE_ITEMS {
            break;
        }
        if st == ERROR_MORE_DATA || class_idx == MAX_CLASS_KEYS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        if st != ERROR_SUCCESS {
            return Err(st);
        }
        let cls_str = String::from_utf16_lossy(&cls_name[..cls_len as usize]);
        let is_host_class = cls_str.eq_ignore_ascii_case(DISPLAY_CLASS_GUID_STR)
            || cls_str.eq_ignore_ascii_case(HID_CLASS_GUID_STR);
        let cls_path_w = to_wide_z(&format!(r"{CLASS_REG_ROOT}\{cls_str}"));
        let mut cls_h = null_mut();
        let cst = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            cls_path_w.as_ptr(),
            0,
            KEY_ENUMERATE_SUB_KEYS,
            &mut cls_h,
        );
        if cst == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if cst != ERROR_SUCCESS {
            return Err(cst);
        }
        let cls_key = OwnedRegKey(cls_h);
        for sub_idx in 0..=MAX_CLASS_SUBKEYS {
            let mut sub_name = [0u16; 128];
            let mut sub_len = sub_name.len() as u32;
            let sst = RegEnumKeyExW(
                cls_key.0,
                sub_idx,
                sub_name.as_mut_ptr(),
                &mut sub_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if sst == ERROR_NO_MORE_ITEMS {
                break;
            }
            if sst == ERROR_MORE_DATA || sub_idx == MAX_CLASS_SUBKEYS {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            if sst != ERROR_SUCCESS {
                return Err(sst);
            }
            let sub_str = String::from_utf16_lossy(&sub_name[..sub_len as usize]);
            let drv_path_w = to_wide_z(&format!(r"{CLASS_REG_ROOT}\{cls_str}\{sub_str}"));
            let mut drv_h = null_mut();
            let dst = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                drv_path_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut drv_h,
            );
            if dst == ERROR_FILE_NOT_FOUND {
                continue;
            }
            if dst != ERROR_SUCCESS {
                return Err(dst);
            }
            let drv_key = OwnedRegKey(drv_h);
            if let Some(inf) = query_reg_sz_checked(drv_key.0, "InfPath")? {
                if inf_path_matches_package(&inf, oem_leaf, staged_guest_inf) {
                    if is_host_class {
                        return Ok(DeviceUsage::HostDevice);
                    }
                    found_guest = true;
                }
            }
        }
    }

    Ok(if found_guest {
        DeviceUsage::SyntheticGuest
    } else {
        DeviceUsage::Unused
    })
}

enum AddOutcome {
    Done(u32),
    Fault,
}

unsafe fn add_driver_package_impl(
    inf_path_raw: &str,
    media_location_raw: Option<&str>,
    driver_store_inf_path: LPWSTR,
    driver_store_inf_path_len: *mut u32,
    cap: u32,
) -> AddOutcome {
    if let Err(e) = check_store_mount_boundaries() {
        return AddOutcome::Done(e);
    }
    let full_inf = match validate_guest_c_path(inf_path_raw, false) {
        Ok(p) => p,
        Err(e) => return AddOutcome::Done(e),
    };
    let Some((_, inf_leaf)) = full_inf.rsplit_once('\\') else {
        return AddOutcome::Done(ERROR_INVALID_PARAMETER);
    };
    if !is_inf_leaf(inf_leaf) {
        return AddOutcome::Done(ERROR_INVALID_PARAMETER);
    }

    if let Some(raw_media) = media_location_raw.filter(|s| !s.is_empty()) {
        match open_existing_dir_under_c(raw_media, true) {
            Ok(_) => {}
            Err(ERROR_FILE_NOT_FOUND) => return AddOutcome::Done(ERROR_PATH_NOT_FOUND),
            Err(e) => return AddOutcome::Done(e),
        }
    }

    // Read a single verified byte snapshot from an operation-time proven fd.
    let (vroot, inf_bytes, _) = match read_guest_c_file_snapshot(&full_inf, MAX_INF_BYTES) {
        Ok(v) => v,
        Err(e) => return AddOutcome::Done(e),
    };

    // Parse & validate the exact byte snapshot in memory (zero disk re-reads).
    let parsed_inf = match ParsedInf::parse(&inf_bytes) {
        Ok(p) => p,
        Err(e) => return AddOutcome::Done(e),
    };
    if parsed_inf.has_catalog_directive() {
        return AddOutcome::Done(ERROR_NOT_SUPPORTED);
    }
    let host_hwids = match collect_host_device_hwids() {
        Ok(h) => h,
        Err(e) => return AddOutcome::Done(e),
    };
    match parsed_inf.targets_host_device(&host_hwids) {
        Ok(true) => return AddOutcome::Done(ERROR_ACCESS_DENIED),
        Ok(false) => {}
        Err(e) => return AddOutcome::Done(e),
    }

    let leaf_lower = inf_leaf.to_ascii_lowercase();
    let hash = fnv1a_64_package_hash(PROCESSOR_ARCHITECTURE_AMD64, &leaf_lower, &inf_bytes);
    let repo_guest = repository_root();
    let inf_root_guest = system_inf_root();

    let mut owned = store_tx().lock().unwrap_or_else(|e| e.into_inner());

    // Inspect existing FileRepository and C:\Windows\inf via verified DirFds.
    let existing_staged = match open_existing_dir_under_c(&repo_guest, false) {
        Ok((rv, repo_fd, _)) => {
            if rv.canon_root != vroot.canon_root || rv.dev != vroot.dev {
                return AddOutcome::Done(ERROR_ACCESS_DENIED);
            }
            match scan_staged_by_bytes(&vroot, &repo_fd, &inf_bytes) {
                Ok(h) => h,
                Err(e) => return AddOutcome::Done(e),
            }
        }
        Err(ERROR_FILE_NOT_FOUND) => Vec::new(),
        Err(e) => return AddOutcome::Done(e),
    };

    let (existing_published, inbox_conflict) = match open_existing_dir_under_c(&inf_root_guest, false)
    {
        Ok((iv, infs_fd, _)) => {
            if iv.canon_root != vroot.canon_root || iv.dev != vroot.dev {
                return AddOutcome::Done(ERROR_ACCESS_DENIED);
            }
            let pubs = match scan_published_oem_by_bytes(&vroot, &infs_fd, &inf_bytes) {
                Ok(p) => p,
                Err(e) => return AddOutcome::Done(e),
            };
            let inbox = match has_matching_inbox_inf(&vroot, &infs_fd, inf_leaf, &inf_bytes) {
                Ok(b) => b,
                Err(e) => return AddOutcome::Done(e),
            };
            (pubs, inbox)
        }
        Err(ERROR_FILE_NOT_FOUND) => (Vec::new(), false),
        Err(e) => return AddOutcome::Done(e),
    };

    if inbox_conflict {
        return AddOutcome::Done(ERROR_ACCESS_DENIED);
    }

    // If any byte-identical package already exists in FileRepository or C:\Windows\inf,
    // allow idempotent re-add ONLY if it is a single clean owned package whose
    // staged directory, staged INF, and published OEM INF inodes all match.
    if !existing_staged.is_empty() || !existing_published.is_empty() {
        if existing_staged.len() != 1 || existing_published.len() != 1 {
            return AddOutcome::Done(ERROR_ACCESS_DENIED);
        }
        let stg = &existing_staged[0];
        let pub_hit = &existing_published[0];
        if stg.entry_count != 1 || !stg.leaf.eq_ignore_ascii_case(inf_leaf) {
            return AddOutcome::Done(ERROR_ACCESS_DENIED);
        }
        let is_owned = owned.iter().any(|rec| {
            rec.vroot_canon == vroot.canon_root
                && rec.dir_dev_ino == stg.dir_dev_ino
                && rec.inf_dev_ino == stg.inf_dev_ino
                && rec.oem_dev_ino == pub_hit.dev_ino
                && rec.oem_leaf.eq_ignore_ascii_case(&pub_hit.oem_leaf)
                && rec.staged_guest_inf.eq_ignore_ascii_case(&stg.guest_inf)
                && rec.inf_hash == hash
                && rec.inf_len == inf_bytes.len()
        });
        if !is_owned {
            return AddOutcome::Done(ERROR_ACCESS_DENIED);
        }
        if let Err(e) = verify_staged_via_setupapi(&stg.guest_inf, &pub_hit.oem_leaf) {
            return AddOutcome::Done(e);
        }
        let out_units = to_wide_z(&stg.guest_inf);
        if out_units.len() > MAX_PATH_UNITS {
            return AddOutcome::Done(ERROR_FILENAME_EXCED_RANGE);
        }
        if out_units.len() > cap as usize {
            return AddOutcome::Done(ERROR_INSUFFICIENT_BUFFER);
        }
        if !write_wide_checked(driver_store_inf_path, &out_units) {
            return AddOutcome::Fault;
        }
        if !write_u32_checked(driver_store_inf_path_len, out_units.len() as u32) {
            return AddOutcome::Fault;
        }
        return AddOutcome::Done(ERROR_SUCCESS);
    }

    // Pre-check output path length and guest writability before mutating the store.
    let predicted_path = format!(r"{repo_guest}\{leaf_lower}_amd64_{hash:016x}\{leaf_lower}");
    let needed_check = predicted_path.encode_utf16().count() + 1;
    if needed_check > MAX_PATH_UNITS {
        return AddOutcome::Done(ERROR_FILENAME_EXCED_RANGE);
    }
    if needed_check > cap as usize {
        return AddOutcome::Done(ERROR_INSUFFICIENT_BUFFER);
    }
    if !cfgmgr::accessible(driver_store_inf_path as usize, needed_check * 2, true) {
        return AddOutcome::Fault;
    }

    // Ensure shared roots exist (never recorded in AddRollback so rollback never
    // deletes or touches shared system directories).
    let (repo_vroot, repo_fd) = match ensure_shared_root_dir(&repo_guest) {
        Ok(v) => v,
        Err(e) => return AddOutcome::Done(e),
    };
    if repo_vroot.canon_root != vroot.canon_root || repo_vroot.dev != vroot.dev {
        return AddOutcome::Done(ERROR_ACCESS_DENIED);
    }

    let mut rollback = AddRollback::new(vroot.clone());

    let (pkg_dir_name, pkg_dir_fd, dir_dev_ino) =
        match allocate_and_create_pkg_dir_exclusive(&vroot, &repo_fd, &leaf_lower, hash, &mut rollback)
        {
            Ok(v) => v,
            Err(e) => return AddOutcome::Done(e),
        };
    let staged_guest_inf = format!(r"{repo_guest}\{pkg_dir_name}\{leaf_lower}");
    let inf_dev_ino = match write_file_exclusive_at(&pkg_dir_fd, &leaf_lower, &inf_bytes, &vroot) {
        Ok(di) => {
            if let Err(e) = rollback.record_file(&pkg_dir_fd, leaf_lower.clone(), di) {
                return AddOutcome::Done(e);
            }
            di
        }
        Err(e) => return AddOutcome::Done(e),
    };

    let (infs_vroot, infs_fd) = match ensure_shared_root_dir(&inf_root_guest) {
        Ok(v) => v,
        Err(e) => return AddOutcome::Done(e),
    };
    if infs_vroot.canon_root != vroot.canon_root || infs_vroot.dev != vroot.dev {
        return AddOutcome::Done(ERROR_ACCESS_DENIED);
    }

    let (oem_leaf, oem_dev_ino) =
        match publish_oem_exclusive(&vroot, &infs_fd, &inf_bytes, &mut rollback) {
            Ok(v) => v,
            Err(e) => return AddOutcome::Done(e),
        };

    if let Err(e) = verify_staged_via_setupapi(&staged_guest_inf, &oem_leaf) {
        return AddOutcome::Done(e);
    }

    let out_units = to_wide_z(&staged_guest_inf);
    if out_units.len() > MAX_PATH_UNITS {
        return AddOutcome::Done(ERROR_FILENAME_EXCED_RANGE);
    }
    if out_units.len() > cap as usize {
        return AddOutcome::Done(ERROR_INSUFFICIENT_BUFFER);
    }
    if !write_wide_checked(driver_store_inf_path, &out_units) {
        return AddOutcome::Fault;
    }
    if !write_u32_checked(driver_store_inf_path_len, out_units.len() as u32) {
        return AddOutcome::Fault;
    }

    owned.push(OwnedPackage {
        vroot_canon: vroot.canon_root,
        staged_guest_inf,
        pkg_dir_name,
        staged_leaf: leaf_lower,
        oem_leaf,
        dir_dev_ino,
        inf_dev_ino,
        oem_dev_ino,
        inf_hash: hash,
        inf_len: inf_bytes.len(),
    });
    rollback.commit();
    AddOutcome::Done(ERROR_SUCCESS)
}

unsafe fn delete_driver_package_impl(target_raw: &str, flags: u32) -> u32 {
    if target_raw.is_empty() {
        return ERROR_FILE_NOT_FOUND;
    }
    if target_raw.contains('/') || target_raw.contains('%') || target_raw.starts_with('\\') {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = check_store_mount_boundaries() {
        return e;
    }

    let mut owned = store_tx().lock().unwrap_or_else(|e| e.into_inner());
    let inf_root = system_inf_root();
    let repo_root = repository_root();

    enum DeleteTarget {
        PublishedOem(String),
        StagedPath {
            full: String,
            pkg_dir_name: String,
            leaf: String,
        },
    }

    let parsed_target = if !target_raw.contains(['\\', ':']) {
        if !is_valid_component(target_raw) {
            return ERROR_INVALID_PARAMETER;
        }
        if !is_oem_published_leaf(target_raw) {
            let probe = format!(r"{inf_root}\{target_raw}");
            if let Err(e) = read_guest_c_file_snapshot(&probe, MAX_INF_BYTES) {
                return e;
            }
            return ERROR_NOT_AN_INSTALLED_OEM_INF;
        }
        DeleteTarget::PublishedOem(target_raw.to_owned())
    } else {
        let full = match validate_guest_c_path(target_raw, false) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let Some((parent, leaf)) = full.rsplit_once('\\') else {
            return ERROR_INVALID_PARAMETER;
        };
        if !is_inf_leaf(leaf) {
            return ERROR_INVALID_PARAMETER;
        }
        if parent.eq_ignore_ascii_case(&inf_root) {
            if !is_oem_published_leaf(leaf) {
                if let Err(e) = read_guest_c_file_snapshot(&full, MAX_INF_BYTES) {
                    return e;
                }
                return ERROR_NOT_AN_INSTALLED_OEM_INF;
            }
            DeleteTarget::PublishedOem(leaf.to_owned())
        } else {
            let Some((grandparent, pkg_dir_name)) = parent.rsplit_once('\\') else {
                return ERROR_FILE_NOT_FOUND;
            };
            if !grandparent.eq_ignore_ascii_case(&repo_root)
                || !is_amd64_package_dir(pkg_dir_name, leaf)
            {
                return ERROR_FILE_NOT_FOUND;
            }
            DeleteTarget::StagedPath {
                pkg_dir_name: pkg_dir_name.to_owned(),
                leaf: leaf.to_owned(),
                full,
            }
        }
    };

    // Open shared roots read-only via verified DirFds (never create/modify shared roots).
    let (vroot, infs_fd, _) = match open_existing_dir_under_c(&inf_root, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let (rv, repo_fd, _) = match open_existing_dir_under_c(&repo_root, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if rv.canon_root != vroot.canon_root || rv.dev != vroot.dev {
        return ERROR_ACCESS_DENIED;
    }

    // Read target INF snapshot directly from its verified fd and validate in-memory.
    let (target_bytes, target_dev_ino) = match &parsed_target {
        DeleteTarget::PublishedOem(oem_leaf) => {
            match read_file_bounded_at(&infs_fd, oem_leaf, MAX_INF_BYTES, &vroot) {
                Ok((bytes, di, _)) => (bytes, di),
                Err(e) => return e,
            }
        }
        DeleteTarget::StagedPath {
            pkg_dir_name,
            leaf,
            ..
        } => {
            let (pkg_fd, _, _) = match open_child_dir_at(&repo_fd, pkg_dir_name, &vroot) {
                Ok(v) => v,
                Err(e) => return e,
            };
            match read_file_bounded_at(&pkg_fd, leaf, MAX_INF_BYTES, &vroot) {
                Ok((bytes, di, _)) => (bytes, di),
                Err(e) => return e,
            }
        }
    };

    let parsed_inf = match ParsedInf::parse(&target_bytes) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if parsed_inf.has_catalog_directive() {
        return ERROR_NOT_SUPPORTED;
    }

    // Locate the strictly owned package record for this target.
    let Some(owned_idx) = owned.iter().position(|rec| {
        rec.vroot_canon == vroot.canon_root
            && rec.inf_len == target_bytes.len()
            && match &parsed_target {
                DeleteTarget::PublishedOem(oem_leaf) => {
                    rec.oem_leaf.eq_ignore_ascii_case(oem_leaf) && rec.oem_dev_ino == target_dev_ino
                }
                DeleteTarget::StagedPath { full, .. } => {
                    rec.staged_guest_inf.eq_ignore_ascii_case(full)
                        && rec.inf_dev_ino == target_dev_ino
                }
            }
    }) else {
        return ERROR_ACCESS_DENIED;
    };

    let rec = owned[owned_idx].clone();

    // Prove on-disk staged dir, staged INF, and published OEM INF still match
    // our exact ownership `(dev, ino)` and exact snapshot bytes.
    let (pkg_dir_fd, actual_pkg_dir, actual_dir_di) =
        match open_child_dir_at(&repo_fd, &rec.pkg_dir_name, &vroot) {
            Ok(v) => v,
            Err(e) => return e,
        };
    if actual_dir_di != rec.dir_dev_ino {
        return ERROR_ACCESS_DENIED;
    }
    let (staged_bytes, actual_inf_di, actual_staged_leaf) =
        match read_file_bounded_at(&pkg_dir_fd, &rec.staged_leaf, MAX_INF_BYTES, &vroot) {
            Ok(v) => v,
            Err(e) => return e,
        };
    if actual_inf_di != rec.inf_dev_ino || staged_bytes != target_bytes {
        return ERROR_ACCESS_DENIED;
    }
    let (oem_bytes, actual_oem_di, actual_oem_leaf) =
        match read_file_bounded_at(&infs_fd, &rec.oem_leaf, MAX_INF_BYTES, &vroot) {
            Ok(v) => v,
            Err(e) => return e,
        };
    if actual_oem_di != rec.oem_dev_ino || oem_bytes != target_bytes {
        return ERROR_ACCESS_DENIED;
    }

    // Guard shared package ownership: refuse deletion if any other staged dir,
    // duplicate OEM INF, or matching inbox INF shares this package's identity.
    let staged_hits = match scan_staged_by_bytes(&vroot, &repo_fd, &target_bytes) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if staged_hits.len() != 1 || staged_hits[0].dir_dev_ino != rec.dir_dev_ino {
        return ERROR_INVALID_DATA;
    }
    let pub_hits = match scan_published_oem_by_bytes(&vroot, &infs_fd, &target_bytes) {
        Ok(h) => h,
        Err(e) => return e,
    };
    if pub_hits.len() != 1 || pub_hits[0].dev_ino != rec.oem_dev_ino {
        return ERROR_ACCESS_DENIED;
    }
    match has_matching_inbox_inf(&vroot, &infs_fd, &rec.staged_leaf, &target_bytes) {
        Ok(true) => return ERROR_ACCESS_DENIED,
        Ok(false) => {}
        Err(e) => return e,
    }

    // Enforce device-in-use and host-device protection (exact InfPath matching,
    // fail-closed inventory limits) before modifying any files.
    match check_package_device_usage(Some(&actual_oem_leaf), &rec.staged_guest_inf) {
        Ok(DeviceUsage::HostDevice) => return ERROR_ACCESS_DENIED,
        Ok(DeviceUsage::SyntheticGuest) if (flags & SUOI_FORCEDELETE) == 0 => {
            return ERROR_INF_IN_USE_BY_DEVICES;
        }
        Ok(DeviceUsage::SyntheticGuest | DeviceUsage::Unused) => {}
        Err(e) => return e,
    }

    // Verify pkg_dir contains ONLY our staged INF before removing anything.
    let pkg_entries = match list_dir_names_at(&pkg_dir_fd, MAX_SCAN_ENTRIES) {
        Ok(e) => e,
        Err(e) => return e,
    };
    if pkg_entries.len() != 1 || !pkg_entries[0].eq_ignore_ascii_case(&actual_staged_leaf) {
        return ERROR_DIR_NOT_EMPTY;
    }

    // Transactional no-clobber removal (never creates temp files in shared roots):
    // 1. Unlink staged INF (verified dev/ino).
    if let Err(e) = unlink_verified_file_at(&pkg_dir_fd, &actual_staged_leaf, actual_inf_di, &vroot)
    {
        return e;
    }

    // 2. Remove pkg_dir (verified dev/ino). On failure (e.g. concurrent ENOTEMPTY),
    //    restore staged INF via exclusive create (no-clobber).
    if let Err(e) = rmdir_verified_at(&repo_fd, &actual_pkg_dir, actual_dir_di, &vroot) {
        if let Ok(restored_di) =
            write_file_exclusive_at(&pkg_dir_fd, &actual_staged_leaf, &target_bytes, &vroot)
        {
            owned[owned_idx].inf_dev_ino = restored_di;
        }
        return e;
    }
    drop(pkg_dir_fd);

    // 3. Unlink published OEM INF (verified dev/ino). On failure, restore pkg_dir
    //    and staged INF via exclusive create (no-clobber).
    if let Err(e) = unlink_verified_file_at(&infs_fd, &actual_oem_leaf, actual_oem_di, &vroot) {
        if let Ok((restored_dir_fd, restored_dir_di)) =
            create_dir_exclusive_at(&repo_fd, &actual_pkg_dir, &vroot)
        {
            owned[owned_idx].dir_dev_ino = restored_dir_di;
            if let Ok(restored_inf_di) =
                write_file_exclusive_at(&restored_dir_fd, &actual_staged_leaf, &target_bytes, &vroot)
            {
                owned[owned_idx].inf_dev_ino = restored_inf_di;
            }
        }
        return e;
    }

    owned.remove(owned_idx);
    ERROR_SUCCESS
}

/// Stage a guest-local AMD64 driver package into `DriverStore\FileRepository`
/// and publish its OEM INF under `C:\Windows\inf` (`cfgmgr32.dll` Win11 ord
/// `#11`, RVA `0x22aa0`, inner `Local_CM_Add_Driver_Package` RVA `0x22bc0`).
pub unsafe extern "win64" fn CM_Add_Driver_PackageW(
    driver_inf_path: LPCWSTR,
    source_media_location: LPCWSTR,
    processor_architecture: u16,
    client_desktop: LPCWSTR,
    _log_token: u64,
    driver_store_inf_path: LPWSTR,
    driver_store_inf_path_len: *mut u32,
    add_status: *mut u32,
    flags: u32,
) -> u32 {
    let _restore = RestoreLastError(last_error());

    // Retail order (Local_CM_Add_Driver_Package 0x180022c65..0x180022cd7):
    // 1. Required non-null pointers -> CR_INVALID_POINTER (0x03).
    if driver_inf_path.is_null()
        || driver_store_inf_path_len.is_null()
        || driver_store_inf_path.is_null()
        || add_status.is_null()
    {
        return CR_INVALID_POINTER;
    }

    // 2. Validate *pulDriverStoreInfPathLen >= 0x104 before zeroing it.
    if !cfgmgr::accessible(driver_store_inf_path_len as usize, 4, true) {
        return CR_FAILURE;
    }
    let cap = driver_store_inf_path_len.read_unaligned();
    if cap < MAX_PATH_UNITS as u32 {
        return CR_BUFFER_SMALL;
    }
    driver_store_inf_path_len.write_unaligned(0);

    // 3. Validate ProcessorArchitecture in {0, 5, 6, 9, 12} -> CR_INVALID_DATA (0x1f).
    if !is_valid_retail_arch(processor_architecture) {
        return CR_INVALID_DATA;
    }

    // 4. Zero *pdwAddStatus and pszDriverStoreInfPath[0] (SEH -> CR_FAILURE).
    if !write_u32_checked(add_status, ERROR_SUCCESS) {
        return CR_FAILURE;
    }
    if !write_wide_checked(driver_store_inf_path, &[0u16]) {
        return CR_FAILURE;
    }

    // 5. Bounded checked unaligned string reads matching umpnpmgr limits.
    let inf_path = match read_bounded_wide(driver_inf_path, MAX_PATH_UNITS) {
        Ok(s) => s,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_u32_checked(add_status, ERROR_INVALID_DATA) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };
    let media_location = match read_optional_wide(source_media_location, MAX_MEDIA_PATH_UNITS) {
        Ok(s) => s,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_u32_checked(add_status, ERROR_INVALID_DATA) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };
    let _desktop = match read_optional_wide(client_desktop, MAX_PATH_UNITS) {
        Ok(s) => s,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_u32_checked(add_status, ERROR_INVALID_DATA) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };

    // 6. Flag checks: unknown bits -> ERROR_INVALID_FLAGS; any nonzero known retail
    //    flag -> ERROR_NOT_SUPPORTED (never silently ignored).
    if flags & !KNOWN_RETAIL_ADD_FLAGS != 0 {
        return if write_u32_checked(add_status, ERROR_INVALID_FLAGS) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    }
    if flags != 0 {
        return if write_u32_checked(add_status, ERROR_NOT_SUPPORTED) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    }

    // 7. Only AMD64 (9) is supported in line with setupapi::inf::store.
    if processor_architecture != PROCESSOR_ARCHITECTURE_AMD64 {
        return if write_u32_checked(add_status, ERROR_NOT_SUPPORTED) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    }

    match add_driver_package_impl(
        &inf_path,
        media_location.as_deref(),
        driver_store_inf_path,
        driver_store_inf_path_len,
        cap,
    ) {
        AddOutcome::Done(status) => {
            if write_u32_checked(add_status, status) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            }
        }
        AddOutcome::Fault => CR_FAILURE,
    }
}

/// Stage a guest-local AMD64 driver package on the specified local machine
/// handle (`cfgmgr32.dll` Win11 ord `#12`, RVA `0x27180`).
pub unsafe extern "win64" fn CM_Add_Driver_Package_ExW(
    driver_inf_path: LPCWSTR,
    source_media_location: LPCWSTR,
    processor_architecture: u16,
    client_desktop: LPCWSTR,
    log_token: u64,
    driver_store_inf_path: LPWSTR,
    driver_store_inf_path_len: *mut u32,
    add_status: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    if !cfgmgr::local_machine(machine) {
        return CR_INVALID_POINTER;
    }
    CM_Add_Driver_PackageW(
        driver_inf_path,
        source_media_location,
        processor_architecture,
        client_desktop,
        log_token,
        driver_store_inf_path,
        driver_store_inf_path_len,
        add_status,
        flags,
    )
}

/// Delete an owned guest-local OEM driver package from `C:\Windows\inf` and
/// `DriverStore\FileRepository` with no-clobber rollback on failure
/// (`cfgmgr32.dll` Win11 ord `#38`, RVA `0x272a0`, inner
/// `Local_CM_Delete_Driver_Package` RVA `0x2d534`).
pub unsafe extern "win64" fn CM_Delete_Driver_PackageW(
    driver_inf_path: LPCWSTR,
    client_desktop: LPCWSTR,
    _log_token: u64,
    delete_status: *mut u32,
    flags: u32,
) -> u32 {
    let _restore = RestoreLastError(last_error());

    // Retail order (Local_CM_Delete_Driver_Package 0x18002d590..0x18002d59c):
    if driver_inf_path.is_null() || delete_status.is_null() {
        return CR_INVALID_POINTER;
    }
    if !write_u32_checked(delete_status, ERROR_SUCCESS) {
        return CR_FAILURE;
    }

    let target = match read_bounded_wide(driver_inf_path, MAX_PATH_UNITS) {
        Ok(s) => s,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_u32_checked(delete_status, ERROR_INVALID_DATA) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };
    let _desktop = match read_optional_wide(client_desktop, MAX_PATH_UNITS) {
        Ok(s) => s,
        Err(WideReadError::Fault) => return CR_FAILURE,
        Err(WideReadError::TooLong) => {
            return if write_u32_checked(delete_status, ERROR_INVALID_DATA) {
                CR_SUCCESS
            } else {
                CR_FAILURE
            };
        }
    };

    if flags & !SUOI_FORCEDELETE != 0 {
        return if write_u32_checked(delete_status, ERROR_INVALID_FLAGS) {
            CR_SUCCESS
        } else {
            CR_FAILURE
        };
    }

    let status = delete_driver_package_impl(&target, flags);
    if write_u32_checked(delete_status, status) {
        CR_SUCCESS
    } else {
        CR_FAILURE
    }
}

/// Delete an owned guest-local OEM driver package on the specified local machine
/// handle (`cfgmgr32.dll` Win11 ord `#39`, RVA `0x27390`).
pub unsafe extern "win64" fn CM_Delete_Driver_Package_ExW(
    driver_inf_path: LPCWSTR,
    client_desktop: LPCWSTR,
    log_token: u64,
    delete_status: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    if !cfgmgr::local_machine(machine) {
        return CR_INVALID_POINTER;
    }
    CM_Delete_Driver_PackageW(
        driver_inf_path,
        client_desktop,
        log_token,
        delete_status,
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::setupapi::{
        CM_Connect_MachineW, CM_Disconnect_Machine, DriverStoreEnumDriverPackageW,
        DriverStoreFindDriverPackageW, SetupCopyOEMInfW,
    };
    use crate::strings::from_wide;
    use crate::types::{HRESULT, S_OK, TRUE};

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_SIZE: usize = 0x4000;
    const KEY_SET_VALUE: u32 = 0x0002;
    const SP_COPY_REPLACEONLY: u32 = 0x02;

    /// Isolated temporary virtual guest drive mirroring `init_translator_mounts`
    /// (`C:\` -> `<tmp>/drive_c`, `C:\Windows` -> `<tmp>/Windows`,
    /// `C:\Windows\Temp` -> `<tmp>/Temp`) so tests never touch actual user files.
    struct StoreFixture {
        root: PathBuf,
        windows: PathBuf,
        driver_store: PathBuf,
        store: PathBuf,
        infs: PathBuf,
        src: PathBuf,
        src_guest: String,
        _m_c: crate::path::tests::ScopedMountGuard,
        _m_win: crate::path::tests::ScopedMountGuard,
        _m_tmp: crate::path::tests::ScopedMountGuard,
    }

    impl StoreFixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(1);
            let root = loop {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let candidate = std::env::temp_dir().join(format!(
                    "pf-cm-pkg301-{}-{id}",
                    std::process::id()
                ));
                match fs::create_dir(&candidate) {
                    Ok(()) => break candidate,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("creating isolated temp drive: {e}"),
                }
            };
            let drive_c = root.join("drive_c");
            let windows = root.join("Windows");
            let temp = root.join("Temp");
            let system32 = windows.join("system32");
            let driver_store = system32.join("DriverStore");
            let store = driver_store.join("FileRepository");
            let infs = windows.join("inf");
            let src = drive_c.join("pkg301_src");
            fs::create_dir_all(&store).unwrap();
            fs::create_dir_all(&infs).unwrap();
            fs::create_dir_all(&temp).unwrap();
            fs::create_dir_all(&src).unwrap();

            let m_c = crate::path::tests::scoped_mount_for_test(r"C:\", &drive_c);
            let m_win = crate::path::tests::scoped_mount_for_test(r"C:\Windows", &windows);
            let m_tmp = crate::path::tests::scoped_mount_for_test(r"C:\Windows\Temp", &temp);
            Self {
                root,
                windows,
                driver_store,
                store,
                infs,
                src,
                src_guest: r"C:\pkg301_src".to_owned(),
                _m_c: m_c,
                _m_win: m_win,
                _m_tmp: m_tmp,
            }
        }

        fn write_src(&self, name: &str, body: &[u8]) -> String {
            fs::write(self.src.join(name), body).unwrap();
            format!(r"{}\{name}", self.src_guest)
        }
    }

    impl Drop for StoreFixture {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.infs, fs::Permissions::from_mode(0o755));
            let _ = fs::set_permissions(&self.windows, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    struct ScopedRegKeys(Vec<String>);

    impl ScopedRegKeys {
        fn new() -> Self {
            Self(Vec::new())
        }

        unsafe fn set_inf_path(&mut self, subkey: &str, inf_path: &str) {
            let key_w = to_wide_z(subkey);
            let mut kh = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    key_w.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    KEY_SET_VALUE,
                    null_mut(),
                    &mut kh,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let val_name = to_wide_z("InfPath");
            let val_data = to_wide_z(inf_path);
            assert_eq!(
                RegSetValueExW(
                    kh,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    val_data.as_ptr().cast(),
                    (val_data.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(kh), ERROR_SUCCESS);
            self.0.push(subkey.to_owned());
        }
    }

    impl Drop for ScopedRegKeys {
        fn drop(&mut self) {
            for subkey in self.0.drain(..).rev() {
                let w = to_wide_z(&subkey);
                unsafe {
                    let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, w.as_ptr());
                }
            }
        }
    }

    fn valid_inf(tag: &str, hwid: &str) -> Vec<u8> {
        format!(
            "[Version]\r\n\
             Signature=\"$Windows NT$\"\r\n\
             Class=Pkg301Class\r\n\
             ClassGUID={{c1d2e3f4-1122-3344-5566-778899aabbcc}}\r\n\
             Provider=\"Pkg301Vendor\"\r\n\
             DriverVer=06/15/2025,1.0.0.0\r\n\
             [Manufacturer]\r\n\
             \"Pkg301Vendor\"=Models,NTamd64\r\n\
             [Models.NTamd64]\r\n\
             \"{tag}\"=InstallSec,{hwid}\r\n\
             [InstallSec.NTamd64]\r\n"
        )
        .into_bytes()
    }

    #[repr(C)]
    struct EnumInfoW {
        flags: u32,
        arch: u16,
        locale: [u16; 85],
        published: [u16; 260],
    }

    struct EnumCollector {
        items: Vec<(String, u16, String)>,
    }

    unsafe extern "win64" fn collect_enum_cb(
        inf_path: u64,
        info: u64,
        ctx: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let out = &mut *(ctx as *mut EnumCollector);
        let path = from_wide(inf_path as LPCWSTR);
        let rec = (info as *const EnumInfoW).read_unaligned();
        let pub_end = rec.published.iter().position(|&u| u == 0).unwrap_or(rec.published.len());
        let pub_name = String::from_utf16_lossy(&rec.published[..pub_end]);
        out.items.push((path, rec.arch, pub_name));
        TRUE as u64
    }

    #[test]
    fn pkg301_exports_bind_with_exact_win64_signatures() {
        let add_fn: unsafe extern "win64" fn(
            LPCWSTR,
            LPCWSTR,
            u16,
            LPCWSTR,
            u64,
            LPWSTR,
            *mut u32,
            *mut u32,
            u32,
        ) -> u32 = CM_Add_Driver_PackageW;
        let add_ex_fn: unsafe extern "win64" fn(
            LPCWSTR,
            LPCWSTR,
            u16,
            LPCWSTR,
            u64,
            LPWSTR,
            *mut u32,
            *mut u32,
            u32,
            HANDLE,
        ) -> u32 = CM_Add_Driver_Package_ExW;
        let del_fn: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, u64, *mut u32, u32) -> u32 =
            CM_Delete_Driver_PackageW;
        let del_ex_fn: unsafe extern "win64" fn(
            LPCWSTR,
            LPCWSTR,
            u64,
            *mut u32,
            u32,
            HANDLE,
        ) -> u32 = CM_Delete_Driver_Package_ExW;

        assert_eq!(
            crate::lookup("cfgmgr32.dll", "CM_Add_Driver_PackageW"),
            Some(add_fn as *const ())
        );
        assert_eq!(
            crate::lookup("cfgmgr32.dll", "CM_Add_Driver_Package_ExW"),
            Some(add_ex_fn as *const ())
        );
        assert_eq!(
            crate::lookup("cfgmgr32.dll", "CM_Delete_Driver_PackageW"),
            Some(del_fn as *const ())
        );
        assert_eq!(
            crate::lookup("cfgmgr32.dll", "CM_Delete_Driver_Package_ExW"),
            Some(del_ex_fn as *const ())
        );
        for name in [
            "CM_Add_Driver_PackageW",
            "CM_Add_Driver_Package_ExW",
            "CM_Delete_Driver_PackageW",
            "CM_Delete_Driver_Package_ExW",
        ] {
            let ptr = crate::lookup("cfgmgr32.dll", name).unwrap();
            assert!(!crate::is_wine_stub(ptr), "{name} must not remain a wine stub");
        }
    }

    #[test]
    fn add_and_delete_interoperate_with_live_setupapi_driver_store() {
        let fx = StoreFixture::new();
        let inf_path = fx.write_src("alpha301.inf", &valid_inf("Alpha301", r"ROOT\PKG301_ALPHA"));
        let beta_inf = fx.write_src("beta301.inf", &valid_inf("Beta301", r"ROOT\PKG301_BETA"));

        unsafe {
            let inf_w = to_wide_z(&inf_path);
            let mut unaligned_in = vec![0xaau8; inf_w.len() * 2 + 4];
            for (i, &u) in inf_w.iter().enumerate() {
                unaligned_in[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut out_raw = vec![0xccu8; MAX_PATH_UNITS * 2 + 6];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<u16>();
            let mut len_raw = [0xeeu8; 8];
            let len_ptr = len_raw.as_mut_ptr().add(1).cast::<u32>();
            len_ptr.write_unaligned(MAX_PATH_UNITS as u32);
            let mut st_raw = [0xddu8; 8];
            let st_ptr = st_raw.as_mut_ptr().add(1).cast::<u32>();
            st_ptr.write_unaligned(0x1234_5678);

            let media_w = to_wide_z(&fx.src_guest);
            let desktop_w = to_wide_z(r"WinSta0\Default");

            set_last_error(0x4321);
            assert_eq!(
                CM_Add_Driver_PackageW(
                    unaligned_in.as_ptr().add(1).cast::<u16>(),
                    media_w.as_ptr(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    desktop_w.as_ptr(),
                    0x1122_3344_5566_7788,
                    out_ptr,
                    len_ptr,
                    st_ptr,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(last_error(), 0x4321);
            assert_eq!(st_ptr.read_unaligned(), ERROR_SUCCESS);
            let staged_path = from_wide(out_ptr);
            assert_eq!(
                len_ptr.read_unaligned() as usize,
                staged_path.encode_utf16().count() + 1
            );
            assert!(
                staged_path
                    .to_ascii_lowercase()
                    .starts_with(&repository_root().to_ascii_lowercase())
            );
            assert!(staged_path.to_ascii_lowercase().ends_with(r"\alpha301.inf"));
            assert!(fx.infs.join("oem0.inf").is_file());

            // Live DriverStoreFindDriverPackageW resolves the exact staged path.
            let mut find_buf = [0u16; MAX_PATH_UNITS];
            let mut find_len = MAX_PATH_UNITS as u32;
            assert_eq!(
                DriverStoreFindDriverPackageW(
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    find_buf.as_mut_ptr(),
                    &mut find_len,
                ),
                S_OK
            );
            assert_eq!(from_wide(find_buf.as_ptr()), staged_path);

            // Live SetupCopyOEMInfW (SP_COPY_REPLACEONLY) finds C:\Windows\inf\oem0.inf.
            let mut oem_buf = [0u16; MAX_PATH_UNITS];
            let mut oem_req = 0u32;
            assert_eq!(
                SetupCopyOEMInfW(
                    inf_w.as_ptr(),
                    null(),
                    0,
                    SP_COPY_REPLACEONLY,
                    oem_buf.as_mut_ptr(),
                    MAX_PATH_UNITS as u32,
                    &mut oem_req,
                    null_mut(),
                ),
                TRUE
            );
            assert_eq!(
                from_wide(oem_buf.as_ptr()).to_ascii_lowercase(),
                format!(r"{}\oem0.inf", system_inf_root()).to_ascii_lowercase()
            );

            // Live DriverStoreEnumDriverPackageW enumerates the package with published oem0.inf.
            let mut collector = EnumCollector { items: Vec::new() };
            assert_eq!(
                DriverStoreEnumDriverPackageW(
                    collect_enum_cb as *const () as usize,
                    (&mut collector as *mut EnumCollector).cast(),
                ),
                S_OK
            );
            assert_eq!(collector.items.len(), 1);
            assert_eq!(collector.items[0].0, staged_path);
            assert_eq!(collector.items[0].1, PROCESSOR_ARCHITECTURE_AMD64);
            assert_eq!(collector.items[0].2, "oem0.inf");

            // Idempotent re-add returns the same staged path without creating oem1.inf.
            let mut out2 = [0u16; MAX_PATH_UNITS];
            let mut len2 = MAX_PATH_UNITS as u32;
            let mut st2 = 99u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out2.as_mut_ptr(),
                    &mut len2,
                    &mut st2,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st2, ERROR_SUCCESS);
            assert_eq!(from_wide(out2.as_ptr()), staged_path);
            assert!(!fx.infs.join("oem1.inf").exists());

            // _ExW with live local HMACHINE stages a second AMD64 package and deletes both.
            let mut hmachine: HANDLE = null_mut();
            assert_eq!(CM_Connect_MachineW(null(), &mut hmachine), CR_SUCCESS);
            let beta_w = to_wide_z(&beta_inf);
            let mut beta_out = [0u16; MAX_PATH_UNITS];
            let mut beta_len = MAX_PATH_UNITS as u32;
            let mut beta_st = 99u32;
            assert_eq!(
                CM_Add_Driver_Package_ExW(
                    beta_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    beta_out.as_mut_ptr(),
                    &mut beta_len,
                    &mut beta_st,
                    0,
                    hmachine,
                ),
                CR_SUCCESS
            );
            assert_eq!(beta_st, ERROR_SUCCESS);
            let beta_staged = from_wide(beta_out.as_ptr());
            assert!(beta_staged.to_ascii_lowercase().contains("beta301.inf_amd64_"));
            assert!(fx.infs.join("oem1.inf").is_file());

            // Delete alpha by bare published name "oem0.inf".
            let oem0_w = to_wide_z("oem0.inf");
            let mut del_st = 99u32;
            set_last_error(0x5566);
            assert_eq!(
                CM_Delete_Driver_PackageW(oem0_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(last_error(), 0x5566);
            assert_eq!(del_st, ERROR_SUCCESS);
            assert!(!fx.infs.join("oem0.inf").exists());

            // Live DriverStoreFindDriverPackageW confirms removal.
            find_len = MAX_PATH_UNITS as u32;
            assert_eq!(
                DriverStoreFindDriverPackageW(
                    inf_w.as_ptr(),
                    null(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    find_buf.as_mut_ptr(),
                    &mut find_len,
                ),
                (0x8007_0000u32 | ERROR_NOT_FOUND) as HRESULT
            );

            // Delete beta via _ExW using its staged FileRepository path.
            let beta_staged_w = to_wide_z(&beta_staged);
            del_st = 99;
            assert_eq!(
                CM_Delete_Driver_Package_ExW(
                    beta_staged_w.as_ptr(),
                    desktop_w.as_ptr(),
                    0,
                    &mut del_st,
                    0,
                    hmachine,
                ),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_SUCCESS);
            assert!(!fx.infs.join("oem1.inf").exists());
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
            assert_eq!(CM_Disconnect_Machine(hmachine), CR_SUCCESS);
        }
    }

    #[test]
    fn rejects_non_amd64_architectures_cataloged_infs_and_unsupported_flags() {
        let fx = StoreFixture::new();
        let inf_path = fx.write_src("arch301.inf", &valid_inf("Arch301", r"ROOT\PKG301_ARCH"));
        let inf_w = to_wide_z(&inf_path);

        unsafe {
            let mut out = [0u16; MAX_PATH_UNITS];

            // 1. All non-AMD64 valid retail architectures fail with ERROR_NOT_SUPPORTED.
            for arch in [
                PROCESSOR_ARCHITECTURE_INTEL,
                PROCESSOR_ARCHITECTURE_ARM,
                PROCESSOR_ARCHITECTURE_IA64,
                PROCESSOR_ARCHITECTURE_ARM64,
            ] {
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0xfeed_faceu32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        inf_w.as_ptr(),
                        null(),
                        arch,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_NOT_SUPPORTED, "arch {arch} must fail closed");
                assert_eq!(len, 0);
            }
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
            assert_eq!(fs::read_dir(&fx.infs).unwrap().count(), 0);

            // Non-AMD64 directory in FileRepository is rejected on Delete.
            let arm_dir = fx.store.join("arch301.inf_arm64_1234abcd");
            fs::create_dir(&arm_dir).unwrap();
            fs::write(arm_dir.join("arch301.inf"), valid_inf("Arch301", r"ROOT\PKG301_ARCH"))
                .unwrap();
            let arm_guest = to_wide_z(&format!(
                r"{}\arch301.inf_arm64_1234abcd\arch301.inf",
                repository_root()
            ));
            let mut del_st = 0u32;
            assert_eq!(
                CM_Delete_Driver_PackageW(arm_guest.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_FILE_NOT_FOUND);
            assert!(arm_dir.join("arch301.inf").is_file());
            fs::remove_dir_all(&arm_dir).unwrap();

            // 2. Previously ignored retail add flags (0x0001, 0x0008, 0x0020) and
            //    other known retail bits are rejected with ERROR_NOT_SUPPORTED;
            //    unknown bits return ERROR_INVALID_FLAGS.
            for unsupported_flag in [0x0001u32, 0x0004, 0x0008, 0x0020, 0x0400, 0x8000] {
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        inf_w.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        unsupported_flag,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(
                    st, ERROR_NOT_SUPPORTED,
                    "flag 0x{unsupported_flag:x} must return ERROR_NOT_SUPPORTED"
                );
                assert_eq!(len, 0);
            }
            for unknown_flag in [0x0002u32, 0x0002_0000] {
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        inf_w.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        unknown_flag,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_INVALID_FLAGS);
                assert_eq!(len, 0);
            }
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);

            // 3. Cataloged INF requests (missing or present .cat, generic or arch-qualified)
            //    are rejected with ERROR_NOT_SUPPORTED (no fake catalog trust).
            fs::write(fx.src.join("present301.cat"), b"dummy-cat").unwrap();
            for (name, body) in [
                (
                    "nocat301.inf",
                    b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Pkg301Class\r\nCatalogFile=missing301.cat\r\n" as &[u8],
                ),
                (
                    "withcat301.inf",
                    b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Pkg301Class\r\nCatalogFile=present301.cat\r\n",
                ),
                (
                    "archcat301.inf",
                    b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Pkg301Class\r\nCatalogFile.NTamd64=present301.cat\r\n",
                ),
            ] {
                let p = fx.write_src(name, body);
                let pw = to_wide_z(&p);
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        pw.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_NOT_SUPPORTED, "cataloged INF {name} must fail closed");
                assert_eq!(len, 0);
            }
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
            assert_eq!(fs::read_dir(&fx.infs).unwrap().count(), 0);
        }
    }

    #[test]
    fn prohibits_host_paths_z_drive_mounts_symlinks_and_symlink_parents() {
        let fx = StoreFixture::new();
        let inf_path = fx.write_src("guard301.inf", &valid_inf("Guard301", r"ROOT\PKG301_GUARD"));

        // Mount Z:\ -> / and an external drive/directory outside virtual root.
        let outside = std::env::temp_dir().join(format!(
            "pf-cm-pkg301-outside-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("escape.inf"), valid_inf("Esc", r"ROOT\PKG301_ESC")).unwrap();
        let _m_z = crate::path::tests::scoped_mount_for_test(r"Z:\", Path::new("/"));
        let _m_p = crate::path::tests::scoped_mount_for_test(r"P:\Ext301", &outside);
        let _m_esc = crate::path::tests::scoped_mount_for_test(r"C:\Escape301", &outside);

        unsafe {
            let mut out = [0u16; MAX_PATH_UNITS];

            // 1. Host POSIX paths, Z:\, non-C: drives, outside-virtual-root mounts,
            //    UNC shares, device paths, traversal, and % expansions rejected.
            for bad in [
                "/etc/hosts",
                r"Z:\etc\hosts",
                r"P:\Ext301\escape.inf",
                r"C:\Escape301\escape.inf",
                r"\\server\share\drv.inf",
                r"\\.\PhysicalDrive0",
                r"\\?\C:\Windows\inf\oem0.inf",
                r"C:\Windows\inf\..\guard301.inf",
                r"%WINDIR%\inf\oem0.inf",
                r"C:\pkg301_src\CON.inf",
            ] {
                let w = to_wide_z(bad);
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        w.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_ne!(st, ERROR_SUCCESS, "add must reject {bad}");
                assert_eq!(len, 0);

                let mut dst = 0u32;
                assert_eq!(
                    CM_Delete_Driver_PackageW(w.as_ptr(), null(), 0, &mut dst, 0),
                    CR_SUCCESS
                );
                assert_ne!(dst, ERROR_SUCCESS, "delete must reject {bad}");
            }

            // 2. Host-root C:\ -> / mount rejected.
            {
                let _bad_c = crate::path::tests::scoped_mount_for_test(r"C:\", Path::new("/"));
                let w = to_wide_z(&inf_path);
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        w.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_ACCESS_DENIED);
                assert_eq!(len, 0);
            }

            // 3. Nested submount inside FileRepository rejected.
            {
                let sub_dir = fx.root.join("sub_repo_mount");
                fs::create_dir(&sub_dir).unwrap();
                let _sub = crate::path::tests::scoped_mount_for_test(
                    &format!(r"{}\evil.inf_amd64_1234", repository_root()),
                    &sub_dir,
                );
                let w = to_wide_z(&inf_path);
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        w.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_ACCESS_DENIED);
            }

            // 4. Symlink leaf, symlink parent directory, AND symlinked mount parent
            //    (both INF path and media path) rejected with ERROR_ACCESS_DENIED.
            let real_sub = fx.src.join("real_sub");
            fs::create_dir(&real_sub).unwrap();
            fs::write(real_sub.join("child.inf"), valid_inf("Child", r"ROOT\PKG301_CHILD"))
                .unwrap();
            std::os::unix::fs::symlink(fx.src.join("guard301.inf"), fx.src.join("link301.inf"))
                .unwrap();
            std::os::unix::fs::symlink(&real_sub, fx.src.join("sym_parent")).unwrap();
            let sym_mount_target = fx.root.join("sym_mount_real");
            let sym_mount_sub = sym_mount_target.join("sub");
            fs::create_dir_all(&sym_mount_sub).unwrap();
            fs::write(sym_mount_sub.join("m.inf"), valid_inf("M", r"ROOT\PKG301_M")).unwrap();
            let sym_mount_link = fx.root.join("sym_mount_link");
            std::os::unix::fs::symlink(&sym_mount_target, &sym_mount_link).unwrap();
            let _m_sym_parent = crate::path::tests::scoped_mount_for_test(
                r"C:\SymMount301",
                &sym_mount_link.join("sub"),
            );

            for sym_guest in [
                format!(r"{}\link301.inf", fx.src_guest),
                format!(r"{}\sym_parent\child.inf", fx.src_guest),
                r"C:\SymMount301\m.inf".to_owned(),
            ] {
                let sw = to_wide_z(&sym_guest);
                let mut len = MAX_PATH_UNITS as u32;
                let mut st = 0u32;
                assert_eq!(
                    CM_Add_Driver_PackageW(
                        sw.as_ptr(),
                        null(),
                        PROCESSOR_ARCHITECTURE_AMD64,
                        null(),
                        0,
                        out.as_mut_ptr(),
                        &mut len,
                        &mut st,
                        0,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(st, ERROR_ACCESS_DENIED, "symlink path {sym_guest} must be denied");
            }
            // Symlink media directory rejected.
            let inf_w = to_wide_z(&inf_path);
            let sym_media_w = to_wide_z(&format!(r"{}\sym_parent", fx.src_guest));
            let mut len = MAX_PATH_UNITS as u32;
            let mut st = 0u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    sym_media_w.as_ptr(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_ACCESS_DENIED);

            // Symlinked C:\Windows\inf parent rejected on Add.
            let sym_inf_target = fx.root.join("sym_inf_target");
            fs::create_dir(&sym_inf_target).unwrap();
            fs::remove_dir(&fx.infs).unwrap();
            std::os::unix::fs::symlink(&sym_inf_target, &fx.infs).unwrap();
            len = MAX_PATH_UNITS as u32;
            st = 0;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_ACCESS_DENIED);
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
            fs::remove_file(&fx.infs).unwrap();
            fs::create_dir(&fx.infs).unwrap();

            // 5. INF targeting live host Display HWID rejected.
            let host_pci = primary_display_adapter().pci_id;
            let host_inf = fx.write_src("hostdisp301.inf", &valid_inf("HostDisp301", &host_pci));
            let host_inf_w = to_wide_z(&host_inf);
            len = MAX_PATH_UNITS as u32;
            st = 0;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    host_inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_ACCESS_DENIED);
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);

            // 6. Over-limit INF model inventory fails closed (even with host HWID past limit).
            let mut huge = String::from(
                "[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Pkg301Class\r\n\
                 [Manufacturer]\r\n\"V\"=M,NTamd64\r\n[M.NTamd64]\r\n",
            );
            for i in 0..=MAX_MODEL_LINES {
                huge.push_str(&format!("\"Dev{i}\"=I,ROOT\\DUMMY_{i}\r\n"));
            }
            huge.push_str(&format!("\"Host\"=I,{host_pci}\r\n[I.NTamd64]\r\n"));
            let huge_inf = fx.write_src("overlimit301.inf", huge.as_bytes());
            let huge_w = to_wide_z(&huge_inf);
            len = MAX_PATH_UNITS as u32;
            st = 0;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    huge_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
        }

        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn guards_ownership_lookalike_dirs_bare_leaf_infpath_and_no_clobber_rollback() {
        let fx = StoreFixture::new();
        let body = valid_inf("Own301", r"ROOT\PKG301_OWN");
        let inf_path = fx.write_src("own301.inf", &body);
        let inf_w = to_wide_z(&inf_path);
        let mut reg_keys = ScopedRegKeys::new();

        unsafe {
            let mut out = [0u16; MAX_PATH_UNITS];

            // 1. Add rollback on publish failure (C:\Windows\inf replaced with a regular
            //    file) removes only the newly created pkg_dir, preserving shared roots
            //    DriverStore and FileRepository.
            fs::remove_dir(&fx.infs).unwrap();
            fs::write(&fx.infs, b"not-a-dir").unwrap();
            let mut len = MAX_PATH_UNITS as u32;
            let mut st = 0u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_ACCESS_DENIED);
            assert_eq!(len, 0);
            assert!(fx.driver_store.is_dir(), "shared DriverStore root must remain intact");
            assert!(fx.store.is_dir(), "shared FileRepository root must remain intact");
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);
            fs::remove_file(&fx.infs).unwrap();
            fs::create_dir(&fx.infs).unwrap();

            // 2. Malicious unowned lookalike dir with identical bytes + matching oem9.inf
            //    is neither adopted on Add nor deleted on Delete.
            let look_body = valid_inf("Look301", r"ROOT\PKG301_LOOK");
            let look_src = fx.write_src("look301.inf", &look_body);
            let look_src_w = to_wide_z(&look_src);
            let look_dir = fx.store.join("look301.inf_amd64_deadbeef00000001");
            fs::create_dir(&look_dir).unwrap();
            fs::write(look_dir.join("look301.inf"), &look_body).unwrap();
            fs::write(fx.infs.join("oem9.inf"), &look_body).unwrap();

            len = MAX_PATH_UNITS as u32;
            st = 0;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    look_src_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_ACCESS_DENIED);
            let oem9_w = to_wide_z("oem9.inf");
            let mut del_st = 0u32;
            assert_eq!(
                CM_Delete_Driver_PackageW(oem9_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_ACCESS_DENIED);
            let look_staged_w = to_wide_z(&format!(
                r"{}\look301.inf_amd64_deadbeef00000001\look301.inf",
                repository_root()
            ));
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(look_staged_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_ACCESS_DENIED);
            assert!(look_dir.join("look301.inf").is_file());
            assert!(fx.infs.join("oem9.inf").is_file());
            fs::remove_dir_all(&look_dir).unwrap();
            fs::remove_file(fx.infs.join("oem9.inf")).unwrap();

            // 3. Malicious pre-squatted dir at the exact predicted hash name with unrelated
            //    content is never clobbered; Add exclusively creates a salted directory.
            let hash = fnv1a_64_package_hash(PROCESSOR_ARCHITECTURE_AMD64, "own301.inf", &body);
            let squat_dir = fx.store.join(format!("own301.inf_amd64_{hash:016x}"));
            fs::create_dir(&squat_dir).unwrap();
            fs::write(squat_dir.join("sentinel.txt"), b"do-not-clobber").unwrap();

            len = MAX_PATH_UNITS as u32;
            st = 99;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_SUCCESS);
            let staged_path = from_wide(out.as_ptr());
            assert!(
                !staged_path
                    .to_ascii_lowercase()
                    .contains(&format!("own301.inf_amd64_{hash:016x}")),
                "must allocate a fresh salted directory instead of reusing squatted dir"
            );
            assert_eq!(
                fs::read(squat_dir.join("sentinel.txt")).unwrap(),
                b"do-not-clobber"
            );
            fs::remove_dir_all(&squat_dir).unwrap();

            // 4. Shared ownership guard: duplicate oem1.inf with identical bytes blocks
            //    deleting oem0.inf so shared FileRepository content is never pulled out.
            fs::write(fx.infs.join("oem1.inf"), &body).unwrap();
            let oem0_w = to_wide_z("oem0.inf");
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(oem0_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_ACCESS_DENIED);
            assert!(fx.infs.join("oem0.inf").is_file());
            fs::remove_file(fx.infs.join("oem1.inf")).unwrap();

            // 5. Extra file in staged pkg_dir fails with ERROR_DIR_NOT_EMPTY without
            //    deleting oem0.inf or staged INF.
            let staged_dir_name = staged_path
                .rsplit('\\')
                .nth(1)
                .unwrap()
                .to_owned();
            let blocker = fx.store.join(&staged_dir_name).join("extra_keep.txt");
            fs::write(&blocker, b"keep").unwrap();
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(oem0_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_DIR_NOT_EMPTY);
            assert!(fx.infs.join("oem0.inf").is_file());
            assert!(fx.store.join(&staged_dir_name).join("own301.inf").is_file());
            fs::remove_file(&blocker).unwrap();

            // 6. Bare-leaf InfPath ("own301.inf") and unrelated package paths on another
            //    device do NOT falsely block deleting oem0.inf; exact "oem0.inf" DOES block.
            reg_keys.0.push(
                r"SYSTEM\CurrentControlSet\Control\Class\{d1e2f3a4-1122-3344-5566-778899aabb01}"
                    .to_owned(),
            );
            let bare_key =
                r"SYSTEM\CurrentControlSet\Control\Class\{d1e2f3a4-1122-3344-5566-778899aabb01}\0000";
            let other_staged_key =
                r"SYSTEM\CurrentControlSet\Control\Class\{d1e2f3a4-1122-3344-5566-778899aabb01}\0001";
            reg_keys.set_inf_path(bare_key, "own301.inf");
            reg_keys.set_inf_path(
                other_staged_key,
                &format!(r"{}\own301.inf_amd64_0000000000000001\own301.inf", repository_root()),
            );
            assert!(matches!(
                check_package_device_usage(Some("oem0.inf"), &staged_path),
                Ok(DeviceUsage::Unused)
            ));

            let bound_key =
                r"SYSTEM\CurrentControlSet\Control\Class\{d1e2f3a4-1122-3344-5566-778899aabb01}\0002";
            reg_keys.set_inf_path(bound_key, "oem0.inf");
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(oem0_w.as_ptr(), null(), 0, &mut del_st, 0),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_INF_IN_USE_BY_DEVICES);
            assert!(fx.infs.join("oem0.inf").is_file());

            // 7. No-clobber AddRollback regression: replacing a recorded file's inode
            //    prevents AddRollback from deleting the replacement file.
            let (vroot, src_fd, _) = open_existing_dir_under_c(&fx.src_guest, false).unwrap();
            let orig_di =
                write_file_exclusive_at(&src_fd, "noclobber.txt", b"original", &vroot).unwrap();
            {
                let mut rb = AddRollback::new(vroot.clone());
                rb.record_file(&src_fd, "noclobber.txt".to_owned(), orig_di).unwrap();
                fs::remove_file(fx.src.join("noclobber.txt")).unwrap();
                fs::write(fx.src.join("noclobber.txt"), b"external-replacement").unwrap();
            }
            assert_eq!(
                fs::read(fx.src.join("noclobber.txt")).unwrap(),
                b"external-replacement",
                "AddRollback must not unlink a file replaced with a different inode"
            );
            // Exclusive write refuses to clobber existing file.
            assert_eq!(
                write_file_exclusive_at(&src_fd, "noclobber.txt", b"overwrite", &vroot),
                Err(ERROR_ALREADY_EXISTS)
            );
            assert_eq!(
                fs::read(fx.src.join("noclobber.txt")).unwrap(),
                b"external-replacement"
            );

            // 8. Over-limit Control\Class subkey inventory fails closed on Delete
            //    without deleting the package.
            {
                let mut overlimit_keys = ScopedRegKeys::new();
                overlimit_keys.0.push(
                    r"SYSTEM\CurrentControlSet\Control\Class\{d1e2f3a4-1122-3344-5566-778899aabb02}"
                        .to_owned(),
                );
                for idx in 0..=MAX_CLASS_SUBKEYS {
                    let sub = format!(
                        r"SYSTEM\CurrentControlSet\Control\Class\{{d1e2f3a4-1122-3344-5566-778899aabb02}}\{idx:04}"
                    );
                    overlimit_keys.set_inf_path(&sub, "unrelated.inf");
                }
                del_st = 0;
                assert_eq!(
                    CM_Delete_Driver_PackageW(
                        oem0_w.as_ptr(),
                        null(),
                        0,
                        &mut del_st,
                        SUOI_FORCEDELETE,
                    ),
                    CR_SUCCESS
                );
                assert_eq!(del_st, ERROR_NOT_ENOUGH_MEMORY);
                assert!(fx.infs.join("oem0.inf").is_file());
            }

            // 9. Delete with SUOI_FORCEDELETE succeeds cleanly for the bound synthetic guest
            //    device, leaving bare-leaf unrelated device untouched.
            del_st = 99;
            assert_eq!(
                CM_Delete_Driver_PackageW(
                    oem0_w.as_ptr(),
                    null(),
                    0,
                    &mut del_st,
                    SUOI_FORCEDELETE,
                ),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_SUCCESS);
            assert!(!fx.infs.join("oem0.inf").exists());
            assert_eq!(fs::read_dir(&fx.store).unwrap().count(), 0);

            // 10. Tampered owned package (externally replacing oem0.inf with a new inode)
            //     is refused on Delete with ERROR_ACCESS_DENIED.
            len = MAX_PATH_UNITS as u32;
            st = 99;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    PROCESSOR_ARCHITECTURE_AMD64,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_SUCCESS);
            fs::remove_file(fx.infs.join("oem0.inf")).unwrap();
            fs::write(fx.infs.join("oem0.inf"), &body).unwrap();
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(
                    oem0_w.as_ptr(),
                    null(),
                    0,
                    &mut del_st,
                    SUOI_FORCEDELETE,
                ),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_ACCESS_DENIED);
            assert!(fx.infs.join("oem0.inf").is_file());

            // 11. Inbox non-OEM INF deletion rejected.
            fs::write(fx.infs.join("inbox301.inf"), valid_inf("Inbox301", r"ROOT\INBOX301"))
                .unwrap();
            let inbox_w = to_wide_z("inbox301.inf");
            del_st = 0;
            assert_eq!(
                CM_Delete_Driver_PackageW(
                    inbox_w.as_ptr(),
                    null(),
                    0,
                    &mut del_st,
                    SUOI_FORCEDELETE,
                ),
                CR_SUCCESS
            );
            assert_eq!(del_st, ERROR_NOT_AN_INSTALLED_OEM_INF);
            assert!(fx.infs.join("inbox301.inf").is_file());
        }
    }

    #[test]
    fn retail_validation_order_and_memory_protection_checks() {
        let fx = StoreFixture::new();
        let inf_path = fx.write_src("mem301.inf", &valid_inf("Mem301", r"ROOT\PKG301_MEM"));
        let inf_w = to_wide_z(&inf_path);

        unsafe {
            let mut out = [0u16; MAX_PATH_UNITS];
            let mut len = MAX_PATH_UNITS as u32;
            let mut st = 0xdead_beefu32;

            // Bogus HMACHINE rejected before pointer or length checks, without mutating outputs.
            let bogus_machine = 0x1234usize as HANDLE;
            assert_eq!(
                CM_Add_Driver_Package_ExW(
                    null(),
                    null(),
                    99,
                    null(),
                    0,
                    null_mut(),
                    &mut len,
                    &mut st,
                    0,
                    bogus_machine,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!((len, st), (MAX_PATH_UNITS as u32, 0xdead_beef));
            assert_eq!(
                CM_Delete_Driver_Package_ExW(null(), null(), 0, &mut st, 0, bogus_machine),
                CR_INVALID_POINTER
            );
            assert_eq!(st, 0xdead_beef);

            // Null required args -> CR_INVALID_POINTER.
            assert_eq!(
                CM_Add_Driver_PackageW(
                    null(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    null_mut(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    null_mut(),
                    &mut st,
                    0,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    null_mut(),
                    0,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Delete_Driver_PackageW(null(), null(), 0, &mut st, 0),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Delete_Driver_PackageW(inf_w.as_ptr(), null(), 0, null_mut(), 0),
                CR_INVALID_POINTER
            );

            // *pulLen < 0x104 -> CR_BUFFER_SMALL without zeroing *pulLen (even with bad arch).
            len = 0x103;
            st = 0xfeed_face;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    99,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_BUFFER_SMALL
            );
            assert_eq!((len, st), (0x103, 0xfeed_face));

            // Invalid arch with *pulLen >= 0x104 -> zeroes *pulLen, returns CR_INVALID_DATA.
            len = MAX_PATH_UNITS as u32;
            st = 0xfeed_face;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    99,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_INVALID_DATA
            );
            assert_eq!((len, st), (0, 0xfeed_face));

            assert_eq!(
                CM_Delete_Driver_PackageW(inf_w.as_ptr(), null(), 0, &mut st, 0x0002),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_INVALID_FLAGS);

            // Overlong strings -> CR_SUCCESS with ERROR_INVALID_DATA in status word.
            let mut overlong = vec![b'A' as u16; MAX_PATH_UNITS + 4];
            overlong.push(0);
            len = MAX_PATH_UNITS as u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    overlong.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_INVALID_DATA);
            assert_eq!(
                CM_Delete_Driver_PackageW(overlong.as_ptr(), null(), 0, &mut st, 0),
                CR_SUCCESS
            );
            assert_eq!(st, ERROR_INVALID_DATA);

            // PAGE_READONLY / PAGE_NOACCESS / guard-boundary pointer fault -> CR_FAILURE.
            let ro = VirtualAlloc(null_mut(), PAGE_SIZE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            let pair = VirtualAlloc(null_mut(), PAGE_SIZE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null() && !pair.is_null());
            (ro as *mut u32).write_unaligned(MAX_PATH_UNITS as u32);
            let no_page = (pair as *mut u8).add(PAGE_SIZE);
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro, PAGE_SIZE, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(VirtualProtect(no_page.cast(), PAGE_SIZE, PAGE_NOACCESS, &mut old), TRUE);

            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    ro.cast(),
                    &mut st,
                    0,
                ),
                CR_FAILURE
            );
            len = MAX_PATH_UNITS as u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    ro.cast(),
                    0,
                ),
                CR_FAILURE
            );
            len = MAX_PATH_UNITS as u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    inf_w.as_ptr(),
                    null(),
                    9,
                    null(),
                    0,
                    ro.cast(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_FAILURE
            );
            len = MAX_PATH_UNITS as u32;
            assert_eq!(
                CM_Add_Driver_PackageW(
                    no_page.cast(),
                    null(),
                    9,
                    null(),
                    0,
                    out.as_mut_ptr(),
                    &mut len,
                    &mut st,
                    0,
                ),
                CR_FAILURE
            );
            assert_eq!(
                CM_Delete_Driver_PackageW(inf_w.as_ptr(), null(), 0, ro.cast(), 0),
                CR_FAILURE
            );
            assert_eq!(
                CM_Delete_Driver_PackageW(no_page.cast(), null(), 0, &mut st, 0),
                CR_FAILURE
            );

            assert_eq!(VirtualFree(pair, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
        }
    }
}
