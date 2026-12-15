//! Guest-local legacy `faultrep.dll` queue producers (`ReportFaultToQueue`,
//! `ReportEREvent`) backed by `dbghelp!MiniDumpWriteDump` and the guest
//! virtual registry.
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE header/export/import inspection and
//! `llvm-objdump -d --x86-asm-syntax=intel --no-show-raw-insn --print-imm-hex`
//! against official retail **Windows Server 2003 SP2 x64 `faultrep.dll`**
//! (MSDL key `42438B6221000`, SHA-256
//! `2a1fb80ff525b01b77f9e0cdaa8ab18c54ad36d4b164a14ea819a0a1eceb05ee`,
//! RSDS `faultrep.pdb` `3CE3AAE40F0A4F9783742AFDBD5EBC921`):
//!
//! 1. **`ReportFaultToQueue`** (ord `#9`, RVA `0x9eb0..0xac05`):
//!    - Win64 1-argument ABI:
//!      `EFaultRepRetVal WINAPI ReportFaultToQueue(const SFaultRepInfo *pfri)`.
//!    - `SFaultRepInfo` (`0x40` bytes, cross-verified at `ReportFaultToQueue`
//!      `0x9f5b..0xa5eb`, `ReportFaultDWM` `0x7fd5..0x8923`, and internal caller
//!      `0x8bb0..0x8e6b`):
//!      - `+0x00` `dwPid: DWORD` (must be non-zero)
//!      - `+0x04` `fIs64Bit: BOOL`
//!      - `+0x08` `dwTid: DWORD`
//!      - `+0x10` `pvFaultAddr: u64`
//!      - `+0x18` `wszExePath: LPCWSTR` (must be non-NULL)
//!      - `+0x20` `pep: LPEXCEPTION_POINTERS`
//!      - `+0x28` `dwExCode: DWORD`
//!      - `+0x30` `pvExParam: u64`
//!      - `+0x38` `dwHookFlag: DWORD`
//!    - Queue policy & eviction (`0x7a20..0x7d22`, `0x7620..0x7a15`): reads
//!      `MaxUserQueueSize` (default `10`, clamped to `128`; `0` disables
//!      queueing and returns `frrvErrNoDW = 4`) and `DoReport` from
//!      `HKLM\Software\Microsoft\PCHealth\ErrorReporting` overridden by
//!      `HKLM\Software\Policies\Microsoft\PCHealth\ErrorReporting`, checks
//!      `ExclusionList` and setup gating (`HKLM\System\Setup`), trims corrupt
//!      entries and evicts oldest valid entries by UTC `SYSTEMTIME` (`+0x34`)
//!      when `cValues >= MaxUserQueueSize`.
//!    - Dump allocation (`0xa021..0xa31a`): writes a real Windows `MDMP` dump
//!      via `dbghelp!MiniDumpWriteDump` to
//!      `%SystemRoot%\PCHealth\ErrorRep\UserDumps\<exe>.<YYYYMMDD>-<HHMMSS>-<00..99>.mdmp`
//!      using exclusive `O_CREAT | O_EXCL | O_NOFOLLOW` creation inside a
//!      pinned fixed local guest directory.
//!    - Binary queue record (`SQueueEntry`, `0xa4ee..0xa685`, cross-verified
//!      with `ReportFaultFromQueue` `0x8fca..0x90f1` and trimmer `0x77e9..0x7814`):
//!      `0x68`-byte header (`cbTotal`, `cbHeader = 0x68`, `cbAppOffset = 0x68`,
//!      `cbModOffset`, `ulOffset`, `rgwAppVer`, `rgwModVer`, `fIs64Bit`,
//!      `stFault` UTC `SYSTEMTIME`, `dwExCode`, `pvExParam`, `dwAppStamp`,
//!      `dwModStamp`, `dwHookFlag`) followed by UTF-16LE NUL-terminated
//!      `wszAppPath`, `wszModPath`, and trailing NUL word
//!      (`cbTotal = 0x6c + 2 * (wcslen(app) + 1 + wcslen(mod))`).
//!    - Persists `REG_BINARY` value `<dump_path>` under
//!      `HKLM\SOFTWARE\Microsoft\PCHealth\ErrorReporting\UserFaults` and
//!      `REG_EXPAND_SZ` `UserFaultCheck` = `"%systemroot%\system32\dumprep 0 -u"`
//!      (`0x46` bytes) under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run`.
//!    - Returns `frrvOkQueued` (`2`) on success, or rolls back the pinned dump
//!      and returns `frrvErrNoDW` (`4`) on failure.
//!
//! 2. **`ReportEREvent`** (ord `#4`, RVA `0x15a60..0x16140`):
//!    - Win64 3-argument ABI:
//!      `EFaultRepRetVal WINAPI ReportEREvent(DWORD eet, LPCWSTR wszDump, const SEventInfo *pei)`.
//!    - Validates `eet` in `{0 (eetKernelFault), 1 (eetShutdown), 2 (eetUseEventInfo)}`,
//!      required `wszDump` for `eet in {0, 1}`, and required `pei` fields
//!      (`+0x08`, `+0x20`, `+0x30`, plus `cbSize == 0x78`) for `eet == 2`;
//!      invalid arguments set `ERROR_INVALID_PARAMETER` and return `frrvErr` (`3`).
//!    - Loads `DoReport`, `ShowUI`, `IncludeKernelFaults`, `IncludeShutdownErrs`
//!      (defaults `1`) from `HKLM\Software\Policies\Microsoft\PCHealth\ErrorReporting` /
//!      `HKLM\Software\Microsoft\PCHealth\ErrorReporting` (`0x168d0`) and setup
//!      flags from `HKLM\System\Setup` (`0x17710`). Fails closed on corrupt
//!      registry types/sizes.
//!    - When disabled by policy (`DoReport == 0` or `Include* == 0`), or when
//!      Dr. Watson (`dwwin.exe`) is required (`eet == 2`, or headless
//!      `ShowUI == 0` outside setup), refuses without queueing and returns
//!      `frrvErrNoDW` (`4`) (or `frrvErr` `3` for `eet == 2` during setup).
//!    - Otherwise writes a bounded 8-byte `REG_BINARY` UTC `FILETIME` value
//!      named `wszDump` under `KernelFaults` (`eet == 0`) or `ShutdownEvents`
//!      (`eet == 1`) and registers `KernelFaultCheck` / `ShutdownEventCheck`
//!      under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run`, returning
//!      `frrvOk` (`0`) only after both writes succeed.
//!
//! # Scope and security boundaries
//! - Strictly guest-local: validates current guest PID/TID and live loaded
//!   guest modules; never opens arbitrary guest-supplied file paths for PE
//!   header/version reads; never leaks runtime heap addresses or host memory
//!   into minidumps.
//! - Deletion authority is strictly scoped to private, non-aliased (`nlink == 1`,
//!   `S_IFREG`, no symlinks) `.mdmp` files created by this runtime inside a
//!   fixed local guest-only `UserDumps` mount. Untrusted registry names,
//!   invented `.hdmp` paths, unrelated files, and replaced/aliased files are
//!   never deleted.
//! - Zero network, zero telemetry, zero `dwwin.exe` / `dumprep.exe` process
//!   spawning, zero service/WTS impersonation, and zero offline hive loading.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::{c_void, CString};
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;

use crate::advapi32::{
    publish_registry_queue_entry, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW,
};
use crate::crash::{capture_guest_context, safe_read};
use crate::kernel32::file::staging::{ChildStamp, Slot};
use crate::kernel32::file::{
    guest_dos_target, reserve_file_share, wrap_owned_fd_with_share, FileKind,
};
use crate::kernel32::memory::{
    guest_io_accessible, is_guest_exec_vm_addr, is_guest_vm_addr, query as query_vm,
    read_terminated_text, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::sysinfo::GetSystemWindowsDirectoryW;
use crate::kernel32::threads::{CloseHandle, GetCurrentThreadId};
use crate::kernel32::time::{GetSystemTime, GetSystemTimeAsFileTime, SystemTimeToFileTime};
use crate::misc::dbghelp::write_fault_snapshot;
use crate::misc::version::query_ver_node;
use crate::path::{
    device_name, fixed_mount_root, is_host_private_keystore_path, is_protected_fd,
    is_protected_host_remove_or_rename, is_protected_host_write, is_unc_path, list_mounts,
    normalize, to_host,
};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
};
use crate::types::{DWORD, FALSE, FILETIME, HANDLE, LPCWSTR, SYSTEMTIME};
use crate::unwind::{Context, ExceptionRecord, RSP};

use super::{EXCLUSION_LIST, FRRV_ERR_NO_DW, HKLM, REG_DWORD};

/// `EFaultRepRetVal::frrvOk`.
pub const FRRV_OK: u32 = 0;
/// `EFaultRepRetVal::frrvOkQueued`.
pub const FRRV_OK_QUEUED: u32 = 2;
/// `EFaultRepRetVal::frrvErr`.
pub const FRRV_ERR: u32 = 3;

const EET_KERNEL_FAULT: u32 = 0;
const EET_SHUTDOWN: u32 = 1;
const EET_USE_EVENT_INFO: u32 = 2;

const ERROR_BUSY: u32 = 170;

const FAULT_REP_INFO_SIZE: usize = 0x40;
const EVENT_INFO_MIN_SIZE: usize = 0x38;
const EVENT_INFO_FULL_SIZE: usize = 0x78;
const QUEUE_ENTRY_HEADER_SIZE: usize = 0x68;
const MIN_QUEUE_ENTRY_SIZE: usize = 0x6C;
const MAX_QUEUE_ENTRY_BYTES: usize = 4096;
const MAX_PATH_CHARS: usize = 260;
const MAX_EXE_PATH_CHARS: usize = 1024;
const MAX_EVENT_TEXT_CHARS: usize = 1024;
const DEFAULT_MAX_USER_QUEUE_SIZE: u32 = 10;
const MAX_USER_QUEUE_CAP: u32 = 128;
const MAX_ER_EVENT_QUEUE_SIZE: u32 = 128;
const MAX_OWNED_DUMPS: usize = 1024;

const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const KEY_READ: u32 = 0x0002_0019;
const KEY_SET_VALUE: u32 = 0x0000_0002;
const KEY_ALL_LOCAL: u32 = 0x000F_003F;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const DELETE_ACCESS: u32 = 0x0001_0000;

const KEY_ER_BASE: &str = r"Software\Microsoft\PCHealth\ErrorReporting";
const KEY_ER_POLICIES: &str = r"Software\Policies\Microsoft\PCHealth\ErrorReporting";
const KEY_USER_FAULTS: &str = r"SOFTWARE\Microsoft\PCHealth\ErrorReporting\UserFaults";
const KEY_KERNEL_FAULTS: &str = r"SOFTWARE\Microsoft\PCHealth\ErrorReporting\KernelFaults";
const KEY_SHUTDOWN_EVENTS: &str = r"SOFTWARE\Microsoft\PCHealth\ErrorReporting\ShutdownEvents";
const KEY_RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const KEY_SYSTEM_SETUP: &str = r"System\Setup";

const RUN_VAL_USER_FAULT_CHECK: &str = "UserFaultCheck";
const RUN_CMD_USER_FAULT_CHECK: &str = r"%systemroot%\system32\dumprep 0 -u";
const RUN_VAL_KERNEL_FAULT_CHECK: &str = "KernelFaultCheck";
const RUN_CMD_KERNEL_FAULT_CHECK: &str = r"%systemroot%\system32\dumprep 0 -k";
const RUN_VAL_SHUTDOWN_EVENT_CHECK: &str = "ShutdownEventCheck";
const RUN_CMD_SHUTDOWN_EVENT_CHECK: &str = r"%systemroot%\system32\dumprep 0 -s";

/// Process-local synchronization replacing the Windows `ERSvc` global queue
/// mutex (`Global\4FCC0DEFE22C4f138FB9D5AF25FD9398`).
static USER_QUEUE_LOCK: Mutex<()> = Mutex::new(());
static ER_EVENT_LOCK: Mutex<()> = Mutex::new(());

/// Exact private identity of `.mdmp` files created by this runtime's
/// `ReportFaultToQueue`. Never populated from registry names.
static OWNED_DUMPS: Mutex<VecDeque<OwnedDumpRecord>> = Mutex::new(VecDeque::new());

thread_local! {
    static FAULTREP_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;

impl ReentrancyGuard {
    fn enter() -> Result<Self, u32> {
        FAULTREP_ACTIVE.with(|flag| {
            if flag.get() {
                Err(ERROR_BUSY)
            } else {
                flag.set(true);
                Ok(Self)
            }
        })
    }
}

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        FAULTREP_ACTIVE.with(|flag| flag.set(false));
    }
}

#[derive(Clone, PartialEq, Eq)]
struct OwnedDumpRecord {
    win_path: String,
    leaf: String,
    canon_mount_root: PathBuf,
    child_stamp: ChildStamp,
    mtime: (i64, i64),
    birthtime: (i64, i64),
}

struct VerifiedDumpsDir {
    win_path: String,
    canon_mount_root: PathBuf,
    dir_fd: File,
    dir_id: (u64, u64),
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

/// Replacement-safe rollback guard for a newly created, still-pinned file
/// inside a verified `UserDumps` directory before it is transferred to `Slot`.
struct PinnedCreateGuard {
    dir_fd: Option<File>,
    leaf_cstr: CString,
    pinned_file: Option<File>,
    canon_mount_root: PathBuf,
    win_path: String,
    armed: bool,
}

impl PinnedCreateGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }

    fn pinned_file(&self) -> Option<&File> {
        self.pinned_file.as_ref()
    }
}

impl Drop for PinnedCreateGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let (Some(dir_fd), Some(file)) = (self.dir_fd.as_ref(), self.pinned_file.as_ref()) {
            let _ = unlink_pinned_in_dir(
                dir_fd,
                &self.leaf_cstr,
                file,
                &self.canon_mount_root,
                &self.win_path,
            );
        }
    }
}

/// Replacement-safe rollback guard backed by `staging::Slot`.
struct SlotRollbackGuard {
    slot: Option<Slot>,
}

impl SlotRollbackGuard {
    fn new(slot: Slot) -> Self {
        Self { slot: Some(slot) }
    }

    fn commit(&mut self) -> Option<Slot> {
        self.slot.take()
    }
}

impl Drop for SlotRollbackGuard {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let _ = slot.remove();
        }
    }
}

#[derive(Clone, Copy)]
struct ParsedFaultRepInfo {
    dw_pid: u32,
    f_is_64bit: u32,
    dw_tid: u32,
    pv_fault_addr: u64,
    wsz_exe_path_ptr: u64,
    pep_ptr: u64,
    dw_ex_code: u32,
    pv_ex_param: u64,
    dw_hook_flag: u32,
}

fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn file_birthtime(meta: &std::fs::Metadata) -> (i64, i64) {
    meta.created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs() as i64, d.subsec_nanos() as i64))
}

fn fd_live_path(fd: i32) -> Option<PathBuf> {
    #[cfg(target_vendor = "apple")]
    unsafe {
        use std::ffi::OsStr;
        let mut buf = [0u8; libc::PATH_MAX as usize];
        if libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) < 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0)?;
        if end == 0 {
            return None;
        }
        Some(PathBuf::from(OsStr::from_bytes(&buf[..end])))
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = fd;
        None
    }
}

fn verify_fd_under_mount(fd: i32, canon_mount_root: &Path) -> Option<PathBuf> {
    if is_protected_fd(fd) {
        return None;
    }
    let live = fd_live_path(fd)?;
    let canon_live = std::fs::canonicalize(&live).ok()?;
    if !canon_live.starts_with(canon_mount_root)
        || is_host_private_keystore_path(&canon_live)
        || is_protected_host_write(&canon_live)
        || is_protected_host_remove_or_rename(&canon_live)
    {
        return None;
    }
    Some(canon_live)
}

fn unlink_pinned_in_dir(
    dir_fd: &File,
    leaf_cstr: &CString,
    pinned_file: &File,
    canon_mount_root: &Path,
    win_path: &str,
) -> Result<(), u32> {
    if is_protected_fd(pinned_file.as_raw_fd()) {
        return Err(ERROR_ACCESS_DENIED);
    }
    if fixed_mount_root(win_path)
        .and_then(|m| std::fs::canonicalize(m).ok())
        .as_deref()
        != Some(canon_mount_root)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    if guest_dos_target(win_path.to_owned()) != win_path {
        return Err(ERROR_ACCESS_DENIED);
    }
    let dir_live =
        verify_fd_under_mount(dir_fd.as_raw_fd(), canon_mount_root).ok_or(ERROR_ACCESS_DENIED)?;
    let host_target = to_host(win_path).ok_or(ERROR_ACCESS_DENIED)?;
    let host_parent = host_target
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .ok_or(ERROR_ACCESS_DENIED)?;
    if host_parent != dir_live {
        return Err(ERROR_ACCESS_DENIED);
    }

    let pinned_meta = pinned_file.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
    if !pinned_meta.is_file() || pinned_meta.nlink() != 1 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            leaf_cstr.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || st.st_nlink != 1
        || (st.st_dev as u64, st.st_ino as u64) != (pinned_meta.dev(), pinned_meta.ino())
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let unlinked = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), leaf_cstr.as_ptr(), 0) };
    if unlinked == 0 {
        Ok(())
    } else {
        Err(ERROR_ACCESS_DENIED)
    }
}

fn read_fault_rep_info(pfri: *const c_void) -> Option<ParsedFaultRepInfo> {
    if pfri.is_null() {
        return None;
    }
    let addr = pfri as usize;
    if !guest_io_accessible(addr, FAULT_REP_INFO_SIZE, false) {
        return None;
    }
    let mut raw = [0u8; FAULT_REP_INFO_SIZE];
    if !safe_read(addr as u64, &mut raw) {
        return None;
    }
    Some(ParsedFaultRepInfo {
        dw_pid: read_u32_le(&raw, 0x00),
        f_is_64bit: read_u32_le(&raw, 0x04),
        dw_tid: read_u32_le(&raw, 0x08),
        pv_fault_addr: read_u64_le(&raw, 0x10),
        wsz_exe_path_ptr: read_u64_le(&raw, 0x18),
        pep_ptr: read_u64_le(&raw, 0x20),
        dw_ex_code: read_u32_le(&raw, 0x28),
        pv_ex_param: read_u64_le(&raw, 0x30),
        dw_hook_flag: read_u32_le(&raw, 0x38),
    })
}

fn set_last_err(code: u32) {
    teb::set_last_error(code);
}

fn last_err_or(fallback: u32) -> u32 {
    if !teb::current_raw().is_null() {
        let e = teb::last_error();
        if e != 0 {
            return e;
        }
    }
    fallback
}

fn is_windows_reserved_device_stem(name: &str) -> bool {
    if device_name(name).is_some() {
        return true;
    }
    let stem = name.split('.').next().unwrap_or("");
    matches!(
        stem.to_ascii_uppercase().as_str(),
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

fn is_safe_exe_basename(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 200
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || is_windows_reserved_device_stem(name)
    {
        return false;
    }
    for ch in name.chars() {
        if ch < ' '
            || ch == '\u{007f}'
            || matches!(
                ch,
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%'
            )
        {
            return false;
        }
    }
    true
}

fn has_unsafe_guest_path_syntax(path: &str) -> bool {
    if path.is_empty() || path.contains('%') || is_unc_path(path) {
        return true;
    }
    for ch in path.chars() {
        if ch < ' ' || ch == '\u{007f}' || matches!(ch, '*' | '?' | '"' | '<' | '>' | '|') {
            return true;
        }
    }
    for seg in path.split(['\\', '/']) {
        if seg == ".." {
            return true;
        }
    }
    false
}

fn extract_exe_basename(exe_path: &str) -> Option<&str> {
    if has_unsafe_guest_path_syntax(exe_path) || exe_path.ends_with(['\\', '/']) {
        return None;
    }
    // WS2003 `ReportFaultToQueue` (`0x9fe5..0xa01d`) scans backwards for `\\`.
    let leaf = exe_path.rsplit('\\').next().unwrap_or("");
    if is_safe_exe_basename(leaf) {
        Some(leaf)
    } else {
        None
    }
}

/// Queries a `REG_DWORD` value strictly:
/// - `Ok(None)` when the key or value does not exist.
/// - `Ok(Some(v))` when present with exact type `REG_DWORD` and length 4.
/// - `Err(ERROR_INVALID_DATA)` (or unexpected registry error) when present with
///   corrupt type or length, so policy/setup checks fail closed.
unsafe fn query_reg_dword_checked(
    root: HANDLE,
    subkey: &str,
    value_name: &str,
) -> Result<Option<u32>, u32> {
    let mut key: HANDLE = ptr::null_mut();
    let sub_z = to_wide_z(subkey);
    let open_st = RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_READ, &mut key);
    if open_st == ERROR_FILE_NOT_FOUND || open_st == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    if open_st != ERROR_SUCCESS {
        return Err(open_st);
    }
    let _guard = RegKeyGuard(key);
    let val_z = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut buf = [0u8; 4];
    let mut cb: u32 = 4;
    let status = RegQueryValueExW(
        key,
        val_z.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    if status == ERROR_MORE_DATA {
        return Err(ERROR_INVALID_DATA);
    }
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    if ty != REG_DWORD || cb != 4 {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(Some(u32::from_le_bytes(buf)))
}

unsafe fn query_policy_or_base_dword(value_name: &str, default: u32) -> Result<u32, u32> {
    if let Some(v) = query_reg_dword_checked(HKLM, KEY_ER_POLICIES, value_name)? {
        return Ok(v);
    }
    if let Some(v) = query_reg_dword_checked(HKLM, KEY_ER_BASE, value_name)? {
        return Ok(v);
    }
    Ok(default)
}

/// Reads `MaxUserQueueSize` matching WS2003 `helper_7a20` (`0x7a68..0x7b5e`):
/// default `10`, overridden by base key, then overridden by Policies key;
/// `0` disables queueing, otherwise clamped to `128`. Fails closed on corrupt
/// registry value types/sizes.
unsafe fn read_max_user_queue_size() -> Result<u32, u32> {
    let raw = query_policy_or_base_dword("MaxUserQueueSize", DEFAULT_MAX_USER_QUEUE_SIZE)?;
    Ok(raw.min(MAX_USER_QUEUE_CAP))
}

/// Reads `DoReport` and `ShowUI` matching WS2003 `CReportingConfig::Load`
/// (`0x168d0..0x16ac0`): Policies key takes precedence over base key; both
/// default to `1`. Fails closed on corrupt registry types/sizes.
unsafe fn read_er_reporting_config() -> Result<(u32, u32), u32> {
    let do_report = query_policy_or_base_dword("DoReport", 1)?;
    let show_ui = query_policy_or_base_dword("ShowUI", 1)?;
    Ok((do_report, show_ui))
}

unsafe fn is_exe_excluded(exe_name: &str) -> Result<bool, u32> {
    Ok(query_reg_dword_checked(HKLM, EXCLUSION_LIST, exe_name)?.unwrap_or(0) != 0)
}

/// Reads Windows setup state matching WS2003 `0x17710..0x17871`:
/// returns `0` outside setup, `1` for `SystemSetupInProgress`, `2` for
/// `MiniSetupInProgress` or `OobeInProgress`. Fails closed if any setup value
/// has a corrupt type or byte length.
unsafe fn read_setup_status() -> Result<u32, u32> {
    let sys_setup =
        query_reg_dword_checked(HKLM, KEY_SYSTEM_SETUP, "SystemSetupInProgress")?.unwrap_or(0);
    let mini_setup =
        query_reg_dword_checked(HKLM, KEY_SYSTEM_SETUP, "MiniSetupInProgress")?.unwrap_or(0);
    let oobe = query_reg_dword_checked(HKLM, KEY_SYSTEM_SETUP, "OobeInProgress")?.unwrap_or(0);
    if sys_setup != 0 {
        if mini_setup != 0 {
            return Ok(2);
        }
        return Ok(1);
    }
    if oobe != 0 {
        return Ok(2);
    }
    Ok(0)
}

unsafe fn open_or_create_hklm_key(subkey: &str, access: u32) -> Result<RegKeyGuard, u32> {
    let sub_z = to_wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    let st = RegCreateKeyExW(
        HKLM,
        sub_z.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        access,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if st == ERROR_SUCCESS {
        return Ok(RegKeyGuard(hkey));
    }
    let st2 = RegOpenKeyExW(HKLM, sub_z.as_ptr(), 0, access, &mut hkey);
    if st2 == ERROR_SUCCESS {
        Ok(RegKeyGuard(hkey))
    } else {
        Err(st2)
    }
}

unsafe fn get_system_windows_dir() -> Option<String> {
    let mut buf = vec![0u16; MAX_PATH_CHARS + 1];
    let len = GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len == 0 {
        return None;
    }
    let raw = if len >= buf.len() {
        buf.resize(len + 1, 0);
        let len2 = GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
        if len2 == 0 || len2 >= buf.len() {
            return None;
        }
        String::from_utf16(&buf[..len2]).ok()?
    } else {
        String::from_utf16(&buf[..len]).ok()?
    };
    let trimmed = raw.trim_end_matches(['\\', '/']).to_owned();
    if !is_valid_fixed_guest_root_prefix(&trimmed) {
        return None;
    }
    Some(trimmed)
}

fn is_valid_fixed_guest_root_prefix(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() < 3
        || !b[0].is_ascii_alphabetic()
        || b[0].to_ascii_uppercase() == b'Z'
        || b[1] != b':'
        || b[2] != b'\\'
        || path[2..].contains(':')
        || has_unsafe_guest_path_syntax(path)
    {
        return false;
    }
    guest_dos_target(path.to_owned()).eq_ignore_ascii_case(path)
}

fn find_matching_mount_prefix(win_path: &str, expected_host: &Path) -> Option<String> {
    let upper = win_path.to_ascii_uppercase();
    for (prefix, host) in list_mounts() {
        let p_up = prefix.to_ascii_uppercase();
        let matched = upper == p_up
            || (upper.starts_with(&p_up) && upper.as_bytes().get(p_up.len()) == Some(&b'\\'));
        if matched {
            return (host == expected_host).then_some(prefix);
        }
    }
    None
}

fn open_dir_nofollow(parent: Option<&File>, name: &Path) -> Result<File, i32> {
    let cstr = CString::new(name.as_os_str().as_bytes()).map_err(|_| libc::EINVAL)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe {
        match parent {
            Some(dir) => libc::openat(dir.as_raw_fd(), cstr.as_ptr(), flags),
            None => libc::open(cstr.as_ptr(), flags),
        }
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Verifies that `target_dir` lives strictly on a fixed local guest-only mount
/// (not removable, not `Z:\` / host `/`, not a DOS alias, not a protected host
/// path), walks/creates missing subdirectories below the mount root with
/// `O_DIRECTORY | O_NOFOLLOW` + `mkdirat`, and returns a pinned directory fd.
fn open_verified_fixed_guest_dir(
    target_dir: &str,
    check_ancestors: &[&str],
) -> Option<VerifiedDumpsDir> {
    if !is_valid_fixed_guest_root_prefix(target_dir) {
        return None;
    }
    for anc in check_ancestors {
        if !is_valid_fixed_guest_root_prefix(anc) {
            return None;
        }
        let anc_mount = fixed_mount_root(anc)?;
        if anc_mount == Path::new("/") || is_host_private_keystore_path(&anc_mount) {
            return None;
        }
    }
    let mount_host = fixed_mount_root(target_dir)?;
    if mount_host == Path::new("/")
        || is_host_private_keystore_path(&mount_host)
        || is_protected_host_write(&mount_host)
    {
        return None;
    }
    let canon_mount_root = std::fs::canonicalize(&mount_host).ok()?;
    if canon_mount_root == Path::new("/")
        || is_host_private_keystore_path(&canon_mount_root)
        || is_protected_host_write(&canon_mount_root)
    {
        return None;
    }
    let mount_prefix = find_matching_mount_prefix(target_dir, &mount_host)?;
    let tail = target_dir[mount_prefix.len()..].trim_start_matches('\\');

    let mut cur_fd = open_dir_nofollow(None, &canon_mount_root).ok()?;
    let mut cur_path = verify_fd_under_mount(cur_fd.as_raw_fd(), &canon_mount_root)?;
    if cur_path != canon_mount_root {
        return None;
    }

    if !tail.is_empty() {
        for comp in tail.split('\\') {
            if comp.is_empty() || comp == "." || comp == ".." || !is_safe_exe_basename(comp) {
                return None;
            }
            let intended = cur_path.join(comp);
            if is_host_private_keystore_path(&intended)
                || is_protected_host_write(&intended)
                || is_protected_host_remove_or_rename(&intended)
            {
                return None;
            }
            let comp_path = Path::new(comp);
            let next_fd = match open_dir_nofollow(Some(&cur_fd), comp_path) {
                Ok(f) => f,
                Err(libc::ENOENT) => {
                    let cstr = CString::new(comp.as_bytes()).ok()?;
                    let mk = unsafe {
                        libc::mkdirat(cur_fd.as_raw_fd(), cstr.as_ptr(), 0o755 as libc::mode_t)
                    };
                    if mk != 0 {
                        let e = std::io::Error::last_os_error()
                            .raw_os_error()
                            .unwrap_or(libc::EIO);
                        if e != libc::EEXIST {
                            return None;
                        }
                    }
                    open_dir_nofollow(Some(&cur_fd), comp_path).ok()?
                }
                Err(_) => return None,
            };
            let next_path = verify_fd_under_mount(next_fd.as_raw_fd(), &canon_mount_root)?;
            if next_path.parent() != Some(cur_path.as_path()) {
                return None;
            }
            cur_fd = next_fd;
            cur_path = next_path;
        }
    }

    let resolved_host = to_host(target_dir)?;
    let canon_resolved = std::fs::canonicalize(&resolved_host).ok()?;
    if canon_resolved != cur_path {
        return None;
    }
    let dir_meta = cur_fd.metadata().ok()?;
    if !dir_meta.is_dir() {
        return None;
    }
    Some(VerifiedDumpsDir {
        win_path: target_dir.to_owned(),
        canon_mount_root,
        dir_fd: cur_fd,
        dir_id: (dir_meta.dev(), dir_meta.ino()),
    })
}

unsafe fn open_verified_user_dumps_dir() -> Option<VerifiedDumpsDir> {
    let win_dir = get_system_windows_dir()?;
    let pchealth = format!(r"{win_dir}\PCHealth");
    let error_rep = format!(r"{pchealth}\ErrorRep");
    let user_dumps = format!(r"{error_rep}\UserDumps");
    open_verified_fixed_guest_dir(&user_dumps, &[&pchealth, &error_rep])
}

/// Validates a complete `SQueueEntry` record (header, offsets, NUL-terminated
/// UTF-16 app/module strings, trailing NUL word, and valid UTC `SYSTEMTIME`)
/// and returns its UTC `FILETIME` u64 for oldest-first eviction sorting.
fn parse_systemtime_from_queue_entry(data: &[u8]) -> Option<u64> {
    if data.len() < MIN_QUEUE_ENTRY_SIZE
        || data.len() > MAX_QUEUE_ENTRY_BYTES
        || (data.len() & 1) != 0
    {
        return None;
    }
    let cb_total = read_u32_le(data, 0x00) as usize;
    let cb_header = read_u32_le(data, 0x04) as usize;
    if cb_header != QUEUE_ENTRY_HEADER_SIZE || cb_total != data.len() {
        return None;
    }
    let cb_app_offset = read_u64_le(data, 0x08) as usize;
    let cb_mod_offset = read_u64_le(data, 0x10) as usize;
    if cb_app_offset != QUEUE_ENTRY_HEADER_SIZE
        || cb_mod_offset < cb_app_offset + 2
        || cb_mod_offset > data.len() - 4
        || (cb_mod_offset & 1) != 0
    {
        return None;
    }
    // Verify NUL termination of wszAppPath, wszModPath, and trailing NUL word.
    if read_u16_le(data, cb_mod_offset - 2) != 0
        || read_u16_le(data, data.len() - 4) != 0
        || read_u16_le(data, data.len() - 2) != 0
    {
        return None;
    }

    let st = SYSTEMTIME {
        wYear: read_u16_le(data, 0x34),
        wMonth: read_u16_le(data, 0x36),
        wDayOfWeek: read_u16_le(data, 0x38),
        wDay: read_u16_le(data, 0x3A),
        wHour: read_u16_le(data, 0x3C),
        wMinute: read_u16_le(data, 0x3E),
        wSecond: read_u16_le(data, 0x40),
        wMilliseconds: read_u16_le(data, 0x42),
    };
    if st.wYear < 1601 {
        return None;
    }
    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let ok = unsafe { SystemTimeToFileTime(&st, &mut ft) };
    if ok == FALSE {
        return None;
    }
    Some(((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64))
}

fn record_owned_dump(rec: OwnedDumpRecord) {
    let mut table = OWNED_DUMPS.lock().unwrap_or_else(|e| e.into_inner());
    table.retain(|e| !e.win_path.eq_ignore_ascii_case(&rec.win_path));
    if table.len() >= MAX_OWNED_DUMPS {
        table.pop_front();
    }
    table.push_back(rec);
}

fn take_owned_dump_match(win_path: &str) -> Option<OwnedDumpRecord> {
    let mut table = OWNED_DUMPS.lock().unwrap_or_else(|e| e.into_inner());
    let pos = table
        .iter()
        .position(|e| e.win_path.eq_ignore_ascii_case(win_path))?;
    table.remove(pos)
}

/// Evicts a queued dump file ONLY if it matches an exact private owned file
/// created by this runtime inside the current verified fixed `UserDumps` mount.
/// Untrusted registry names, unrelated files, `.hdmp` siblings, and replaced /
/// hardlinked / symlinked / modified files are NEVER deleted.
fn evict_owned_dump_if_safe(raw_reg_name: &str, dumps_dir: &VerifiedDumpsDir) {
    if raw_reg_name.is_empty()
        || raw_reg_name.len() > MAX_EXE_PATH_CHARS
        || has_unsafe_guest_path_syntax(raw_reg_name)
    {
        return;
    }
    let norm = normalize(raw_reg_name);
    let Some(rec) = take_owned_dump_match(&norm) else {
        // Not created by this runtime -> never touch disk.
        return;
    };

    // Must remain a single direct `.mdmp` child of the current verified UserDumps dir
    // on the exact same canonical fixed mount root with zero DOS alias redirection.
    let expected_prefix = format!("{}\\", dumps_dir.win_path);
    if !rec
        .win_path
        .get(..expected_prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(&expected_prefix))
    {
        return;
    }
    let leaf = &rec.win_path[expected_prefix.len()..];
    if leaf != rec.leaf
        || leaf.contains(['\\', '/'])
        || !leaf.to_ascii_lowercase().ends_with(".mdmp")
        || !is_safe_exe_basename(leaf)
    {
        return;
    }
    if rec.canon_mount_root != dumps_dir.canon_mount_root
        || rec.canon_mount_root == Path::new("/")
        || guest_dos_target(rec.win_path.clone()) != rec.win_path
        || fixed_mount_root(&rec.win_path)
            .and_then(|m| std::fs::canonicalize(m).ok())
            .as_ref()
            != Some(&rec.canon_mount_root)
    {
        return;
    }

    // Pin the file through `staging::Slot` (O_NOFOLLOW, S_IFREG, nlink == 1,
    // share lease with DELETE_ACCESS, in-mount parent check) and require exact
    // private identity match before unlinking.
    let Ok(slot) = Slot::destination(&rec.win_path) else {
        return;
    };
    if !slot.exists() || slot.child_stamp() != Some(rec.child_stamp) {
        return;
    }
    let exact_identity_ok = slot
        .inspect(|file, _| {
            let meta = file.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
            if !meta.is_file()
                || meta.nlink() != 1
                || (meta.mtime(), meta.mtime_nsec()) != rec.mtime
                || file_birthtime(&meta) != rec.birthtime
            {
                return Err(ERROR_ACCESS_DENIED);
            }
            verify_fd_under_mount(file.as_raw_fd(), &rec.canon_mount_root)
                .ok_or(ERROR_ACCESS_DENIED)?;
            Ok(())
        })
        .is_ok();
    if !exact_identity_ok {
        return;
    }
    let _ = slot.remove();
}

/// Reads PE `TimeDateStamp` strictly from an already-mapped guest PE image
/// bounded by `[base, base + image_size)` using fault-safe reads (zero disk I/O).
fn read_pe_timestamp_from_memory(base: u64, image_size: usize) -> u32 {
    if base == 0 || image_size < 0x40 {
        return 0;
    }
    let mut dos = [0u8; 0x40];
    if !safe_read(base, &mut dos) || &dos[0..2] != b"MZ" {
        return 0;
    }
    let e_lfanew = read_u32_le(&dos, 0x3C) as usize;
    if e_lfanew < 0x40
        || e_lfanew > 0x10_0000
        || e_lfanew.checked_add(24).is_none_or(|end| end > image_size)
    {
        return 0;
    }
    let Some(pe_addr) = base.checked_add(e_lfanew as u64) else {
        return 0;
    };
    let mut pe = [0u8; 24];
    if !safe_read(pe_addr, &mut pe) || &pe[0..4] != b"PE\0\0" {
        return 0;
    }
    read_u32_le(&pe, 8)
}

fn read_mapped_slice(base: u64, image_size: usize, rva: usize, dst: &mut [u8]) -> bool {
    if rva
        .checked_add(dst.len())
        .is_none_or(|end| end > image_size)
    {
        return false;
    }
    let Some(addr) = base.checked_add(rva as u64) else {
        return false;
    };
    safe_read(addr, dst)
}

fn find_mapped_resource_entry(
    base: u64,
    image_size: usize,
    res_root: usize,
    res_size: usize,
    dir_off: usize,
    want_ids: &[u32],
    allow_fallback: bool,
    want_subdir: bool,
) -> Option<usize> {
    if dir_off.checked_add(16).is_none_or(|end| end > res_size) {
        return None;
    }
    let mut hdr = [0u8; 16];
    if !read_mapped_slice(base, image_size, res_root.checked_add(dir_off)?, &mut hdr) {
        return None;
    }
    let count = (read_u16_le(&hdr, 12) as usize) + (read_u16_le(&hdr, 14) as usize);
    if count == 0 || count > 256 {
        return None;
    }
    let table_bytes = count.checked_mul(8)?;
    let table_off = dir_off.checked_add(16)?;
    if table_off
        .checked_add(table_bytes)
        .is_none_or(|end| end > res_size)
    {
        return None;
    }
    let mut table = vec![0u8; table_bytes];
    if !read_mapped_slice(
        base,
        image_size,
        res_root.checked_add(table_off)?,
        &mut table,
    ) {
        return None;
    }
    let mut best: Option<u32> = None;
    let mut best_rank = want_ids.len() + usize::from(allow_fallback);
    for chunk in table.chunks_exact(8) {
        let key = read_u32_le(chunk, 0);
        let val = read_u32_le(chunk, 4);
        let rank = want_ids
            .iter()
            .position(|&id| id == key)
            .unwrap_or(want_ids.len());
        if rank < best_rank {
            best_rank = rank;
            best = Some(val);
        }
    }
    let val = best?;
    if ((val & 0x8000_0000) != 0) != want_subdir {
        return None;
    }
    Some((val & 0x7FFF_FFFF) as usize)
}

/// Extracts `[major, minor, build, revision]` from a mapped PE image's
/// `RT_VERSION` (`VS_VERSIONINFO` / `VS_FIXEDFILEINFO`) strictly in guest
/// memory bounded by `image_size` (zero disk I/O).
fn read_version_words_from_memory(base: u64, image_size: usize) -> [u16; 4] {
    let parse = || -> Option<[u16; 4]> {
        if base == 0 || image_size < 0x40 {
            return None;
        }
        let mut dos = [0u8; 0x40];
        if !read_mapped_slice(base, image_size, 0, &mut dos) || &dos[0..2] != b"MZ" {
            return None;
        }
        let e_lfanew = read_u32_le(&dos, 0x3C) as usize;
        if e_lfanew < 0x40 || e_lfanew > 0x10_0000 {
            return None;
        }
        let mut coff = [0u8; 24];
        if !read_mapped_slice(base, image_size, e_lfanew, &mut coff) || &coff[0..4] != b"PE\0\0" {
            return None;
        }
        let opt_off = e_lfanew.checked_add(24)?;
        let opt_size = read_u16_le(&coff, 20) as usize;
        let mut magic_b = [0u8; 2];
        if !read_mapped_slice(base, image_size, opt_off, &mut magic_b) {
            return None;
        }
        let dd_rel = match read_u16_le(&magic_b, 0) {
            0x010B => 96usize,  // PE32
            0x020B => 112usize, // PE32+
            _ => return None,
        };
        if opt_size < dd_rel + 24 {
            return None;
        }
        let mut nrva_b = [0u8; 4];
        if !read_mapped_slice(
            base,
            image_size,
            opt_off.checked_add(dd_rel - 4)?,
            &mut nrva_b,
        ) {
            return None;
        }
        if read_u32_le(&nrva_b, 0) <= 2 {
            return None;
        }
        // DataDirectory[2] = IMAGE_DIRECTORY_ENTRY_RESOURCE.
        let mut res_dir = [0u8; 8];
        if !read_mapped_slice(
            base,
            image_size,
            opt_off.checked_add(dd_rel + 16)?,
            &mut res_dir,
        ) {
            return None;
        }
        let res_rva = read_u32_le(&res_dir, 0) as usize;
        let res_size = read_u32_le(&res_dir, 4) as usize;
        if res_rva == 0
            || res_size < 16
            || res_rva
                .checked_add(res_size)
                .is_none_or(|end| end > image_size)
        {
            return None;
        }

        let names =
            find_mapped_resource_entry(base, image_size, res_rva, res_size, 0, &[16], false, true)?;
        let langs = find_mapped_resource_entry(
            base,
            image_size,
            res_rva,
            res_size,
            names,
            &[1],
            true,
            true,
        )?;
        let data_off = find_mapped_resource_entry(
            base,
            image_size,
            res_rva,
            res_size,
            langs,
            &[0x0409, 0],
            true,
            false,
        )?;
        if data_off.checked_add(16).is_none_or(|end| end > res_size) {
            return None;
        }
        let mut data_entry = [0u8; 16];
        if !read_mapped_slice(
            base,
            image_size,
            res_rva.checked_add(data_off)?,
            &mut data_entry,
        ) {
            return None;
        }
        let ver_rva = read_u32_le(&data_entry, 0) as usize;
        let ver_len = read_u32_le(&data_entry, 4) as usize;
        if ver_len < 6 {
            return None;
        }
        let mut first = [0u8; 6];
        if !read_mapped_slice(base, image_size, ver_rva, &mut first) {
            return None;
        }
        let tree_size = read_u16_le(&first, 0) as usize;
        if tree_size < 6 || tree_size > ver_len || read_u16_le(&first, 4) != 0 {
            return None;
        }
        let mut block = vec![0u8; tree_size];
        if !read_mapped_slice(base, image_size, ver_rva, &mut block) {
            return None;
        }
        let (val_off, val_len, is_str) = query_ver_node(&block, r"\")?;
        if is_str || val_len < 16 || val_off.checked_add(16).is_none_or(|end| end > block.len()) {
            return None;
        }
        if read_u32_le(&block, val_off) != 0xFEEF_04BD {
            return None;
        }
        let ms = read_u32_le(&block, val_off + 8);
        let ls = read_u32_le(&block, val_off + 12);
        Some([
            (ms >> 16) as u16,
            (ms & 0xFFFF) as u16,
            (ls >> 16) as u16,
            (ls & 0xFFFF) as u16,
        ])
    };
    parse().unwrap_or([0; 4])
}

/// Validates `exe_path` against the current guest process's actual live loaded
/// executable when a PE loader with a loaded main image is registered, and
/// returns `(main_base, main_size)` if available. Never opens `exe_path` from disk.
fn validate_guest_main_executable_with(
    loader: Option<&dyn crate::LoaderOps>,
    exe_path: &str,
) -> Result<Option<(u64, usize)>, u32> {
    let Some(loader) = loader else {
        return Ok(None);
    };
    let (main_base, main_path) = match (loader.get_module_handle(None), loader.module_path(None)) {
        // A registered loader without a loaded main executable (for example, a
        // DLL-only test mock installed in the process-global OnceLock) has no
        // main guest image to validate against.
        (None, None) => return Ok(None),
        (Some(base), Some(path)) => (base, path),
        // Inconsistent loader state (base without path or path without base): fail closed.
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    if !loader.is_module_live(main_base) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !normalize(exe_path).eq_ignore_ascii_case(&normalize(&main_path)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let image_size = loader
        .module_image_info(main_base)
        .map(|(sz, _)| sz as usize)
        .unwrap_or(0);
    Ok(Some((main_base as u64, image_size)))
}

fn validate_guest_main_executable(exe_path: &str) -> Result<Option<(u64, usize)>, u32> {
    validate_guest_main_executable_with(
        crate::try_loader().map(|l| l as &dyn crate::LoaderOps),
        exe_path,
    )
}

fn is_live_guest_thread(tid: u32, current_tid: u32) -> bool {
    if tid == 0 {
        return false;
    }
    if tid == current_tid {
        return true;
    }
    crate::thread::find_by_tid(tid).is_some_and(|t| t.exit_code().is_none())
}

fn in_live_loaded_guest_module(addr: u64) -> Option<(u64, usize, String)> {
    if addr == 0 {
        return None;
    }
    let loader = crate::try_loader()?;
    let base = loader.module_from_address(addr as usize)?;
    if !loader.is_module_live(base) {
        return None;
    }
    let (size, _) = loader.module_image_info(base)?;
    let base_u64 = base as u64;
    let offset = addr.checked_sub(base_u64)?;
    if offset >= u64::from(size.max(1)) {
        return None;
    }
    let path = loader.module_path(Some(base)).unwrap_or_default();
    Some((base_u64, size as usize, path))
}

fn has_live_guest_main_executable() -> bool {
    crate::try_loader().is_some_and(|loader| {
        loader
            .get_module_handle(None)
            .is_some_and(|base| loader.is_module_live(base) && loader.module_path(None).is_some())
    })
}

unsafe fn is_in_guest_thread_stack(tid: u32, addr: u64) -> bool {
    if !has_live_guest_main_executable() || addr < 0x1000 {
        return false;
    }
    let teb_ptr = if tid == GetCurrentThreadId() {
        teb::current_raw()
    } else {
        crate::thread::find_by_tid(tid)
            .filter(|t| t.exit_code().is_none())
            .map(|t| t.teb.load(std::sync::atomic::Ordering::Relaxed) as *mut u8)
            .unwrap_or(ptr::null_mut())
    };
    if teb_ptr.is_null() {
        return false;
    }
    let low = teb::field::<usize>(teb_ptr, teb::off::STACK_LIMIT) as u64;
    let high = teb::field::<usize>(teb_ptr, teb::off::STACK_BASE) as u64;
    low >= 0x1000 && low < high && addr >= low && addr < high
}

fn is_committed_guest_vm_readable(addr: u64) -> bool {
    if addr < 0x1000 {
        return false;
    }
    let addr_usize = addr as usize;
    if !is_guest_vm_addr(addr_usize) {
        return false;
    }
    let Some(mbi) = query_vm(addr_usize) else {
        return false;
    };
    mbi.state == MEM_COMMIT
        && (mbi.protect & 0xFF) != PAGE_NOACCESS
        && (mbi.protect & PAGE_GUARD) == 0
}

/// True if `addr` is an allowed guest stack or guest VM data address (never a
/// host/runtime heap address or host stack address).
unsafe fn is_allowed_dump_stack_addr(addr: u64, tid: u32) -> bool {
    if addr < 0x1000 || crate::heap::is_ours(addr as usize as *mut c_void) {
        return false;
    }
    is_in_guest_thread_stack(tid, addr) || is_committed_guest_vm_readable(addr)
}

/// True if `addr` is an allowed guest executable code address (live loaded
/// guest module or executable guest VM allocation; never runtime heap/host code).
unsafe fn is_allowed_dump_code_addr(addr: u64) -> bool {
    if addr < 0x1000 || crate::heap::is_ours(addr as usize as *mut c_void) {
        return false;
    }
    in_live_loaded_guest_module(addr).is_some() || is_guest_exec_vm_addr(addr as usize)
}

/// True if `addr` points to live readable host/runtime memory (including
/// runtime heap allocations) rather than guest modules/VM/stack.
unsafe fn is_live_host_or_runtime_heap_addr(addr: u64, tid: u32) -> bool {
    if addr < 0x1000 {
        return false;
    }
    if crate::heap::is_ours(addr as usize as *mut c_void) {
        return true;
    }
    if in_live_loaded_guest_module(addr).is_some()
        || is_committed_guest_vm_readable(addr)
        || is_in_guest_thread_stack(tid, addr)
    {
        return false;
    }
    let mut probe = [0u8; 1];
    safe_read(addr, &mut probe)
}

/// Filter register values before writing the guest context stream.
unsafe fn sanitize_dump_context(mut ctx: Context, tid: u32) -> Context {
    if !is_allowed_dump_stack_addr(ctx.gpr[RSP], tid) {
        ctx.gpr[RSP] = 0;
    }
    if !is_allowed_dump_code_addr(ctx.rip) {
        ctx.rip = 0;
    }
    for reg in &mut ctx.gpr {
        if *reg != 0 && is_live_host_or_runtime_heap_addr(*reg, tid) {
            *reg = 0;
        }
    }
    ctx
}

/// Sanitizes an `ExceptionRecord` snapshot so no runtime heap or host pointers
/// are written into `ExceptionStream`.
unsafe fn sanitize_exception_record(mut er: ExceptionRecord, tid: u32) -> ExceptionRecord {
    let rec_addr = er.record as usize as u64;
    if rec_addr != 0 && !is_allowed_dump_stack_addr(rec_addr, tid) {
        er.record = ptr::null_mut();
    }
    let exc_addr = er.address as usize as u64;
    if exc_addr != 0 && is_live_host_or_runtime_heap_addr(exc_addr, tid) {
        er.address = ptr::null_mut();
    }
    er.number_parameters = er.number_parameters.min(15);
    er.information[er.number_parameters as usize..].fill(0);
    for slot in er
        .information
        .iter_mut()
        .take(er.number_parameters as usize)
    {
        if *slot != 0 && is_live_host_or_runtime_heap_addr(*slot, tid) {
            *slot = 0;
        }
    }
    er
}

/// Copy each guest record once. Only the calling thread can supply a live
/// fallback context; omit unavailable contexts from the dump.
unsafe fn snapshot_and_sanitize_exception_pointers(
    pep_ptr: u64,
    tid: u32,
) -> Option<(Option<ExceptionRecord>, Option<Context>)> {
    let current = || {
        (tid == GetCurrentThreadId())
            .then(capture_guest_context)
            .flatten()
            .map(|c| sanitize_dump_context(c, tid))
    };
    if pep_ptr == 0 {
        return Some((None, current()));
    }

    if !guest_io_accessible(pep_ptr as usize, 16, false) {
        return None;
    }
    let mut ep_raw = [0u8; 16];
    if !safe_read(pep_ptr, &mut ep_raw) {
        return None;
    }
    let er_ptr = read_u64_le(&ep_raw, 0);
    let ctx_ptr = read_u64_le(&ep_raw, 8);

    let er = if er_ptr != 0 {
        let er_size = std::mem::size_of::<ExceptionRecord>();
        if !guest_io_accessible(er_ptr as usize, er_size, false) {
            return None;
        }
        let mut raw = vec![0u8; er_size];
        if !safe_read(er_ptr, &mut raw) {
            return None;
        }
        let copied = ptr::read_unaligned(raw.as_ptr() as *const ExceptionRecord);
        Some(sanitize_exception_record(copied, tid))
    } else {
        None
    };

    let ctx = if ctx_ptr != 0 {
        let ctx_size = std::mem::size_of::<Context>();
        if !guest_io_accessible(ctx_ptr as usize, ctx_size, false) {
            return None;
        }
        let mut raw = vec![0u8; ctx_size];
        if !safe_read(ctx_ptr, &mut raw) {
            return None;
        }
        let copied = ptr::read_unaligned(raw.as_ptr() as *const Context);
        Some(sanitize_dump_context(copied, tid))
    } else {
        current()
    };

    Some((er, ctx))
}

unsafe fn resolve_faulting_module(pv_fault_addr: u64, tid: u32) -> (String, [u16; 4], u32, u64) {
    if pv_fault_addr == 0 {
        return (String::new(), [0; 4], 0, 0);
    }
    if let Some((base, size, mod_path)) = in_live_loaded_guest_module(pv_fault_addr) {
        let offset = pv_fault_addr.wrapping_sub(base);
        let stamp = read_pe_timestamp_from_memory(base, size);
        let ver = read_version_words_from_memory(base, size);
        return (mod_path, ver, stamp, offset);
    }
    // Match `helper_10640` (`0x10988..0x109a8`): when no loaded guest module
    // matches `pvFaultAddr`, `ulOffset` falls back to `pvFaultAddr`, except we
    // suppress live host/runtime heap addresses.
    let safe_offset = if is_live_host_or_runtime_heap_addr(pv_fault_addr, tid) {
        0
    } else {
        pv_fault_addr
    };
    (String::new(), [0; 4], 0, safe_offset)
}

fn encode_utf16_trunc_z(s: &str, max_units_with_nul: usize) -> Vec<u16> {
    let cap = max_units_with_nul.max(1);
    let mut out = Vec::new();
    for u in s.encode_utf16() {
        if out.len() + 1 >= cap {
            break;
        }
        out.push(u);
    }
    out.push(0);
    out
}

/// Serializes the exact WS2003 SP2 x64 `SQueueEntry` binary record verified at
/// `ReportFaultToQueue` (`0xa4ee..0xa685`), `ReportFaultFromQueue`
/// (`0x8fca..0x90f1`), and `TrimQueue` (`0x77e9..0x7814`).
#[allow(clippy::too_many_arguments)]
fn serialize_queue_entry(
    app_path: &str,
    mod_path: &str,
    app_ver: [u16; 4],
    mod_ver: [u16; 4],
    app_stamp: u32,
    mod_stamp: u32,
    ul_offset: u64,
    st_fault: &SYSTEMTIME,
    info: &ParsedFaultRepInfo,
) -> Vec<u8> {
    let app_units = encode_utf16_trunc_z(app_path, MAX_PATH_CHARS);
    let mod_units = encode_utf16_trunc_z(mod_path, MAX_PATH_CHARS);
    let app_chars_with_nul = app_units.len();
    let mod_chars_no_nul = mod_units.len().saturating_sub(1);

    // Exact WS2003 formula (`0xa51f..0xa522`):
    // `cbTotal = 0x6c + 2 * (app_chars_with_nul + mod_chars_no_nul)`
    let cb_total = 0x6C + 2 * (app_chars_with_nul + mod_chars_no_nul);
    let cb_app_offset = QUEUE_ENTRY_HEADER_SIZE as u64;
    let cb_mod_offset = (QUEUE_ENTRY_HEADER_SIZE + 2 * app_chars_with_nul) as u64;

    let mut out = vec![0u8; cb_total];
    out[0x00..0x04].copy_from_slice(&(cb_total as u32).to_le_bytes());
    out[0x04..0x08].copy_from_slice(&(QUEUE_ENTRY_HEADER_SIZE as u32).to_le_bytes());
    out[0x08..0x10].copy_from_slice(&cb_app_offset.to_le_bytes());
    out[0x10..0x18].copy_from_slice(&cb_mod_offset.to_le_bytes());
    out[0x18..0x20].copy_from_slice(&ul_offset.to_le_bytes());

    for (i, w) in app_ver.iter().enumerate() {
        let off = 0x20 + i * 2;
        out[off..off + 2].copy_from_slice(&w.to_le_bytes());
    }
    for (i, w) in mod_ver.iter().enumerate() {
        let off = 0x28 + i * 2;
        out[off..off + 2].copy_from_slice(&w.to_le_bytes());
    }

    out[0x30..0x34].copy_from_slice(&info.f_is_64bit.to_le_bytes());
    let st_words = [
        st_fault.wYear,
        st_fault.wMonth,
        st_fault.wDayOfWeek,
        st_fault.wDay,
        st_fault.wHour,
        st_fault.wMinute,
        st_fault.wSecond,
        st_fault.wMilliseconds,
    ];
    for (i, w) in st_words.iter().enumerate() {
        let off = 0x34 + i * 2;
        out[off..off + 2].copy_from_slice(&w.to_le_bytes());
    }

    out[0x48..0x4C].copy_from_slice(&info.dw_ex_code.to_le_bytes());
    out[0x50..0x58].copy_from_slice(&info.pv_ex_param.to_le_bytes());
    out[0x58..0x5C].copy_from_slice(&app_stamp.to_le_bytes());
    out[0x5C..0x60].copy_from_slice(&mod_stamp.to_le_bytes());
    out[0x60..0x64].copy_from_slice(&info.dw_hook_flag.to_le_bytes());

    let mut pos = QUEUE_ENTRY_HEADER_SIZE;
    for u in &app_units {
        out[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
        pos += 2;
    }
    for u in &mod_units {
        out[pos..pos + 2].copy_from_slice(&u.to_le_bytes());
        pos += 2;
    }
    out
}

fn wide_z_bytes(s: &str) -> Vec<u8> {
    let units = to_wide_z(s);
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes
}

/// Exclusively creates a new private `.mdmp` file inside `dumps_dir.dir_fd`
/// using `openat(O_CREAT | O_EXCL | O_NOFOLLOW)`, returning a pinned rollback
/// guard and an exclusive guest `HANDLE` ready for `MiniDumpWriteDump`.
unsafe fn create_pinned_dump_file(
    dumps_dir: &VerifiedDumpsDir,
    exe_name: &str,
    st: &SYSTEMTIME,
) -> Result<(String, String, PinnedCreateGuard, HANDLE), u32> {
    let open_flags = libc::O_RDWR
        | libc::O_CREAT
        | libc::O_EXCL
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK;

    // Start after the last successful reservation. A second enqueue in the
    // same second must not immediately recycle the path it just evicted.
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let first = NEXT.load(Ordering::Relaxed);
    for offset in 0..100 {
        let seq = (first + offset) % 100;
        let leaf = format!(
            "{exe_name}.{:04}{:02}{:02}-{:02}{:02}{:02}-{seq:02}.mdmp",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        );
        if !is_safe_exe_basename(&leaf) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let candidate = format!("{}\\{leaf}", dumps_dir.win_path);
        if guest_dos_target(candidate.clone()) != candidate
            || fixed_mount_root(&candidate)
                .and_then(|m| std::fs::canonicalize(m).ok())
                .as_ref()
                != Some(&dumps_dir.canon_mount_root)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        let leaf_cstr = CString::new(leaf.as_bytes()).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let dir_clone = dumps_dir
            .dir_fd
            .try_clone()
            .map_err(|_| ERROR_ACCESS_DENIED)?;
        let fd = libc::openat(
            dumps_dir.dir_fd.as_raw_fd(),
            leaf_cstr.as_ptr(),
            open_flags,
            0o600i32,
        );
        if fd < 0 {
            let raw_err = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if raw_err == libc::EEXIST {
                continue;
            }
            return Err(ERROR_ACCESS_DENIED);
        }
        let file = File::from_raw_fd(fd);
        let guard = PinnedCreateGuard {
            dir_fd: Some(dir_clone),
            leaf_cstr,
            pinned_file: Some(file),
            canon_mount_root: dumps_dir.canon_mount_root.clone(),
            win_path: candidate.clone(),
            armed: true,
        };

        let file = guard
            .pinned_file()
            .unwrap()
            .try_clone()
            .map_err(|_| ERROR_ACCESS_DENIED)?;
        let meta = file.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || verify_fd_under_mount(file.as_raw_fd(), &dumps_dir.canon_mount_root).is_none()
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        let access = GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS;
        let lease = reserve_file_share(file.as_fd(), access, 0)?;
        let h_file = wrap_owned_fd_with_share(
            OwnedFd::from(file),
            FileKind::Disk,
            candidate.clone(),
            access,
            Some(lease),
        );
        NEXT.store((seq + 1) % 100, Ordering::Relaxed);
        return Ok((candidate, leaf, guard, h_file));
    }
    Err(ERROR_FILE_EXISTS)
}

/// Transfers a newly written pinned dump file to `staging::Slot`, proving the
/// exact private inode, link count (`nlink == 1`), size, timestamps, parent
/// directory identity, and mount root still match the pinned creation descriptor.
fn verify_and_pin_created_dump(
    dumps_dir: &VerifiedDumpsDir,
    win_path: &str,
    leaf: &str,
    create_guard: &mut PinnedCreateGuard,
) -> Result<(SlotRollbackGuard, OwnedDumpRecord), u32> {
    let pinned = create_guard.pinned_file().ok_or(ERROR_ACCESS_DENIED)?;
    pinned.sync_all().map_err(|_| ERROR_ACCESS_DENIED)?;
    let pinned_meta = pinned.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
    if !pinned_meta.is_file()
        || pinned_meta.nlink() != 1
        || pinned_meta.len() < 32
        || verify_fd_under_mount(pinned.as_raw_fd(), &dumps_dir.canon_mount_root).is_none()
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let pinned_id = (pinned_meta.dev(), pinned_meta.ino());
    let pinned_len = pinned_meta.len();
    let pinned_ctime = (pinned_meta.ctime(), pinned_meta.ctime_nsec());
    let pinned_mtime = (pinned_meta.mtime(), pinned_meta.mtime_nsec());
    let pinned_birth = file_birthtime(&pinned_meta);

    let slot = Slot::destination(win_path)?;
    if !slot.exists() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let child_stamp = slot.child_stamp().ok_or(ERROR_ACCESS_DENIED)?;
    slot.inspect(|file, size| {
        let meta = file.metadata().map_err(|_| ERROR_ACCESS_DENIED)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || size != pinned_len
            || (meta.dev(), meta.ino()) != pinned_id
            || (meta.ctime(), meta.ctime_nsec()) != pinned_ctime
            || (meta.mtime(), meta.mtime_nsec()) != pinned_mtime
            || file_birthtime(&meta) != pinned_birth
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        verify_fd_under_mount(file.as_raw_fd(), &dumps_dir.canon_mount_root)
            .ok_or(ERROR_ACCESS_DENIED)?;
        Ok(())
    })?;
    let dir_meta = dumps_dir
        .dir_fd
        .metadata()
        .map_err(|_| ERROR_ACCESS_DENIED)?;
    if (dir_meta.dev(), dir_meta.ino()) != dumps_dir.dir_id {
        return Err(ERROR_ACCESS_DENIED);
    }

    // Slot now pins the verified file for replacement-safe rollback; disarm the
    // initial creation guard so only Slot owns rollback.
    create_guard.disarm();
    let record = OwnedDumpRecord {
        win_path: win_path.to_owned(),
        leaf: leaf.to_owned(),
        canon_mount_root: dumps_dir.canon_mount_root.clone(),
        child_stamp,
        mtime: pinned_mtime,
        birthtime: pinned_birth,
    };
    Ok((SlotRollbackGuard::new(slot), record))
}

/// `faultrep!ReportFaultToQueue` (Windows Server 2003 SP2 x64 ord `#9`, RVA
/// `0x9eb0`).
///
/// Writes a genuine `MDMP` minidump for the current guest process under a
/// verified fixed local `%SystemRoot%\PCHealth\ErrorRep\UserDumps\` mount,
/// enforces setup/policy gating and `MaxUserQueueSize` with replacement-safe
/// owned-only eviction, persists the binary `SQueueEntry` record under
/// `HKLM\SOFTWARE\Microsoft\PCHealth\ErrorReporting\UserFaults`, and registers
/// `UserFaultCheck` under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run`.
pub unsafe extern "win64" fn ReportFaultToQueue(pfri: *const c_void) -> u32 {
    let Ok(_reentry) = ReentrancyGuard::enter() else {
        set_last_err(ERROR_BUSY);
        return FRRV_ERR_NO_DW;
    };

    let Some(info) = read_fault_rep_info(pfri) else {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR_NO_DW;
    };
    if info.dw_pid == 0 || info.wsz_exe_path_ptr == 0 {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR_NO_DW;
    }
    let exe_path =
        match read_terminated_text(info.wsz_exe_path_ptr as usize, true, MAX_EXE_PATH_CHARS) {
            Ok(s) => s,
            Err(e) => {
                set_last_err(e);
                return FRRV_ERR_NO_DW;
            }
        };
    let Some(exe_name) = extract_exe_basename(&exe_path) else {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR_NO_DW;
    };
    if info.dw_pid != GetCurrentProcessId() {
        set_last_err(ERROR_ACCESS_DENIED);
        return FRRV_ERR_NO_DW;
    }
    let current_tid = GetCurrentThreadId();
    let target_tid = if info.dw_tid == 0 {
        current_tid
    } else if is_live_guest_thread(info.dw_tid, current_tid) {
        info.dw_tid
    } else {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR_NO_DW;
    };

    let main_module = match validate_guest_main_executable(&exe_path) {
        Ok(m) => m,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    };

    let Some((sanitized_er, sanitized_ctx)) =
        snapshot_and_sanitize_exception_pointers(info.pep_ptr, target_tid)
    else {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR_NO_DW;
    };

    let _lock = USER_QUEUE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Setup and policy gating (fail closed on corrupt registry data).
    match read_setup_status() {
        Ok(0) => {}
        Ok(_) => return FRRV_ERR_NO_DW,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    }
    match read_er_reporting_config() {
        Ok((0, _)) => return FRRV_ERR_NO_DW,
        Ok((_, _)) => {}
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    }
    match is_exe_excluded(exe_name) {
        Ok(true) => return FRRV_ERR_NO_DW,
        Ok(false) => {}
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    }
    let max_queue = match read_max_user_queue_size() {
        Ok(0) => return FRRV_ERR_NO_DW,
        Ok(v) => v,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    };

    let Some(dumps_dir) = open_verified_user_dumps_dir() else {
        set_last_err(ERROR_ACCESS_DENIED);
        return FRRV_ERR_NO_DW;
    };

    let user_faults_key = match open_or_create_hklm_key(KEY_USER_FAULTS, KEY_ALL_LOCAL) {
        Ok(k) => k,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    };
    let run_key = match open_or_create_hklm_key(KEY_RUN, KEY_SET_VALUE) {
        Ok(k) => k,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    };

    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    GetSystemTime(&mut st);

    let (dump_path, leaf, mut create_guard, h_file) =
        match create_pinned_dump_file(&dumps_dir, exe_name, &st) {
            Ok(v) => v,
            Err(e) => {
                set_last_err(e);
                return FRRV_ERR_NO_DW;
            }
        };

    let dump_ok = write_fault_snapshot(h_file, target_tid, sanitized_er, sanitized_ctx);
    let dump_err = if dump_ok == FALSE {
        last_err_or(ERROR_INVALID_PARAMETER)
    } else {
        ERROR_SUCCESS
    };
    let _ = CloseHandle(h_file);
    if dump_ok == FALSE {
        set_last_err(dump_err);
        return FRRV_ERR_NO_DW;
    }

    let (mut slot_guard, owned_record) =
        match verify_and_pin_created_dump(&dumps_dir, &dump_path, &leaf, &mut create_guard) {
            Ok(v) => v,
            Err(e) => {
                // The armed guard checks mount, path, link count and descriptor identity.
                set_last_err(e);
                return FRRV_ERR_NO_DW;
            }
        };
    drop(create_guard);

    // Extract PE metadata strictly from live loaded guest modules (zero disk reads).
    let (app_stamp, app_ver) = match main_module {
        Some((base, size)) => (
            read_pe_timestamp_from_memory(base, size),
            read_version_words_from_memory(base, size),
        ),
        None => (0, [0; 4]),
    };
    let (mod_path, mod_ver, mod_stamp, ul_offset) =
        resolve_faulting_module(info.pv_fault_addr, target_tid);

    let entry = serialize_queue_entry(
        &exe_path, &mod_path, app_ver, mod_ver, app_stamp, mod_stamp, ul_offset, &st, &info,
    );

    let displaced = match publish_registry_queue_entry(
        user_faults_key.0,
        (&dump_path, REG_BINARY, entry),
        run_key.0,
        (
            RUN_VAL_USER_FAULT_CHECK,
            REG_EXPAND_SZ,
            wide_z_bytes(RUN_CMD_USER_FAULT_CHECK),
        ),
        max_queue as usize,
        |ty, data| {
            if ty == REG_BINARY {
                parse_systemtime_from_queue_entry(data)
            } else {
                None
            }
        },
    ) {
        Ok(names) => names,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR_NO_DW;
        }
    };
    for name in displaced {
        evict_owned_dump_if_safe(&name, &dumps_dir);
    }

    // Release the pinned slot handle before returning so guest tools can open the dump.
    drop(slot_guard.commit());
    record_owned_dump(owned_record);
    FRRV_OK_QUEUED
}

/// `faultrep!ReportEREvent` (Windows Server 2003 SP2 x64 ord `#4`, RVA
/// `0x15a60`).
///
/// Queues kernel fault (`eet = 0`) and shutdown (`eet = 1`) events into bounded
/// guest PCHealth registry queues (`KernelFaults` / `ShutdownEvents`) with an
/// 8-byte UTC `FILETIME` value and registers the corresponding `dumprep`
/// `Run` entry, returning `frrvOk` (`0`) only when policy permits queueing and
/// both registry writes succeed. Never deletes files on disk.
pub unsafe extern "win64" fn ReportEREvent(
    eet: DWORD,
    wsz_dump: LPCWSTR,
    pei: *const c_void,
) -> u32 {
    let Ok(_reentry) = ReentrancyGuard::enter() else {
        set_last_err(ERROR_BUSY);
        return FRRV_ERR;
    };

    if eet > EET_USE_EVENT_INFO {
        set_last_err(ERROR_INVALID_PARAMETER);
        return FRRV_ERR;
    }

    if eet == EET_USE_EVENT_INFO {
        if pei.is_null() || !guest_io_accessible(pei as usize, EVENT_INFO_MIN_SIZE, false) {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
        let mut head = [0u8; EVENT_INFO_MIN_SIZE];
        if !safe_read(pei as u64, &mut head) {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
        let event_info_cb_size = read_u32_le(&head, 0x00);
        let wsz_event_name = read_u64_le(&head, 0x08);
        let wsz_title = read_u64_le(&head, 0x20);
        let wsz_stage2 = read_u64_le(&head, 0x30);
        if wsz_event_name == 0 || wsz_title == 0 || wsz_stage2 == 0 {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
        for ptr_u64 in [wsz_event_name, wsz_title, wsz_stage2] {
            match read_terminated_text(ptr_u64 as usize, true, MAX_EVENT_TEXT_CHARS) {
                Ok(s) if !s.is_empty() && !s.chars().any(|c| c < ' ' || c == '\u{007f}') => {}
                Ok(_) => {
                    set_last_err(ERROR_INVALID_PARAMETER);
                    return FRRV_ERR;
                }
                Err(e) => {
                    set_last_err(e);
                    return FRRV_ERR;
                }
            }
        }
        if event_info_cb_size != EVENT_INFO_FULL_SIZE as u32
            || !guest_io_accessible(pei as usize, EVENT_INFO_FULL_SIZE, false)
        {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
        let mut full = [0u8; EVENT_INFO_FULL_SIZE];
        if !safe_read(pei as u64, &mut full) {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
    }

    let dump_path = if eet == EET_KERNEL_FAULT || eet == EET_SHUTDOWN {
        if wsz_dump.is_null() {
            set_last_err(ERROR_INVALID_PARAMETER);
            return FRRV_ERR;
        }
        match read_terminated_text(wsz_dump as usize, true, MAX_PATH_CHARS) {
            Ok(s)
                if !s.is_empty()
                    && s.len() <= MAX_PATH_CHARS
                    && !s.chars().any(|c| c < ' ' || c == '\u{007f}') =>
            {
                s
            }
            Ok(_) => {
                set_last_err(ERROR_INVALID_PARAMETER);
                return FRRV_ERR;
            }
            Err(e) => {
                set_last_err(e);
                return FRRV_ERR;
            }
        }
    } else {
        String::new()
    };

    let _lock = ER_EVENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let (do_report, show_ui) = match read_er_reporting_config() {
        Ok(cfg) => cfg,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR;
        }
    };
    let setup_status = match read_setup_status() {
        Ok(s) => s,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR;
        }
    };

    if eet == EET_USE_EVENT_INFO {
        if setup_status != 0 {
            return FRRV_ERR;
        }
        log::warn!(
            "faultrep!ReportEREvent(eet={eet}) requires Dr. Watson (dwwin.exe) -> frrvErrNoDW ({FRRV_ERR_NO_DW})"
        );
        return FRRV_ERR_NO_DW;
    }

    // Policy gating: when reporting or the specific event class is disabled,
    // refuse honestly without queueing or returning a fake FRRV_OK.
    if do_report == 0 {
        return FRRV_ERR_NO_DW;
    }
    let include_name = if eet == EET_SHUTDOWN {
        "IncludeShutdownErrs"
    } else {
        "IncludeKernelFaults"
    };
    match query_policy_or_base_dword(include_name, 1) {
        Ok(0) => return FRRV_ERR_NO_DW,
        Ok(_) => {}
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR;
        }
    }

    if setup_status == 0 && show_ui == 0 {
        log::warn!(
            "faultrep!ReportEREvent(eet={eet}) headless ShowUI=0 requires Dr. Watson (dwwin.exe) -> frrvErrNoDW ({FRRV_ERR_NO_DW})"
        );
        return FRRV_ERR_NO_DW;
    }

    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    GetSystemTimeAsFileTime(&mut ft);
    let mut ft_bytes = [0u8; 8];
    ft_bytes[0..4].copy_from_slice(&ft.dwLowDateTime.to_le_bytes());
    ft_bytes[4..8].copy_from_slice(&ft.dwHighDateTime.to_le_bytes());

    let (queue_subkey, run_name, run_cmd) = if eet == EET_SHUTDOWN {
        (
            KEY_SHUTDOWN_EVENTS,
            RUN_VAL_SHUTDOWN_EVENT_CHECK,
            RUN_CMD_SHUTDOWN_EVENT_CHECK,
        )
    } else {
        (
            KEY_KERNEL_FAULTS,
            RUN_VAL_KERNEL_FAULT_CHECK,
            RUN_CMD_KERNEL_FAULT_CHECK,
        )
    };

    let queue_key = match open_or_create_hklm_key(queue_subkey, KEY_ALL_LOCAL) {
        Ok(k) => k,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR;
        }
    };
    let run_key = match open_or_create_hklm_key(KEY_RUN, KEY_SET_VALUE) {
        Ok(k) => k,
        Err(e) => {
            set_last_err(e);
            return FRRV_ERR;
        }
    };

    if let Err(e) = publish_registry_queue_entry(
        queue_key.0,
        (&dump_path, REG_BINARY, ft_bytes.to_vec()),
        run_key.0,
        (run_name, REG_EXPAND_SZ, wide_z_bytes(run_cmd)),
        MAX_ER_EVENT_QUEUE_SIZE as usize,
        |ty, data| {
            (ty == REG_BINARY && data.len() == 8)
                .then(|| read_u64_le(data, 0))
                .filter(|ft| *ft != 0)
        },
    ) {
        set_last_err(e);
        return FRRV_ERR;
    }
    FRRV_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegDeleteTreeW, RegDeleteValueW, RegEnumValueW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::types::err::ERROR_NO_MORE_ITEMS;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const REG_SZ: u32 = 1;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Completely isolates `HKLM` for a single native unit test via
    /// `RegOverridePredefKey` and deletes its backing key on drop.
    struct IsolatedHklm {
        name: Vec<u16>,
    }

    impl IsolatedHklm {
        unsafe fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let name = to_wide_z(&format!("FaultRepLocal460TestHive_{pid}_{seq}"));
            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    name.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_LOCAL,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1);
            let guard = Self { name };
            assert_eq!(RegOverridePredefKey(HKLM, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            guard
        }
    }

    impl Drop for IsolatedHklm {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKLM, ptr::null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.name.as_ptr());
            }
        }
    }

    fn clear_owned_dumps_for_test() {
        OWNED_DUMPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    unsafe fn set_reg_dword(subkey: &str, name: &str, val: u32) {
        let k = open_or_create_hklm_key(subkey, KEY_SET_VALUE).unwrap();
        let name_z = to_wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(k.0, name_z.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_reg_raw(subkey: &str, name: &str, ty: u32, data: &[u8]) {
        let k = open_or_create_hklm_key(subkey, KEY_SET_VALUE).unwrap();
        let name_z = to_wide_z(name);
        assert_eq!(
            RegSetValueExW(
                k.0,
                name_z.as_ptr(),
                0,
                ty,
                data.as_ptr(),
                data.len() as u32
            ),
            ERROR_SUCCESS
        );
    }

    unsafe fn del_reg_value(subkey: &str, name: &str) {
        if let Ok(k) = open_or_create_hklm_key(subkey, KEY_SET_VALUE) {
            let _ = RegDeleteValueW(k.0, to_wide_z(name).as_ptr());
        }
    }

    unsafe fn read_reg_value_raw(subkey: &str, name: &str) -> Option<(u32, Vec<u8>)> {
        let mut hkey: HANDLE = ptr::null_mut();
        let sub_z = to_wide_z(subkey);
        if RegOpenKeyExW(HKLM, sub_z.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let _guard = RegKeyGuard(hkey);
        let name_z = to_wide_z(name);
        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        if RegQueryValueExW(
            hkey,
            name_z.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            ptr::null_mut(),
            &mut cb,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let mut data = vec![0u8; cb as usize];
        if RegQueryValueExW(
            hkey,
            name_z.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            data.as_mut_ptr(),
            &mut cb,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        data.truncate(cb as usize);
        Some((ty, data))
    }

    unsafe fn list_key_entries(subkey: &str) -> Vec<(String, u32, Vec<u8>)> {
        let Ok(k) = open_or_create_hklm_key(subkey, KEY_READ) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut name_buf = vec![0u16; 1024];
            let mut cch = name_buf.len() as u32;
            let mut ty = 0u32;
            let mut data = vec![0u8; 4096];
            let mut cb = data.len() as u32;
            let st = RegEnumValueW(
                k.0,
                idx,
                name_buf.as_mut_ptr(),
                &mut cch,
                ptr::null_mut(),
                &mut ty,
                data.as_mut_ptr(),
                &mut cb,
            );
            if st == ERROR_NO_MORE_ITEMS {
                break;
            }
            assert_eq!(st, ERROR_SUCCESS);
            let name = String::from_utf16_lossy(&name_buf[..cch as usize]);
            data.truncate(cb as usize);
            out.push((name, ty, data));
            idx += 1;
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_raw_fault_info(
        pid: u32,
        is_64bit: u32,
        tid: u32,
        fault_addr: u64,
        exe_path_ptr: u64,
        pep_ptr: u64,
        ex_code: u32,
        ex_param: u64,
        hook_flag: u32,
    ) -> [u8; FAULT_REP_INFO_SIZE] {
        let mut raw = [0u8; FAULT_REP_INFO_SIZE];
        raw[0x00..0x04].copy_from_slice(&pid.to_le_bytes());
        raw[0x04..0x08].copy_from_slice(&is_64bit.to_le_bytes());
        raw[0x08..0x0C].copy_from_slice(&tid.to_le_bytes());
        raw[0x10..0x18].copy_from_slice(&fault_addr.to_le_bytes());
        raw[0x18..0x20].copy_from_slice(&exe_path_ptr.to_le_bytes());
        raw[0x20..0x28].copy_from_slice(&pep_ptr.to_le_bytes());
        raw[0x28..0x2C].copy_from_slice(&ex_code.to_le_bytes());
        raw[0x30..0x38].copy_from_slice(&ex_param.to_le_bytes());
        raw[0x38..0x3C].copy_from_slice(&hook_flag.to_le_bytes());
        raw
    }

    fn mdmp_memory_list_ranges(mdmp: &[u8]) -> Vec<(u64, u32)> {
        assert!(mdmp.len() >= 32);
        assert_eq!(&mdmp[0..4], b"MDMP");
        assert_eq!(read_u16_le(mdmp, 4), 0xA793);
        let n_streams = read_u32_le(mdmp, 8) as usize;
        let dir_rva = read_u32_le(mdmp, 12) as usize;
        let mut ranges = Vec::new();
        for i in 0..n_streams {
            let off = dir_rva + i * 12;
            let stype = read_u32_le(mdmp, off);
            let rva = read_u32_le(mdmp, off + 8) as usize;
            if stype == 5 {
                // MemoryListStream
                let count = read_u32_le(mdmp, rva) as usize;
                for j in 0..count {
                    let e = rva + 4 + j * 16;
                    let start = read_u64_le(mdmp, e);
                    let len = read_u32_le(mdmp, e + 8);
                    ranges.push((start, len));
                }
            }
        }
        ranges
    }

    #[test]
    fn report_fault_to_queue_validates_inputs_tid_reentrancy_and_policy_gating() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_owned_dumps_for_test();
        unsafe {
            let _hive = IsolatedHklm::new();
            let _mount = crate::path::tests::temp_mount(r"C:\Windows\PCHealth");
            let pid = GetCurrentProcessId();
            let tid = GetCurrentThreadId();
            let exe_z = to_wide_z(r"C:\Apps\sample460.exe");

            // NULL and unmapped struct pointers.
            assert_eq!(ReportFaultToQueue(ptr::null()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportFaultToQueue(0x1234usize as *const c_void),
                FRRV_ERR_NO_DW
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            // Missing PID / NULL path / invalid paths / reserved devices / traversal.
            let bad_pid = build_raw_fault_info(0, 1, tid, 0, exe_z.as_ptr() as u64, 0, 0, 0, 0);
            assert_eq!(ReportFaultToQueue(bad_pid.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            let null_path = build_raw_fault_info(pid, 1, tid, 0, 0, 0, 0, 0, 0);
            assert_eq!(
                ReportFaultToQueue(null_path.as_ptr().cast()),
                FRRV_ERR_NO_DW
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            for bad_str in [
                "",
                r"C:\Apps\",
                r"C:\Apps\CON",
                r"C:\Apps\PRN.exe",
                r"C:\Apps\COM1",
                r"C:\Apps\bad*name.exe",
                r"C:\Apps\..\evil.exe",
                r"\\server\share\app.exe",
            ] {
                let s_z = to_wide_z(bad_str);
                let raw = build_raw_fault_info(pid, 1, tid, 0, s_z.as_ptr() as u64, 0, 0, 0, 0);
                assert_eq!(ReportFaultToQueue(raw.as_ptr().cast()), FRRV_ERR_NO_DW);
                assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);
            }

            // Foreign PID rejected with ERROR_ACCESS_DENIED.
            let foreign = build_raw_fault_info(
                pid.wrapping_add(1),
                1,
                tid,
                0,
                exe_z.as_ptr() as u64,
                0,
                0,
                0,
                0,
            );
            assert_eq!(ReportFaultToQueue(foreign.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_ACCESS_DENIED);

            // Bogus non-zero TID rejected with ERROR_INVALID_PARAMETER.
            let bad_tid =
                build_raw_fault_info(pid, 1, 0xDEAD_BEEF, 0, exe_z.as_ptr() as u64, 0, 0, 0, 0);
            assert_eq!(ReportFaultToQueue(bad_tid.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            // Unmapped EXCEPTION_POINTERS rejected cleanly.
            let bad_pep =
                build_raw_fault_info(pid, 1, tid, 0, exe_z.as_ptr() as u64, 0x1000, 0, 0, 0);
            assert_eq!(ReportFaultToQueue(bad_pep.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            let ok_raw = build_raw_fault_info(pid, 1, tid, 0, exe_z.as_ptr() as u64, 0, 0, 0, 0);

            // Policy MaxUserQueueSize = 0 disables queueing.
            set_reg_dword(KEY_ER_POLICIES, "MaxUserQueueSize", 0);
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert!(list_key_entries(KEY_USER_FAULTS).is_empty());
            del_reg_value(KEY_ER_POLICIES, "MaxUserQueueSize");

            // Corrupt policy MaxUserQueueSize type fails closed with ERROR_INVALID_DATA.
            set_reg_raw(
                KEY_ER_POLICIES,
                "MaxUserQueueSize",
                REG_SZ,
                &wide_z_bytes("5"),
            );
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_DATA);
            assert!(list_key_entries(KEY_USER_FAULTS).is_empty());
            del_reg_value(KEY_ER_POLICIES, "MaxUserQueueSize");

            // DoReport = 0 disables queueing.
            set_reg_dword(KEY_ER_POLICIES, "DoReport", 0);
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert!(list_key_entries(KEY_USER_FAULTS).is_empty());
            del_reg_value(KEY_ER_POLICIES, "DoReport");

            // ExclusionList disables queueing for matching exe basename.
            set_reg_dword(EXCLUSION_LIST, "sample460.exe", 1);
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert!(list_key_entries(KEY_USER_FAULTS).is_empty());
            del_reg_value(EXCLUSION_LIST, "sample460.exe");

            // Setup active gates queueing; corrupt setup value fails closed.
            set_reg_dword(KEY_SYSTEM_SETUP, "SystemSetupInProgress", 1);
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert!(list_key_entries(KEY_USER_FAULTS).is_empty());
            set_reg_raw(
                KEY_SYSTEM_SETUP,
                "SystemSetupInProgress",
                REG_SZ,
                &wide_z_bytes("0"),
            );
            assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
            assert_eq!(last_err_or(0), ERROR_INVALID_DATA);
            del_reg_value(KEY_SYSTEM_SETUP, "SystemSetupInProgress");

            // Same-thread reentrancy is rejected with ERROR_BUSY without deadlocking.
            {
                let _active = ReentrancyGuard::enter().unwrap();
                assert_eq!(ReportFaultToQueue(ok_raw.as_ptr().cast()), FRRV_ERR_NO_DW);
                assert_eq!(last_err_or(0), ERROR_BUSY);
                assert_eq!(
                    ReportEREvent(
                        EET_KERNEL_FAULT,
                        to_wide_z(r"C:\Windows\Minidump\reenter.dmp").as_ptr(),
                        ptr::null()
                    ),
                    FRRV_ERR
                );
                assert_eq!(last_err_or(0), ERROR_BUSY);
            }
        }
    }

    #[test]
    fn report_fault_to_queue_preserves_unowned_hdmp_replaced_aliased_and_rollback_files() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_owned_dumps_for_test();
        unsafe {
            let _hive = IsolatedHklm::new();
            let mount = crate::path::tests::temp_mount(r"C:\Windows\PCHealth");
            let victim_mount = crate::path::tests::temp_mount(r"Q:\");
            set_reg_dword(KEY_ER_BASE, "MaxUserQueueSize", 2);

            let pid = GetCurrentProcessId();
            let tid = GetCurrentThreadId();
            let exe_path = r"Q:\crash460.exe";
            let mut raw_exe = vec![0xAAu8];
            for u in to_wide_z(exe_path) {
                raw_exe.extend_from_slice(&u.to_le_bytes());
            }

            let mut er: ExceptionRecord = std::mem::zeroed();
            er.code = 0xC000_0005;
            er.address = 0x0000_0001_4000_1234usize as *mut c_void;
            let ctx = Context::zeroed();
            let ep = [
                &er as *const ExceptionRecord as u64,
                &ctx as *const Context as u64,
            ];
            let fri = build_raw_fault_info(
                pid,
                1,
                tid,
                0x0000_0001_4000_1234,
                raw_exe.as_ptr().add(1) as u64,
                ep.as_ptr() as u64,
                0xC000_0005,
                0x1122_3344_5566_7788,
                7,
            );
            let mut unaligned_fri = vec![0x55u8; FAULT_REP_INFO_SIZE + 1];
            unaligned_fri[1..].copy_from_slice(&fri);

            // 1. Produce two genuine owned dumps.
            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            let initial = list_key_entries(KEY_USER_FAULTS);
            assert_eq!(initial.len(), 2);

            let (owned_evict_win, _, mut owned_evict_entry) = initial[0].clone();
            let (owned_replace_win, _, mut owned_replace_entry) = initial[1].clone();
            let dumps_host = mount.root.join("ErrorRep").join("UserDumps");
            let owned_evict_leaf = owned_evict_win.rsplit('\\').next().unwrap().to_owned();
            let owned_replace_leaf = owned_replace_win.rsplit('\\').next().unwrap().to_owned();
            let owned_evict_host = dumps_host.join(&owned_evict_leaf);
            let owned_replace_host = dumps_host.join(&owned_replace_leaf);
            assert!(owned_evict_host.is_file());
            assert!(owned_replace_host.is_file());

            // Plant a sibling `.hdmp` beside `owned_evict_host` — must NEVER be deleted!
            let hdmp_leaf = format!("{}hdmp", &owned_evict_leaf[..owned_evict_leaf.len() - 4]);
            let hdmp_host = dumps_host.join(&hdmp_leaf);
            std::fs::write(&hdmp_host, b"KEEP_HDMP").unwrap();

            // Replace `owned_replace_host` with a different inode (even identical bytes!).
            let orig_bytes = std::fs::read(&owned_replace_host).unwrap();
            let moved_away = victim_mount.root.join("moved_orig.mdmp");
            std::fs::rename(&owned_replace_host, &moved_away).unwrap();
            std::fs::write(&owned_replace_host, &orig_bytes).unwrap();

            // Plant unrelated victim outside UserDumps + unowned file inside UserDumps
            // + oversized corrupt registry value (> 4096 bytes).
            let outside_host = victim_mount.root.join("important.txt");
            std::fs::write(&outside_host, b"DO_NOT_DELETE_OUTSIDE").unwrap();
            let unowned_in_dumps_host = dumps_host.join("unowned_keep.mdmp");
            std::fs::write(&unowned_in_dumps_host, b"DO_NOT_DELETE_UNOWNED").unwrap();

            // Make owned_evict (year 2020) and owned_replace (year 2021) oldest so both
            // are selected for eviction alongside corrupt & unowned entries.
            owned_evict_entry[0x34..0x36].copy_from_slice(&2020u16.to_le_bytes());
            owned_replace_entry[0x34..0x36].copy_from_slice(&2021u16.to_le_bytes());
            let mut unowned_entry = owned_evict_entry.clone();
            unowned_entry[0x34..0x36].copy_from_slice(&2019u16.to_le_bytes());

            set_reg_raw(
                KEY_USER_FAULTS,
                &owned_evict_win,
                REG_BINARY,
                &owned_evict_entry,
            );
            set_reg_raw(
                KEY_USER_FAULTS,
                &owned_replace_win,
                REG_BINARY,
                &owned_replace_entry,
            );
            set_reg_raw(
                KEY_USER_FAULTS,
                r"Q:\important.txt",
                REG_BINARY,
                b"corrupt!",
            );
            set_reg_raw(
                KEY_USER_FAULTS,
                r"C:\Windows\PCHealth\ErrorRep\UserDumps\unowned_keep.mdmp",
                REG_BINARY,
                &unowned_entry,
            );
            let huge_corrupt = vec![0xABu8; MAX_QUEUE_ENTRY_BYTES + 2048];
            set_reg_raw(
                KEY_USER_FAULTS,
                r"Q:\oversized_corrupt.mdmp",
                REG_BINARY,
                &huge_corrupt,
            );

            // Queue two fresh faults with MaxUserQueueSize = 2 so that corrupt,
            // unowned (2019), owned_evict (2020), AND owned_replace (2021) are
            // ALL selected for eviction.
            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );

            // Registry queue stays strictly bounded (exact cap = 2).
            let after = list_key_entries(KEY_USER_FAULTS);
            assert_eq!(after.len(), 2);
            assert!(!after
                .iter()
                .any(|(n, _, _)| n.eq_ignore_ascii_case(&owned_evict_win)));
            assert!(!after
                .iter()
                .any(|(n, _, _)| n.eq_ignore_ascii_case(&owned_replace_win)));
            assert!(!after
                .iter()
                .any(|(n, _, _)| n.eq_ignore_ascii_case(r"Q:\important.txt")));
            assert!(!after
                .iter()
                .any(|(n, _, _)| n.eq_ignore_ascii_case(r"Q:\oversized_corrupt.mdmp")));
            assert!(!after.iter().any(|(n, _, _)| {
                n.eq_ignore_ascii_case(r"C:\Windows\PCHealth\ErrorRep\UserDumps\unowned_keep.mdmp")
            }));

            // Untouched owned dump WAS evicted; sibling .hdmp, replaced dump,
            // outside victim, and unowned UserDumps file MUST ALL BE PRESERVED!
            assert!(!owned_evict_host.exists());
            assert_eq!(std::fs::read(&hdmp_host).unwrap(), b"KEEP_HDMP");
            assert_eq!(std::fs::read(&owned_replace_host).unwrap(), orig_bytes);
            assert_eq!(
                std::fs::read(&outside_host).unwrap(),
                b"DO_NOT_DELETE_OUTSIDE"
            );
            assert_eq!(
                std::fs::read(&unowned_in_dumps_host).unwrap(),
                b"DO_NOT_DELETE_UNOWNED"
            );

            // 2. Hardlinked (`nlink > 1`) and symlink-swapped owned dumps must NOT be deleted.
            set_reg_dword(KEY_ER_BASE, "MaxUserQueueSize", 1);
            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            let cur = list_key_entries(KEY_USER_FAULTS);
            assert_eq!(cur.len(), 1);
            let hardlink_win = cur[0].0.clone();
            let hardlink_leaf = hardlink_win.rsplit('\\').next().unwrap();
            let hardlink_host = dumps_host.join(hardlink_leaf);
            let alias_host = victim_mount.root.join("hard_alias.mdmp");
            std::fs::hard_link(&hardlink_host, &alias_host).unwrap();

            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            // Hardlinked owned dump MUST be preserved!
            assert!(hardlink_host.is_file());
            assert!(alias_host.is_file());

            // Now swap the latest owned dump with a symlink to `outside_host`.
            let cur2 = list_key_entries(KEY_USER_FAULTS);
            assert_eq!(cur2.len(), 1);
            let sym_win = cur2[0].0.clone();
            let sym_leaf = sym_win.rsplit('\\').next().unwrap();
            let sym_host = dumps_host.join(sym_leaf);
            std::fs::remove_file(&sym_host).unwrap();
            symlink(&outside_host, &sym_host).unwrap();

            assert_eq!(
                ReportFaultToQueue(unaligned_fri.as_ptr().add(1).cast()),
                FRRV_OK_QUEUED
            );
            // Symlink and its target MUST BOTH be preserved!
            assert!(sym_host
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(
                std::fs::read(&outside_host).unwrap(),
                b"DO_NOT_DELETE_OUTSIDE"
            );

            // 3. Replacement-safe rollback: if a newly created pinned dump is
            //    replaced before rollback drops, the replacement is preserved.
            let dumps_dir = open_verified_user_dumps_dir().unwrap();
            let mut st = SYSTEMTIME {
                wYear: 2026,
                wMonth: 1,
                wDayOfWeek: 0,
                wDay: 2,
                wHour: 3,
                wMinute: 4,
                wSecond: 5,
                wMilliseconds: 0,
            };
            GetSystemTime(&mut st);
            let (rb_win, rb_leaf, mut rb_create_guard, rb_h) =
                create_pinned_dump_file(&dumps_dir, "rollback460.exe", &st).unwrap();
            let _ = CloseHandle(rb_h);
            let rb_host = dumps_host.join(&rb_leaf);
            std::fs::write(&rb_host, vec![0x4Du8; 64]).unwrap();
            let (rb_slot_guard, _) =
                verify_and_pin_created_dump(&dumps_dir, &rb_win, &rb_leaf, &mut rb_create_guard)
                    .unwrap();
            drop(rb_create_guard);
            // Replace the file at `rb_host` with an unrelated file before Slot rollback runs.
            let rb_old = victim_mount.root.join("rb_old.mdmp");
            std::fs::rename(&rb_host, &rb_old).unwrap();
            std::fs::write(&rb_host, b"REPLACEMENT_MUST_SURVIVE").unwrap();
            drop(rb_slot_guard);
            assert_eq!(
                std::fs::read(&rb_host).unwrap(),
                b"REPLACEMENT_MUST_SURVIVE"
            );

            // A short dump never transfers to Slot. Its original descriptor
            // must still protect rollback, including after a path replacement.
            let (short, leaf, mut guard, h) =
                create_pinned_dump_file(&dumps_dir, "short460.exe", &st).unwrap();
            assert_ne!(CloseHandle(h), FALSE);
            assert!(verify_and_pin_created_dump(&dumps_dir, &short, &leaf, &mut guard).is_err());
            drop(guard);
            assert!(!dumps_host.join(leaf).try_exists().unwrap());

            let (rb2_win, rb2_leaf, mut rb2_create_guard, rb2_h) =
                create_pinned_dump_file(&dumps_dir, "rollback460b.exe", &st).unwrap();
            let _ = CloseHandle(rb2_h);
            let rb2_host = dumps_host.join(&rb2_leaf);
            std::fs::write(&rb2_host, [0x4d; 64]).unwrap();
            let rb2_old = victim_mount.root.join("rb2_old.mdmp");
            std::fs::rename(&rb2_host, &rb2_old).unwrap();
            std::fs::write(&rb2_host, b"CREATE_REPLACEMENT_SURVIVES").unwrap();
            assert!(verify_and_pin_created_dump(
                &dumps_dir,
                &rb2_win,
                &rb2_leaf,
                &mut rb2_create_guard
            )
            .is_err());
            drop(rb2_create_guard);
            assert_eq!(
                std::fs::read(&rb2_host).unwrap(),
                b"CREATE_REPLACEMENT_SURVIVES"
            );
        }
    }

    #[test]
    fn report_fault_to_queue_rejects_bad_mounts_avoids_arbitrary_reads_and_sanitizes_heap_addrs() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_owned_dumps_for_test();
        unsafe {
            let _hive = IsolatedHklm::new();
            let mount = crate::path::tests::temp_mount(r"C:\Windows\PCHealth");
            let app_mount = crate::path::tests::temp_mount(r"Q:\");

            // 1. Symlinked UserDumps directory MUST be rejected.
            let escape_dir = app_mount.root.join("escape_dumps");
            std::fs::create_dir(&escape_dir).unwrap();
            std::fs::create_dir_all(mount.root.join("ErrorRep")).unwrap();
            let sym_dumps = mount.root.join("ErrorRep").join("UserDumps");
            symlink(&escape_dir, &sym_dumps).unwrap();

            let pid = GetCurrentProcessId();
            let tid = GetCurrentThreadId();
            let exe_z = to_wide_z(r"Q:\unread460.exe");
            let fri_basic = build_raw_fault_info(pid, 1, tid, 0, exe_z.as_ptr() as u64, 0, 0, 0, 0);
            assert_eq!(
                ReportFaultToQueue(fri_basic.as_ptr().cast()),
                FRRV_ERR_NO_DW
            );
            assert_eq!(last_err_or(0), ERROR_ACCESS_DENIED);
            assert!(std::fs::read_dir(&escape_dir).unwrap().next().is_none());

            // Remove symlink so normal directory creation works below.
            std::fs::remove_file(&sym_dumps).unwrap();

            // 2. Removable mount is rejected by fixed-mount verification.
            let rem = crate::path::tests::temp_mount(r"R:\");
            crate::path::add_mount_spec(&format!("removable:R:\\={}", rem.root.display())).unwrap();
            assert!(open_verified_fixed_guest_dir(
                r"R:\Windows\PCHealth\ErrorRep\UserDumps",
                &[r"R:\Windows\PCHealth", r"R:\Windows\PCHealth\ErrorRep"]
            )
            .is_none());
            drop(rem);

            // 3. Synthetic PE on disk MUST NOT be arbitrarily read when not loaded as a guest module.
            let mut pe = vec![0u8; 512];
            pe[0..2].copy_from_slice(b"MZ");
            pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            pe[0x80..0x84].copy_from_slice(b"PE\0\0");
            pe[0x88..0x8C].copy_from_slice(&0x5EED_CAFEu32.to_le_bytes());
            std::fs::write(app_mount.root.join("unread460.exe"), &pe).unwrap();
            // In-memory helper works directly on mapped PE bytes:
            assert_eq!(
                read_pe_timestamp_from_memory(pe.as_ptr() as u64, pe.len()),
                0x5EED_CAFE
            );

            // 4. Runtime heap addresses in CONTEXT / EXCEPTION_RECORD must NOT leak into MDMP,
            //    and an adopted host test thread stack is not treated as a guest stack when no
            //    main guest executable is loaded (even if a DLL-only mock loader is installed).
            let stack_probe = 0x1234_5678u64;
            assert!(!is_in_guest_thread_stack(
                tid,
                &stack_probe as *const u64 as u64
            ));
            let mut heap_secret = Box::new([0u8; 4096]);
            let sentinel = b"RUNTIME_HEAP_SECRET_460!";
            heap_secret[..sentinel.len()].copy_from_slice(sentinel);
            let heap_addr = heap_secret.as_ptr() as u64;

            let mut er: ExceptionRecord = std::mem::zeroed();
            er.code = 0xC000_0005;
            er.record = heap_addr as usize as *mut ExceptionRecord;
            er.address = heap_addr as usize as *mut c_void;
            let mut ctx = Context::zeroed();
            ctx.gpr[RSP] = heap_addr;
            ctx.rip = heap_addr;
            ctx.gpr[0] = heap_addr;
            let ep = [
                &er as *const ExceptionRecord as u64,
                &ctx as *const Context as u64,
            ];
            let fri_heap = build_raw_fault_info(
                pid,
                1,
                tid,
                heap_addr,
                exe_z.as_ptr() as u64,
                ep.as_ptr() as u64,
                0xC000_0005,
                0x1234,
                0,
            );
            assert_eq!(ReportFaultToQueue(fri_heap.as_ptr().cast()), FRRV_OK_QUEUED);

            let entries = list_key_entries(KEY_USER_FAULTS);
            assert_eq!(entries.len(), 1);
            let (dump_path, _, entry_data) = &entries[0];
            // Unloaded disk PE was NOT read; host heap fault_addr was NOT stored.
            assert_eq!(read_u32_le(entry_data, 0x58), 0);
            assert_eq!(read_u64_le(entry_data, 0x18), 0);

            let leaf = dump_path.rsplit('\\').next().unwrap();
            let mdmp =
                std::fs::read(mount.root.join("ErrorRep").join("UserDumps").join(leaf)).unwrap();
            let mem_ranges = mdmp_memory_list_ranges(&mdmp);
            assert!(
                mem_ranges.is_empty(),
                "queued faults only store the captured context"
            );
            assert!(
                !mem_ranges.iter().any(|&(start, len)| {
                    heap_addr >= start && heap_addr < start.saturating_add(len as u64)
                }),
                "runtime heap address must not appear in MDMP MemoryListStream"
            );
            assert!(
                !mdmp.windows(sentinel.len()).any(|w| w == sentinel),
                "runtime heap bytes must not be dumped into MDMP"
            );
            assert!(
                !mdmp
                    .windows(8)
                    .any(|w| w == heap_addr.to_le_bytes().as_slice()),
                "runtime heap pointer must not appear in MDMP"
            );
        }
    }

    #[test]
    fn denied_run_publication_does_not_evict_existing_reports() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _hive = IsolatedHklm::new();
            set_reg_raw(KEY_KERNEL_FAULTS, "older", REG_BINARY, &1u64.to_le_bytes());
            let queue = open_or_create_hklm_key(KEY_KERNEL_FAULTS, KEY_ALL_LOCAL).unwrap();
            let run = open_or_create_hklm_key(KEY_RUN, 1 /* KEY_QUERY_VALUE */).unwrap();
            let result = publish_registry_queue_entry(
                queue.0,
                ("new", REG_BINARY, 2u64.to_le_bytes().to_vec()),
                run.0,
                (
                    RUN_VAL_KERNEL_FAULT_CHECK,
                    REG_EXPAND_SZ,
                    wide_z_bytes(RUN_CMD_KERNEL_FAULT_CHECK),
                ),
                1,
                |_, data| Some(read_u64_le(data, 0)),
            );
            assert_eq!(result, Err(ERROR_ACCESS_DENIED));
            assert_eq!(
                list_key_entries(KEY_KERNEL_FAULTS),
                vec![("older".to_owned(), REG_BINARY, 1u64.to_le_bytes().to_vec())]
            );
            assert!(list_key_entries(KEY_RUN).is_empty());
        }
    }

    #[test]
    fn report_er_event_queues_bounded_validates_policy_setup_and_corrupt_registry() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _hive = IsolatedHklm::new();
            let victim_mount = crate::path::tests::temp_mount(r"Q:\");

            // Invalid eet and missing arguments.
            assert_eq!(ReportEREvent(3, ptr::null(), ptr::null()), FRRV_ERR);
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEREvent(EET_KERNEL_FAULT, ptr::null(), ptr::null()),
                FRRV_ERR
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEREvent(EET_KERNEL_FAULT, to_wide_z("").as_ptr(), ptr::null()),
                FRRV_ERR
            );
            assert_eq!(
                ReportEREvent(EET_USE_EVENT_INFO, ptr::null(), ptr::null()),
                FRRV_ERR
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            // eetUseEventInfo validates required string pointers and cbSize.
            let ev_name = to_wide_z("Ev460");
            let ev_title = to_wide_z("Title460");
            let ev_stage2 = to_wide_z("/stage2/test");
            let mut ei = [0u8; EVENT_INFO_FULL_SIZE];
            ei[0x00..0x04].copy_from_slice(&(EVENT_INFO_FULL_SIZE as u32).to_le_bytes());
            ei[0x08..0x10].copy_from_slice(&(ev_name.as_ptr() as u64).to_le_bytes());
            ei[0x20..0x28].copy_from_slice(&(ev_title.as_ptr() as u64).to_le_bytes());
            ei[0x30..0x38].copy_from_slice(&(ev_stage2.as_ptr() as u64).to_le_bytes());
            assert_eq!(
                ReportEREvent(EET_USE_EVENT_INFO, ptr::null(), ei.as_ptr().cast()),
                FRRV_ERR_NO_DW
            );

            // During setup, eetUseEventInfo returns FRRV_ERR.
            set_reg_dword(KEY_SYSTEM_SETUP, "SystemSetupInProgress", 1);
            assert_eq!(
                ReportEREvent(EET_USE_EVENT_INFO, ptr::null(), ei.as_ptr().cast()),
                FRRV_ERR
            );
            del_reg_value(KEY_SYSTEM_SETUP, "SystemSetupInProgress");

            // Wrong cbSize or unmapped string returns FRRV_ERR.
            ei[0x00..0x04].copy_from_slice(&0x10u32.to_le_bytes());
            assert_eq!(
                ReportEREvent(EET_USE_EVENT_INFO, ptr::null(), ei.as_ptr().cast()),
                FRRV_ERR
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_PARAMETER);

            // Positive kernel fault queue with 1-byte misaligned UTF-16 dump path.
            let kdump = r"C:\Windows\Minidump\Mini460.dmp";
            let mut raw_k = vec![0xBBu8];
            for u in to_wide_z(kdump) {
                raw_k.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                ReportEREvent(EET_KERNEL_FAULT, raw_k.as_ptr().add(1).cast(), ptr::null()),
                FRRV_OK
            );
            let (kt, kb) = read_reg_value_raw(KEY_KERNEL_FAULTS, kdump).unwrap();
            assert_eq!(kt, REG_BINARY);
            assert_eq!(kb.len(), 8);
            assert_ne!(read_u64_le(&kb, 0), 0);
            let (krt, krb) = read_reg_value_raw(KEY_RUN, RUN_VAL_KERNEL_FAULT_CHECK).unwrap();
            assert_eq!(krt, REG_EXPAND_SZ);
            assert_eq!(krb, wide_z_bytes(RUN_CMD_KERNEL_FAULT_CHECK));

            // Positive shutdown event queue.
            let sdump = r"C:\Windows\PCHealth\ErrorRep\QSignoff\shutdown460.dat";
            assert_eq!(
                ReportEREvent(EET_SHUTDOWN, to_wide_z(sdump).as_ptr(), ptr::null()),
                FRRV_OK
            );
            let (st_ty, st_b) = read_reg_value_raw(KEY_SHUTDOWN_EVENTS, sdump).unwrap();
            assert_eq!(st_ty, REG_BINARY);
            assert_eq!(st_b.len(), 8);
            let (srt, srb) = read_reg_value_raw(KEY_RUN, RUN_VAL_SHUTDOWN_EVENT_CHECK).unwrap();
            assert_eq!(srt, REG_EXPAND_SZ);
            assert_eq!(srb, wide_z_bytes(RUN_CMD_SHUTDOWN_EVENT_CHECK));

            // Policy gating: DoReport=0 and IncludeKernelFaults=0 refuse without queueing.
            set_reg_dword(KEY_ER_POLICIES, "DoReport", 0);
            let disabled_dump = r"C:\Windows\Minidump\Disabled460.dmp";
            assert_eq!(
                ReportEREvent(
                    EET_KERNEL_FAULT,
                    to_wide_z(disabled_dump).as_ptr(),
                    ptr::null()
                ),
                FRRV_ERR_NO_DW
            );
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, disabled_dump).is_none());
            del_reg_value(KEY_ER_POLICIES, "DoReport");

            set_reg_dword(KEY_ER_POLICIES, "IncludeKernelFaults", 0);
            assert_eq!(
                ReportEREvent(
                    EET_KERNEL_FAULT,
                    to_wide_z(disabled_dump).as_ptr(),
                    ptr::null()
                ),
                FRRV_ERR_NO_DW
            );
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, disabled_dump).is_none());
            del_reg_value(KEY_ER_POLICIES, "IncludeKernelFaults");

            // Headless ShowUI=0 && DoReport=1 takes DW path -> frrvErrNoDW outside setup,
            // and queues during active setup.
            set_reg_dword(KEY_ER_POLICIES, "ShowUI", 0);
            set_reg_dword(KEY_ER_POLICIES, "DoReport", 1);
            let headless_dump = r"C:\Windows\Minidump\Headless460.dmp";
            assert_eq!(
                ReportEREvent(
                    EET_KERNEL_FAULT,
                    to_wide_z(headless_dump).as_ptr(),
                    ptr::null()
                ),
                FRRV_ERR_NO_DW
            );
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, headless_dump).is_none());

            set_reg_dword(KEY_SYSTEM_SETUP, "SystemSetupInProgress", 1);
            assert_eq!(
                ReportEREvent(
                    EET_KERNEL_FAULT,
                    to_wide_z(headless_dump).as_ptr(),
                    ptr::null()
                ),
                FRRV_OK
            );
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, headless_dump).is_some());

            // Corrupt SystemSetupInProgress type fails closed with ERROR_INVALID_DATA.
            set_reg_raw(
                KEY_SYSTEM_SETUP,
                "SystemSetupInProgress",
                REG_SZ,
                &wide_z_bytes("0"),
            );
            assert_eq!(
                ReportEREvent(
                    EET_KERNEL_FAULT,
                    to_wide_z(r"C:\Windows\Minidump\CorruptSetup.dmp").as_ptr(),
                    ptr::null()
                ),
                FRRV_ERR
            );
            assert_eq!(last_err_or(0), ERROR_INVALID_DATA);
            del_reg_value(KEY_SYSTEM_SETUP, "SystemSetupInProgress");
            del_reg_value(KEY_ER_POLICIES, "ShowUI");
            del_reg_value(KEY_ER_POLICIES, "DoReport");

            // Bounded KernelFaults queue + zero disk deletion on registry eviction.
            let untouched_host = victim_mount.root.join("kf_victim.dmp");
            std::fs::write(&untouched_host, b"KF_UNTOUCHED").unwrap();
            set_reg_raw(KEY_KERNEL_FAULTS, r"Q:\kf_victim.dmp", REG_BINARY, b"bad!");
            for i in 0..MAX_ER_EVENT_QUEUE_SIZE {
                let name = format!(r"C:\Windows\Minidump\seed_{i:03}.dmp");
                let ft = (i as u64 + 1).to_le_bytes();
                set_reg_raw(KEY_KERNEL_FAULTS, &name, REG_BINARY, &ft);
            }
            let fresh_kf = r"C:\Windows\Minidump\fresh_bound460.dmp";
            assert_eq!(
                ReportEREvent(EET_KERNEL_FAULT, to_wide_z(fresh_kf).as_ptr(), ptr::null()),
                FRRV_OK
            );
            let kf_after = list_key_entries(KEY_KERNEL_FAULTS);
            assert!(kf_after.len() <= MAX_ER_EVENT_QUEUE_SIZE as usize);
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, fresh_kf).is_some());
            assert!(read_reg_value_raw(KEY_KERNEL_FAULTS, r"Q:\kf_victim.dmp").is_none());
            assert_eq!(std::fs::read(&untouched_host).unwrap(), b"KF_UNTOUCHED");
        }
    }

    #[test]
    fn validate_guest_main_executable_handles_dll_only_live_dead_and_inconsistent_loaders() {
        struct StubLoader {
            main_base: Option<usize>,
            main_path: Option<String>,
            main_live: bool,
            main_size: u32,
        }

        impl crate::LoaderOps for StubLoader {
            fn load_library(&self, _name: &str, _flags: u32) -> Result<usize, u32> {
                Err(ERROR_FILE_NOT_FOUND)
            }
            fn free_library(&self, _hmod: usize) -> bool {
                false
            }
            fn is_module_live(&self, base: usize) -> bool {
                self.main_live && self.main_base == Some(base)
            }
            fn get_module_handle(&self, name: Option<&str>) -> Option<usize> {
                if name.is_none() {
                    self.main_base
                } else {
                    None
                }
            }
            fn get_proc_address(
                &self,
                _hmod: usize,
                _name: crate::ProcName<'_>,
            ) -> Option<usize> {
                None
            }
            fn module_path(&self, hmod: Option<usize>) -> Option<String> {
                if hmod.is_none() || (self.main_base.is_some() && hmod == self.main_base) {
                    self.main_path.clone()
                } else {
                    None
                }
            }
            fn module_from_address(&self, _addr: usize) -> Option<usize> {
                None
            }
            fn module_image_info(&self, base: usize) -> Option<(u32, usize)> {
                (self.main_base == Some(base)).then_some((self.main_size, base))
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
                false
            }
            fn symbolize(&self, addr: usize) -> String {
                format!("0x{addr:x}")
            }
        }

        // Absent loader or DLL-only loader without a loaded main exe returns Ok(None).
        assert_eq!(
            validate_guest_main_executable_with(None, r"C:\Apps\game.exe"),
            Ok(None)
        );
        let dll_only = StubLoader {
            main_base: None,
            main_path: None,
            main_live: false,
            main_size: 0,
        };
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&dll_only as &dyn crate::LoaderOps),
                r"C:\Apps\game.exe"
            ),
            Ok(None)
        );

        // Inconsistent loader state (base without path or path without base) fails closed.
        let base_only = StubLoader {
            main_base: Some(0x1_4000_0000),
            main_path: None,
            main_live: true,
            main_size: 0x2000,
        };
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&base_only as &dyn crate::LoaderOps),
                r"C:\Apps\game.exe"
            ),
            Err(ERROR_INVALID_PARAMETER)
        );
        let path_only = StubLoader {
            main_base: None,
            main_path: Some(r"C:\Apps\game.exe".to_owned()),
            main_live: true,
            main_size: 0,
        };
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&path_only as &dyn crate::LoaderOps),
                r"C:\Apps\game.exe"
            ),
            Err(ERROR_INVALID_PARAMETER)
        );

        // Non-live main exe fails closed.
        let dead_main = StubLoader {
            main_base: Some(0x1_4000_0000),
            main_path: Some(r"C:\Apps\game.exe".to_owned()),
            main_live: false,
            main_size: 0x2000,
        };
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&dead_main as &dyn crate::LoaderOps),
                r"C:\Apps\game.exe"
            ),
            Err(ERROR_INVALID_PARAMETER)
        );

        // Live main exe enforces normalized case-insensitive path equality and rejects spoofing.
        let live_main = StubLoader {
            main_base: Some(0x1_4000_0000),
            main_path: Some(r"C:\Apps\Game.exe".to_owned()),
            main_live: true,
            main_size: 0x4000,
        };
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&live_main as &dyn crate::LoaderOps),
                r"c:\apps\game.exe"
            ),
            Ok(Some((0x1_4000_0000, 0x4000)))
        );
        assert_eq!(
            validate_guest_main_executable_with(
                Some(&live_main as &dyn crate::LoaderOps),
                r"C:\Apps\other.exe"
            ),
            Err(ERROR_INVALID_PARAMETER)
        );
    }
}
