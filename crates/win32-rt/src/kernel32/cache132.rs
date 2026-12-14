//! Retail-verified guest-local `kernel32.dll` / `kernelbase.dll` AppCompat
//! cache lifecycle, persistence, temp-directory bypass, custom-SDB exclusion,
//! and console last-event exports replacing Wine 12 `db/wine12_exports.tsv`
//! stub rows:
//! - `BaseInitAppcompatCacheSupport` (`kernel32.dll`, `kernelbase.dll`)
//! - `BaseCleanupAppcompatCacheSupport` (`kernel32.dll`, `kernelbase.dll`)
//! - `BaseInitAppcompatCache` (`kernel32.dll`)
//! - `BaseCleanupAppcompatCache` (`kernel32.dll`)
//! - `SetLastConsoleEventActive` (`kernel32.dll`, `kernelbase.dll`)
//!
//! # Static factual ABI & behavioral evidence
//! Verified read-only via PE export tables, CodeView RSDS GUID/age matching,
//! PDB `S_PUB32` symbols, and `xcrun llvm-objdump -d --x86-asm-syntax=intel`
//! against Microsoft retail binaries in isolated scratch storage (never loaded
//! or executed):
//!
//! 1. **Windows 7 SP1 x64 `kernel32.dll` `6.1.7601.17514`**
//!    (MSDL key `4CE7C78B11f000`, ImageBase `0x78d20000`, SHA-256
//!    `182351570856cd6eedd9df7e2fb8ab76bd4d8fc70be11ad5de6484cfd70c21c6`) with
//!    matching **`kernel32.pdb`** (`7FBE5C47FC104C35925D71D76A8D46602`, SHA-256
//!    `0b5e4cb603e510c3ae70223777ebe3d19519675b1509225da3ae76504ea591e4`):
//!    - `BaseInitAppcompatCacheSupport` (ord `#39`, RVA `0x6fa10`):
//!      `BOOL WINAPI BaseInitAppcompatCacheSupport(VOID)`.
//!      Calls `BasepShimCacheInitTempDirs` (RVA `0x6f8b0`) to snapshot
//!      `%SystemRoot%\TEMP` (`GetWindowsDirectoryW` + `\TEMP`, avoiding double
//!      `\`) into `g_ustrWinTempDir` (`0x78e2b3a0`) and `%SystemDrive%\TEMP`
//!      (`SystemDrive` env var + `\TEMP`) into `g_ustrSysDriveTempDir`
//!      (`0x78e2b390`), returning `TRUE` (`1`).
//!    - `BaseCleanupAppcompatCacheSupport` (ord `#31`, RVA `0x48480`):
//!      `BOOL WINAPI BaseCleanupAppcompatCacheSupport(PVOID pUnknown)`.
//!      Frees both `g_ustrWinTempDir` (`0x78e2b3a0`) and `g_ustrSysDriveTempDir`
//!      (`0x78e2b390`) via `RtlFreeUnicodeString`, returning `TRUE` (`1`).
//!    - Consumers in `BaseCheckAppcompatCache` (ord `#28`, RVA `0x87230`):
//!      - `BasepShimCacheCheckBypass` (RVA `0x1fe80`): checks application path
//!        prefixes against `g_ustrWinTempDir` (`0x78e2b3a0`) and
//!        `g_ustrSysDriveTempDir` (`0x78e2b390`); a temp-dir match sets reason
//!        bit `0x10` (`0x78d4d4fb`) and returns bypass (`TRUE`), causing
//!        `BaseCheckAppcompatCache` (`0x78da72b9..0x78da72c8`) to return `FALSE`
//!        with `*pReason |= 0x12` (`0x10 | 0x02`) without evicting the cache
//!        entry.
//!      - `BasepCheckCacheExcludeCustom` (RVA `0x1e430`, called from
//!        `BasepShimCacheLookup` at `0x78d7b45f`): extracts the executable
//!        basename and checks `HKLM\Software\Microsoft\Windows NT\CurrentVersion\
//!        AppCompatFlags\Custom\<basename>`; if registered, evicts the entry and
//!        returns `FALSE` (`*pReason = 1`).
//!    - `SetLastConsoleEventActive` (ord `#1151`, RVA `0x54620`):
//!      `VOID WINAPI SetLastConsoleEventActive(VOID)`.
//!      Sets global `LastConsoleEventActive = 1` (`0x78e2b970`), read by
//!      `CtrlRoutine` (`0x78d746be`): when `CtrlRoutine` receives event `3`
//!      (`CTRL_LAST_CLOSE_EVENT`, with bit 31 stripped by `btr ebx, 0x1f` at
//!      `0x78d7466e`), registered `SetConsoleCtrlHandler` callbacks are skipped
//!      while `LastConsoleEventActive == 0` and dispatched once set to `1`.
//!
//! 2. **Windows Server 2003 SP2 x64 `kernel32.dll` `5.2.3790.3959`**
//!    (MSDL key `45D6CC41173000`, ImageBase `0x77d40000`, SHA-256
//!    `53c10170f30f12a24fdc117210bbc0d05b5ea3ba27e9af9149166cf5f85d8457`) with
//!    matching **`kernel32.pdb`** (`8600FA0E2CE1463C8CDD0CBC26A8D84C2`, SHA-256
//!    `07c9754f94ef8e72a3b336fb4581978ec3b55f7976468bab41032264f8eaafe2`):
//!    - Corroborates identical `BaseInitAppcompatCacheSupport` (ord `#24`, RVA
//!      `0x8320` -> `BasepShimCacheInitTempDirs` `0x8340`) and
//!      `BaseCleanupAppcompatCacheSupport` (ord `#21`, RVA `0x90fb0`), and
//!      `SetLastConsoleEventActive` (ord `#815`, RVA `0xa0860`).
//!
//! 3. **Windows XP SP3 `kernel32.dll` `5.1.2600.5512`**
//!    (MSDL key `4802A12Cf6000`, ImageBase `0x7c800000`, SHA-256
//!    `f4ce4ae026c4da40619ec7a846eb65747d84c5ed88a77c425f545fffd53f1973`) with
//!    matching **`kernel32.pdb`** (`34560E80F5C54175B208848EF863C5BD2`, SHA-256
//!    `be682f68b5d345831df9cebc12849e5ae2c80d2482ad32d415f93e07abbe1d69`):
//!    - `BaseInitAppcompatCache` (ord `#23`, RVA `0x1655d`):
//!      `BOOL WINAPI BaseInitAppcompatCache(VOID)`. Attaches the process client
//!      to initialized ShimCache support (`ShimCacheMutex`/`ShimSharedMemory`),
//!      failing (`FALSE`) when support has not been initialized, and refreshes
//!      temp-dir bypass prefixes (`BasepShimCacheInitTempDirs`, `0x1db29`) on
//!      attach.
//!    - `BaseCleanupAppcompatCache` (ord `#19`, RVA `0x6cde6`):
//!      `NTSTATUS WINAPI BaseCleanupAppcompatCache(VOID)` (0 args, leaves `0` in
//!      `eax` on both paths, compatible with `VOID` and `NTSTATUS` callers).
//!      Detaches the client view and clears both temp-dir bypass prefixes
//!      (`0x6ce27`, `0x6ce2e`) while leaving support intact for re-attachment.
//!    - `BaseInitAppcompatCacheSupport` (ord `#24`, RVA `0x2b375`) and
//!      `BaseCleanupAppcompatCacheSupport` (ord `#20`, RVA `0x6ce6a`):
//!      Reads (`BasepShimCacheRead` `0x2b53b`, validated via
//!      `BasepShimCacheCheckIntegrity` `0x16426`) and persists when
//!      `pUnknown != NULL` without dereferencing `pUnknown` (`0x6ce7c` ->
//!      `BasepShimCacheWrite` `0x6cbaf`) the `REG_BINARY` value
//!      `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\AppCompatibility\
//!      AppCompatCache` using magic `0xDEADBEEF`, `dwMaxEntries <= 96`,
//!      `dwNumEntries <= dwMaxEntries`, `[i32; dwMaxEntries]` LRU table, and
//!      `0x228`-byte entries (`[u16; 264]` path, `u64` last-write time, `u64`
//!      file size, `u64` last-update time; total `0x10 + 0x22c * dwMaxEntries`).
//!
//! 4. **Windows 10/11 x64 `kernelbase.dll`** (SHA-256
//!    `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`) and
//!    **`kernel32.dll`** (SHA-256
//!    `c81c6fb1fcb852c5f0c8660097362b41914d51eee512c4c284dbf7dbd4f729c3`):
//!    - Corroborates `BaseInitAppcompatCacheSupport` (`kernelbase` ord `#98` RVA
//!      `0x124950`, `kernel32` `#66`), `BaseCleanupAppcompatCacheSupport`
//!      (`kernelbase` ord `#89` RVA `0x1374a0` passing `ecx`, `kernel32` `#52`),
//!      and `SetLastConsoleEventActive` (`kernelbase` ord `#1638` RVA `0x157890`
//!      setting `0x180355d14` read by `CtrlRoutine` `0x1800d237c`, `kernel32`
//!      ord `#1392` forwarder).
//!
//! # Withheld remaining `kernel32.dll` Wine 12 exceptions (21 remain stubs)
//! - `SetMessageWaitingIndicator`: unconditionally calls
//!   `BaseSetLastNTError(STATUS_NOT_IMPLEMENTED)` and returns `FALSE` across
//!   Srv03 (`0x76df0`), Win7 (`0x4cd30`), and Win10/11 (`0x472e0`) — pure
//!   failure-only.
//! - `BaseProcessInitPostImport`: Srv03 (`0x193a0`) / XP (`0x174d3`) Terminal
//!   Server AppServer (`SuiteMask & 0x10`) `tsappcmp.dll` hook; otherwise a pure
//!   `xor eax, eax; ret` no-op; absent from Win7/Win10/11.
//! - `BaseAttachCompleteThunk`: NT 3.51–5.0 x86-only kernel debugger-attach
//!   register-convention thunk; removed in XP 5.1+ and never existed on x64.
//! - Absent from retail NT x64 (10): `ConsoleSubst`, `CreateKernelThread`,
//!   `GetProductName`, `HeapSetFlags`, `NotifyNLSUserCache`,
//!   `RegisterSysMsgHandler`, `SetDaylightFlag`, `_DebugOut`, `_DebugPrintf`,
//!   `dprintf`.
//! - Unsupported 16-bit NTVDM/WOW CSRSS RPCs (3): `GetNextVDMCommand`,
//!   `RegisterWowExec`, `VDMOperationStarted`.
//! - Unsupported console OS/2, EUDC, and `CONSOLE_GRAPHICS_BUFFER` RPCs (5):
//!   `InvalidateConsoleDIBits`, `RegisterConsoleOS2`, `SetConsoleCursor`,
//!   `SetConsoleLocalEUDC`, `SetConsoleOS2OemFormat`.
//!
//! All state stays strictly process-local inside the guest runtime and guest
//! registry; no host files, host environment, or host registry are modified.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::kernel32::appcompat_cache::{restore_persisted_entries, snapshot_live_entries};
use crate::kernel32::process::GetEnvironmentVariableW;
use crate::kernel32::sysinfo::GetWindowsDirectoryW;
use crate::ntdll::STATUS_SUCCESS;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, now_filetime, BOOL, FALSE, HANDLE, NTSTATUS, NULL, TRUE};

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_BINARY: u32 = 3;

const APPCOMPAT_CACHE_SUBKEY: &str =
    r"System\CurrentControlSet\Control\Session Manager\AppCompatibility";
const APPCOMPAT_CACHE_VALUE: &str = "AppCompatCache";
const CUSTOM_SDB_SUBKEY_PREFIX: &str =
    r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Custom";

/// Verified Windows XP SP3 ShimCache binary persistence format
/// (`k32_xp_x86.dll` `BasepShimCacheCheckIntegrity` `0x16426`,
/// `BasepShimCacheWrite` `0x6cbaf`, `BasepShimCacheRead` `0x2b53b`).
const SHIM_CACHE_XP_MAGIC: u32 = 0xDEAD_BEEF;
const SHIM_CACHE_XP_MAX_ENTRIES: usize = 96; // `0x60`
const SHIM_CACHE_XP_HEADER_BYTES: usize = 16; // `0x10`
const SHIM_CACHE_XP_PATH_WCHARS: usize = 264; // `MAX_PATH + 4`, `0x210` bytes
const SHIM_CACHE_XP_PATH_BYTES: usize = SHIM_CACHE_XP_PATH_WCHARS * 2;
const SHIM_CACHE_XP_ENTRY_BYTES: usize = 0x228; // 552 bytes
const SHIM_CACHE_XP_STRIDE_BYTES: usize = SHIM_CACHE_XP_ENTRY_BYTES + 4; // `0x22c`
const SHIM_CACHE_XP_MAX_BLOB_BYTES: usize =
    SHIM_CACHE_XP_HEADER_BYTES + SHIM_CACHE_XP_MAX_ENTRIES * SHIM_CACHE_XP_STRIDE_BYTES; // `0xD090`

const MAX_DIR_WCHARS: usize = 260;

#[derive(Default)]
struct AppcompatSupportState {
    support_active: bool,
    win_temp_dir: Option<String>,
    sysdrive_temp_dir: Option<String>,
}

fn support_state() -> &'static Mutex<AppcompatSupportState> {
    static STATE: OnceLock<Mutex<AppcompatSupportState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(AppcompatSupportState::default()))
}

static LAST_CONSOLE_EVENT_ACTIVE: AtomicBool = AtomicBool::new(false);

fn normalize_dos_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_end_matches('\0');
    if trimmed.is_empty() {
        return None;
    }
    let replaced = trimmed.replace('/', "\\");
    let b = replaced.as_bytes();
    let stripped = if b.len() >= 6
        && b[0] == b'\\'
        && b[1] == b'?'
        && b[2] == b'?'
        && b[3] == b'\\'
        && b[4].is_ascii_alphabetic()
        && b[5] == b':'
    {
        &replaced[4..]
    } else {
        &replaced
    };
    let clean = stripped.trim_end_matches('\\');
    if clean.is_empty() {
        return None;
    }
    Some(clean.to_ascii_uppercase())
}

fn build_temp_dir_prefix(base: &str) -> Option<String> {
    let norm = normalize_dos_path(base)?;
    Some(format!(r"{norm}\TEMP"))
}

fn path_matches_dir_prefix(candidate_upper: &str, prefix_upper: &str) -> bool {
    if candidate_upper.len() < prefix_upper.len() {
        return false;
    }
    if !candidate_upper.starts_with(prefix_upper) {
        return false;
    }
    candidate_upper.len() == prefix_upper.len()
        || candidate_upper.as_bytes()[prefix_upper.len()] == b'\\'
}

/// Captures `%SystemRoot%\TEMP` and `%SystemDrive%\TEMP` without holding any
/// internal mutex (matching retail `BasepShimCacheInitTempDirs`).
unsafe fn capture_temp_dir_prefixes() -> (Option<String>, Option<String>) {
    let mut win_buf = [0u16; MAX_DIR_WCHARS];
    let win_len = GetWindowsDirectoryW(win_buf.as_mut_ptr(), MAX_DIR_WCHARS as u32) as usize;
    let win_temp = if win_len > 0 && win_len < MAX_DIR_WCHARS {
        let dir = String::from_utf16_lossy(&win_buf[..win_len]);
        build_temp_dir_prefix(&dir)
    } else {
        None
    };

    let env_name = to_wide_z("SystemDrive");
    let mut drv_buf = [0u16; MAX_DIR_WCHARS];
    let drv_len = GetEnvironmentVariableW(
        env_name.as_ptr(),
        drv_buf.as_mut_ptr(),
        MAX_DIR_WCHARS as u32,
    ) as usize;
    let sysdrive_temp = if drv_len > 0 && drv_len < MAX_DIR_WCHARS {
        let drv = String::from_utf16_lossy(&drv_buf[..drv_len]);
        build_temp_dir_prefix(&drv)
    } else {
        None
    };

    (win_temp, sysdrive_temp)
}

fn format_nt_cache_path(display_path: &str) -> String {
    let replaced = display_path.replace('/', "\\");
    let b = replaced.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        format!(r"\??\{replaced}")
    } else {
        replaced
    }
}

/// Encodes up to 96 most-recent cache entries into the exact Windows XP SP3
/// `0xDEADBEEF` `AppCompatCache` binary format (`0xD090` bytes).
fn encode_xp_shim_cache(
    entries: &[(String, Option<(u64, u64)>)],
    update_filetime: u64,
) -> Vec<u8> {
    let max_entries = SHIM_CACHE_XP_MAX_ENTRIES;
    let mut blob = vec![0u8; SHIM_CACHE_XP_MAX_BLOB_BYTES];
    let entries_base = SHIM_CACHE_XP_HEADER_BYTES + max_entries * 4;

    // Collect valid entries in MRU -> LRU order (`entries` is oldest -> newest).
    let mut packed: Vec<(Vec<u16>, u64, u64)> = Vec::new();
    for (path, stamp) in entries.iter().rev() {
        if packed.len() >= max_entries {
            break;
        }
        let nt_path = format_nt_cache_path(path);
        let units: Vec<u16> = nt_path.encode_utf16().collect();
        if units.is_empty() || units.len() >= SHIM_CACHE_XP_PATH_WCHARS {
            continue;
        }
        let (mtime, size) = stamp.unwrap_or((0, 0));
        packed.push((units, mtime, size));
    }

    let num_entries = packed.len();
    blob[0..4].copy_from_slice(&SHIM_CACHE_XP_MAGIC.to_le_bytes());
    blob[4..8].copy_from_slice(&(max_entries as u32).to_le_bytes());
    blob[8..12].copy_from_slice(&(num_entries as u32).to_le_bytes());
    blob[12..16].copy_from_slice(&0u32.to_le_bytes());

    for slot in 0..max_entries {
        let lru_off = SHIM_CACHE_XP_HEADER_BYTES + slot * 4;
        let lru_val: i32 = if slot < num_entries { slot as i32 } else { -1 };
        blob[lru_off..lru_off + 4].copy_from_slice(&lru_val.to_le_bytes());
    }

    for (slot, (units, mtime, size)) in packed.into_iter().enumerate() {
        let off = entries_base + slot * SHIM_CACHE_XP_ENTRY_BYTES;
        for (i, u) in units.into_iter().enumerate() {
            let uoff = off + i * 2;
            blob[uoff..uoff + 2].copy_from_slice(&u.to_le_bytes());
        }
        // Remaining bytes in `[0..SHIM_CACHE_XP_PATH_BYTES]` are already 0 (NUL-terminated).
        blob[off + SHIM_CACHE_XP_PATH_BYTES..off + SHIM_CACHE_XP_PATH_BYTES + 8]
            .copy_from_slice(&mtime.to_le_bytes());
        blob[off + SHIM_CACHE_XP_PATH_BYTES + 8..off + SHIM_CACHE_XP_PATH_BYTES + 16]
            .copy_from_slice(&size.to_le_bytes());
        blob[off + SHIM_CACHE_XP_PATH_BYTES + 16..off + SHIM_CACHE_XP_PATH_BYTES + 24]
            .copy_from_slice(&update_filetime.to_le_bytes());
    }

    blob
}

/// Validates and decodes a Windows XP SP3 `0xDEADBEEF` `AppCompatCache` binary
/// blob (matching retail `BasepShimCacheCheckIntegrity` at `0x7c816426`),
/// returning entries in LRU -> MRU order ready for `restore_persisted_entries`.
fn decode_xp_shim_cache(blob: &[u8]) -> Option<Vec<(String, Option<(u64, u64)>)>> {
    if blob.len() < SHIM_CACHE_XP_HEADER_BYTES || blob.len() > SHIM_CACHE_XP_MAX_BLOB_BYTES {
        return None;
    }
    let magic = u32::from_le_bytes(blob[0..4].try_into().ok()?);
    if magic != SHIM_CACHE_XP_MAGIC {
        return None;
    }
    let max_entries = u32::from_le_bytes(blob[4..8].try_into().ok()?) as usize;
    let num_entries = u32::from_le_bytes(blob[8..12].try_into().ok()?) as usize;
    if max_entries == 0 || max_entries > SHIM_CACHE_XP_MAX_ENTRIES || num_entries > max_entries {
        return None;
    }
    let required = SHIM_CACHE_XP_HEADER_BYTES
        .checked_add(max_entries.checked_mul(SHIM_CACHE_XP_STRIDE_BYTES)?)?;
    if blob.len() < required {
        return None;
    }

    // Verify LRU index table integrity (exact match to XP's 96-bit bitmap check):
    // slots `0..num_entries` must hold unique indices in `0..max_entries`, and
    // slots `num_entries..max_entries` must hold negative sentinels.
    let mut seen = [false; SHIM_CACHE_XP_MAX_ENTRIES];
    let mut lru_order = Vec::with_capacity(num_entries);
    for slot in 0..max_entries {
        let lru_off = SHIM_CACHE_XP_HEADER_BYTES + slot * 4;
        let idx = i32::from_le_bytes(blob[lru_off..lru_off + 4].try_into().ok()?);
        if slot < num_entries {
            if idx < 0 || (idx as usize) >= max_entries {
                return None;
            }
            let uidx = idx as usize;
            if seen[uidx] {
                return None;
            }
            seen[uidx] = true;
            lru_order.push(uidx);
        } else if idx >= 0 {
            return None;
        }
    }

    let entries_base = SHIM_CACHE_XP_HEADER_BYTES + max_entries * 4;
    let mut decoded = Vec::with_capacity(num_entries);
    // Reverse so LRU is first and MRU (`lru_order[0]`) is pushed last.
    for uidx in lru_order.into_iter().rev() {
        let off = entries_base + uidx * SHIM_CACHE_XP_ENTRY_BYTES;
        let path_bytes = &blob[off..off + SHIM_CACHE_XP_PATH_BYTES];
        let mut units = Vec::new();
        for chunk in path_bytes.chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        if units.is_empty() {
            continue;
        }
        let path = String::from_utf16_lossy(&units);
        let mtime = u64::from_le_bytes(
            blob[off + SHIM_CACHE_XP_PATH_BYTES..off + SHIM_CACHE_XP_PATH_BYTES + 8]
                .try_into()
                .ok()?,
        );
        let size = u64::from_le_bytes(
            blob[off + SHIM_CACHE_XP_PATH_BYTES + 8..off + SHIM_CACHE_XP_PATH_BYTES + 16]
                .try_into()
                .ok()?,
        );
        let stamp = if mtime == 0 && size == 0 {
            None
        } else {
            Some((mtime, size))
        };
        decoded.push((path, stamp));
    }

    Some(decoded)
}

unsafe fn load_persisted_shim_cache() -> Option<Vec<(String, Option<(u64, u64)>)>> {
    let subkey = to_wide_z(APPCOMPAT_CACHE_SUBKEY);
    let mut key: HANDLE = NULL;
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) != err::ERROR_SUCCESS
    {
        return None;
    }

    let val_name = to_wide_z(APPCOMPAT_CACHE_VALUE);
    let mut ty = 0u32;
    let mut len = 0u32;
    let probe = RegQueryValueExW(
        key,
        val_name.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        std::ptr::null_mut(),
        &mut len,
    );
    if (probe != err::ERROR_SUCCESS && probe != err::ERROR_MORE_DATA)
        || ty != REG_BINARY
        || (len as usize) < SHIM_CACHE_XP_HEADER_BYTES
        || (len as usize) > SHIM_CACHE_XP_MAX_BLOB_BYTES
    {
        let _ = RegCloseKey(key);
        return None;
    }

    let mut buf = vec![0u8; len as usize];
    let mut actual = len;
    let rc = RegQueryValueExW(
        key,
        val_name.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut actual,
    );
    let _ = RegCloseKey(key);
    if rc != err::ERROR_SUCCESS || ty != REG_BINARY {
        return None;
    }
    let used = (actual as usize).min(buf.len());
    decode_xp_shim_cache(&buf[..used])
}

unsafe fn persist_shim_cache(entries: &[(String, Option<(u64, u64)>)]) -> bool {
    let subkey = to_wide_z(APPCOMPAT_CACHE_SUBKEY);
    let mut key: HANDLE = NULL;
    if RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_SET_VALUE,
        std::ptr::null_mut(),
        &mut key,
        std::ptr::null_mut(),
    ) != err::ERROR_SUCCESS
    {
        return false;
    }

    let blob = encode_xp_shim_cache(entries, now_filetime());
    let val_name = to_wide_z(APPCOMPAT_CACHE_VALUE);
    let status = RegSetValueExW(
        key,
        val_name.as_ptr(),
        0,
        REG_BINARY,
        blob.as_ptr(),
        blob.len() as u32,
    );
    let _ = RegCloseKey(key);
    status == err::ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Internal consumer hooks (called by `appcompat_cache.rs` and `file.rs`)
// ---------------------------------------------------------------------------

/// Returns `true` when `dos_path` lies inside an initialized AppCompat cache
/// bypass temp directory (`%SystemRoot%\TEMP` or `%SystemDrive%\TEMP`), as
/// populated by `BaseInitAppcompatCacheSupport` / `BaseInitAppcompatCache` and
/// cleared by `BaseCleanupAppcompatCacheSupport` / `BaseCleanupAppcompatCache`.
pub(crate) fn is_temp_dir_bypass(dos_path: &str) -> bool {
    let Some(candidate) = normalize_dos_path(dos_path) else {
        return false;
    };
    let st = support_state().lock().unwrap_or_else(|e| e.into_inner());
    st.win_temp_dir
        .as_deref()
        .is_some_and(|p| path_matches_dir_prefix(&candidate, p))
        || st
            .sysdrive_temp_dir
            .as_deref()
            .is_some_and(|p| path_matches_dir_prefix(&candidate, p))
}

/// Checks `HKLM\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\
/// Custom\<basename>` (matching retail Win7 `BasepCheckCacheExcludeCustom` at
/// `0x78d3e430`), returning `true` when a custom AppHelp SDB entry is registered
/// for the executable basename.
pub(crate) unsafe fn has_custom_sdb_exclusion(dos_path: &str) -> bool {
    let saved = teb::last_error();
    let trimmed = dos_path.trim_end_matches('\0');
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed);
    if base.is_empty() || base == "." || base == ".." || base.len() > MAX_DIR_WCHARS {
        return false;
    }

    let subkey = to_wide_z(&format!(r"{CUSTOM_SDB_SUBKEY_PREFIX}\{base}"));
    let mut key: HANDLE = NULL;
    let excluded = if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) == err::ERROR_SUCCESS
    {
        let mut name_buf = [0u16; 260];
        let mut name_cch = name_buf.len() as u32;
        let rc = RegEnumValueW(
            key,
            0,
            name_buf.as_mut_ptr(),
            &mut name_cch,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let _ = RegCloseKey(key);
        rc == err::ERROR_SUCCESS || rc == err::ERROR_MORE_DATA
    } else {
        false
    };

    teb::set_last_error(saved);
    excluded
}

/// Returns whether `SetLastConsoleEventActive` has enabled delivery of
/// `CTRL_LAST_CLOSE_EVENT` (`3`) in `CtrlRoutine`.
pub(crate) fn is_last_console_event_active() -> bool {
    LAST_CONSOLE_EVENT_ACTIVE.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// `BOOL WINAPI BaseInitAppcompatCacheSupport(VOID)`.
///
/// Snapshots `%SystemRoot%\TEMP` and `%SystemDrive%\TEMP` bypass prefixes
/// (`BasepShimCacheInitTempDirs`), marks local AppCompat cache support active,
/// and hydrates any integrity-validated persisted `AppCompatCache` binary blob
/// from guest `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\
/// AppCompatibility\AppCompatCache` into the live cache. Preserves `LastError`.
pub unsafe extern "win64" fn BaseInitAppcompatCacheSupport() -> BOOL {
    let saved = teb::last_error();
    let (win_temp, sysdrive_temp) = capture_temp_dir_prefixes();
    let persisted = load_persisted_shim_cache();

    {
        let mut st = support_state().lock().unwrap_or_else(|e| e.into_inner());
        st.support_active = true;
        st.win_temp_dir = win_temp;
        st.sysdrive_temp_dir = sysdrive_temp;
    }

    if let Some(entries) = persisted {
        if !entries.is_empty() {
            restore_persisted_entries(&entries);
        }
    }

    teb::set_last_error(saved);
    TRUE
}

/// `BOOL WINAPI BaseCleanupAppcompatCacheSupport(PVOID pUnknown)`.
///
/// When `p_save` is non-null (tested only as a boolean flag, never
/// dereferenced), snapshots live AppCompat cache entries and persists them to
/// guest `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\
/// AppCompatibility\AppCompatCache` in the verified `0xDEADBEEF` binary format.
/// Clears cached temp-dir bypass prefixes and deactivates cache support.
/// Preserves `LastError`.
pub unsafe extern "win64" fn BaseCleanupAppcompatCacheSupport(p_save: *mut c_void) -> BOOL {
    let saved = teb::last_error();
    let saved_ok = p_save.is_null() || persist_shim_cache(&snapshot_live_entries());

    {
        let mut st = support_state().lock().unwrap_or_else(|e| e.into_inner());
        st.win_temp_dir = None;
        st.sysdrive_temp_dir = None;
        st.support_active = false;
    }

    teb::set_last_error(saved);
    saved_ok as BOOL
}

/// `BOOL WINAPI BaseInitAppcompatCache(VOID)`.
///
/// Attaches the process client to initialized AppCompat cache support and
/// refreshes `%SystemRoot%\TEMP` and `%SystemDrive%\TEMP` bypass prefixes.
/// Returns `FALSE` when `BaseInitAppcompatCacheSupport` has not activated
/// cache support (or after `BaseCleanupAppcompatCacheSupport`). Preserves
/// `LastError`.
pub unsafe extern "win64" fn BaseInitAppcompatCache() -> BOOL {
    let saved = teb::last_error();
    let active = {
        let st = support_state().lock().unwrap_or_else(|e| e.into_inner());
        st.support_active
    };
    if !active {
        teb::set_last_error(saved);
        return FALSE;
    }

    let (win_temp, sysdrive_temp) = capture_temp_dir_prefixes();
    let attached = {
        let mut st = support_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.support_active {
            false
        } else {
            st.win_temp_dir = win_temp;
            st.sysdrive_temp_dir = sysdrive_temp;
            true
        }
    };

    teb::set_last_error(saved);
    if attached { TRUE } else { FALSE }
}

/// `NTSTATUS WINAPI BaseCleanupAppcompatCache(VOID)`.
///
/// Detaches the client AppCompat cache view and clears the cached temp-dir
/// bypass prefixes while leaving cache support active so a subsequent
/// `BaseInitAppcompatCache` can re-attach. Preserves `LastError` and returns
/// `STATUS_SUCCESS` (`0`).
pub unsafe extern "win64" fn BaseCleanupAppcompatCache() -> NTSTATUS {
    let saved = teb::last_error();
    {
        let mut st = support_state().lock().unwrap_or_else(|e| e.into_inner());
        st.win_temp_dir = None;
        st.sysdrive_temp_dir = None;
    }
    teb::set_last_error(saved);
    STATUS_SUCCESS
}

/// `VOID WINAPI SetLastConsoleEventActive(VOID)`.
///
/// Latches the process-local console last-event flag consumed by `CtrlRoutine`
/// when dispatching `CTRL_LAST_CLOSE_EVENT` (`3`). Preserves `LastError`.
pub unsafe extern "win64" fn SetLastConsoleEventActive() {
    LAST_CONSOLE_EVENT_ACTIVE.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    use crate::advapi32::{RegDeleteTreeW, RegOverridePredefKey};
    use crate::com::Guid;
    use crate::kernel32::appcompat_cache::{
        nt::NtApphelpCacheControl, BaseCheckAppcompatCache, BaseDumpAppcompatCache,
    };
    use crate::kernel32::file::{
        CreateFileW, CtrlRoutine, DeleteFileW, SetConsoleCtrlHandler, WriteFile,
    };
    use crate::kernel32::legacy::BaseFlushAppcompatCache;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
        PAGE_READONLY,
    };
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::apphelp::{SdbRegisterDatabase, SdbUnregisterDatabase};
    use crate::types::INVALID_HANDLE_VALUE;

    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_DWORD: u32 = 4;
    const REG_QWORD: u32 = 11;

    const APPHELP_CACHE_SERVICE_UPDATE: u32 = 2;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

    struct IsolatedEnv {
        hklm_subkey: String,
        prev_sysdrive: Option<String>,
        had_prev_sysdrive: bool,
    }

    impl IsolatedEnv {
        unsafe fn new(tag: &str) -> Self {
            let hklm_subkey = format!("Cache132UnitHKLM_{tag}_{}", std::process::id());
            let sub_w = to_wide_z(&hklm_subkey);
            let mut h: HANDLE = NULL;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    sub_w.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null_mut(),
                    &mut h,
                    std::ptr::null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(HKEY_LOCAL_MACHINE, h), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(h), err::ERROR_SUCCESS);

            let env_w = to_wide_z("SystemDrive");
            let mut buf = [0u16; MAX_DIR_WCHARS];
            let n = GetEnvironmentVariableW(env_w.as_ptr(), buf.as_mut_ptr(), MAX_DIR_WCHARS as u32)
                as usize;
            let (had_prev_sysdrive, prev_sysdrive) = if n > 0 && n < MAX_DIR_WCHARS {
                (true, Some(String::from_utf16_lossy(&buf[..n])))
            } else {
                (false, None)
            };

            let _ = BaseCleanupAppcompatCacheSupport(std::ptr::null_mut());
            let _ = BaseFlushAppcompatCache();

            Self {
                hklm_subkey,
                prev_sysdrive,
                had_prev_sysdrive,
            }
        }
    }

    impl Drop for IsolatedEnv {
        fn drop(&mut self) {
            unsafe {
                let _ = BaseCleanupAppcompatCacheSupport(std::ptr::null_mut());
                let _ = BaseFlushAppcompatCache();
                let env_w = to_wide_z("SystemDrive");
                if self.had_prev_sysdrive {
                    if let Some(ref val) = self.prev_sysdrive {
                        let v_w = to_wide_z(val);
                        let _ = SetEnvironmentVariableW(env_w.as_ptr(), v_w.as_ptr());
                    }
                } else {
                    let _ = SetEnvironmentVariableW(env_w.as_ptr(), std::ptr::null());
                }
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL);
                let sub_w = to_wide_z(&self.hklm_subkey);
                let _ = RegDeleteTreeW(HKEY_USERS, sub_w.as_ptr());
                LAST_CONSOLE_EVENT_ACTIVE.store(false, Ordering::Release);
            }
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

    fn build_minimal_sdb(db_name: &str, guid: Guid) -> Vec<u8> {
        let mut st_items = Vec::new();
        let name_bytes: Vec<u8> = db_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let str_ref: u32 = 6;
        st_items.extend_from_slice(&0x8801u16.to_le_bytes()); // TAG_STRINGTABLE_ITEM
        st_items.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        st_items.extend_from_slice(&name_bytes);

        let mut db_body = Vec::new();
        db_body.extend_from_slice(&0x6001u16.to_le_bytes()); // TAG_NAME
        db_body.extend_from_slice(&str_ref.to_le_bytes());
        db_body.extend_from_slice(&0x9007u16.to_le_bytes()); // TAG_DATABASE_ID
        db_body.extend_from_slice(&16u32.to_le_bytes());
        db_body.extend_from_slice(&guid.d1.to_le_bytes());
        db_body.extend_from_slice(&guid.d2.to_le_bytes());
        db_body.extend_from_slice(&guid.d3.to_le_bytes());
        db_body.extend_from_slice(&guid.d4);

        let mut out = Vec::new();
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(b"sdbf");
        out.extend_from_slice(&0x7001u16.to_le_bytes()); // TAG_DATABASE
        out.extend_from_slice(&(db_body.len() as u32).to_le_bytes());
        out.extend_from_slice(&db_body);
        out.extend_from_slice(&0x7801u16.to_le_bytes()); // TAG_STRINGTABLE
        out.extend_from_slice(&(st_items.len() as u32).to_le_bytes());
        out.extend_from_slice(&st_items);
        out
    }

    #[test]
    fn xp_shim_cache_codec_roundtrip_and_integrity_rejection() {
        let entries = vec![
            (r"C:\Apps\oldest.exe".to_string(), Some((0x1111_2222_3333_4444, 4096))),
            (r"\??\D:\Games\mid.exe".to_string(), None),
            (r"Q:\dir\newest.exe".to_string(), Some((0x5555_6666_7777_8888, 8192))),
        ];
        let blob = encode_xp_shim_cache(&entries, 0x01DB_0000_0000_0000);
        assert_eq!(blob.len(), SHIM_CACHE_XP_MAX_BLOB_BYTES);
        assert_eq!(u32::from_le_bytes(blob[0..4].try_into().unwrap()), SHIM_CACHE_XP_MAGIC);
        assert_eq!(u32::from_le_bytes(blob[4..8].try_into().unwrap()), 96);
        assert_eq!(u32::from_le_bytes(blob[8..12].try_into().unwrap()), 3);

        let decoded = decode_xp_shim_cache(&blob).expect("valid blob decodes");
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].0, r"\??\C:\Apps\oldest.exe");
        assert_eq!(decoded[0].1, Some((0x1111_2222_3333_4444, 4096)));
        assert_eq!(decoded[1].0, r"\??\D:\Games\mid.exe");
        assert_eq!(decoded[1].1, None);
        assert_eq!(decoded[2].0, r"\??\Q:\dir\newest.exe");
        assert_eq!(decoded[2].1, Some((0x5555_6666_7777_8888, 8192)));

        // Corrupt magic.
        let mut bad = blob.clone();
        bad[0..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        assert!(decode_xp_shim_cache(&bad).is_none());

        // Truncated blob.
        assert!(decode_xp_shim_cache(&blob[..12]).is_none());
        assert!(decode_xp_shim_cache(&blob[..SHIM_CACHE_XP_MAX_BLOB_BYTES - 1]).is_none());

        // Zero max entries / out-of-range max entries / num > max.
        let mut bad_max = blob.clone();
        bad_max[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(decode_xp_shim_cache(&bad_max).is_none());
        bad_max[4..8].copy_from_slice(&97u32.to_le_bytes());
        assert!(decode_xp_shim_cache(&bad_max).is_none());

        let mut bad_num = blob.clone();
        bad_num[8..12].copy_from_slice(&97u32.to_le_bytes());
        assert!(decode_xp_shim_cache(&bad_num).is_none());

        // Duplicate LRU index.
        let mut dup_lru = blob.clone();
        dup_lru[20..24].copy_from_slice(&0i32.to_le_bytes());
        assert!(decode_xp_shim_cache(&dup_lru).is_none());

        // Non-negative trailing sentinel in unused LRU slot.
        let mut bad_tail = blob.clone();
        let unused_off = SHIM_CACHE_XP_HEADER_BYTES + 3 * 4;
        bad_tail[unused_off..unused_off + 4].copy_from_slice(&5i32.to_le_bytes());
        assert!(decode_xp_shim_cache(&bad_tail).is_none());
    }

    #[test]
    fn appcompat_cache_support_temp_bypass_persistence_and_sdb_invalidation() {
        let dir = std::env::temp_dir().join(format!("k32_cache132_unit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("TEMP")).unwrap();
        std::fs::create_dir_all(dir.join("TEMPORARY")).unwrap();
        std::fs::create_dir_all(dir.join("apps")).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\cache132", &dir);

        unsafe {
            let _iso = IsolatedEnv::new("lifecycle");

            let _: unsafe extern "win64" fn() -> BOOL = BaseInitAppcompatCacheSupport;
            let _: unsafe extern "win64" fn(*mut c_void) -> BOOL = BaseCleanupAppcompatCacheSupport;
            let _: unsafe extern "win64" fn() -> BOOL = BaseInitAppcompatCache;
            let _: unsafe extern "win64" fn() -> NTSTATUS = BaseCleanupAppcompatCache;

            // Before BaseInitAppcompatCacheSupport, BaseInitAppcompatCache returns FALSE
            // and preserves LastError.
            teb::set_last_error(0x1321);
            assert_eq!(BaseInitAppcompatCache(), FALSE);
            assert_eq!(teb::last_error(), 0x1321);

            let env_w = to_wide_z("SystemDrive");
            let drv_w = to_wide_z(r"Q:\cache132");
            assert_eq!(SetEnvironmentVariableW(env_w.as_ptr(), drv_w.as_ptr()), TRUE);

            let temp_exe = r"Q:\cache132\TEMP\temp_app.exe";
            let boundary_exe = r"Q:\cache132\TEMPORARY\boundary_app.exe";
            let normal_exe = r"Q:\cache132\apps\normal_app.exe";
            let modified_exe = r"Q:\cache132\apps\modified_app.exe";

            let make_file = |path: &str, data: &[u8]| -> HANDLE {
                let w = to_wide_z(path);
                let h = CreateFileW(
                    w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                assert_ne!(h, INVALID_HANDLE_VALUE);
                let mut written = 0u32;
                assert_eq!(
                    WriteFile(
                        h,
                        data.as_ptr().cast(),
                        data.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    ),
                    TRUE
                );
                h
            };

            let fh_temp = make_file(temp_exe, b"MZ-temp");
            let fh_bound = make_file(boundary_exe, b"MZ-boundary");
            let fh_norm = make_file(normal_exe, b"MZ-normal");
            let fh_mod = make_file(modified_exe, b"MZ-mod1");

            for (path, fh) in [
                (temp_exe, fh_temp),
                (boundary_exe, fh_bound),
                (normal_exe, fh_norm),
                (modified_exe, fh_mod),
            ] {
                let units: Vec<u16> = path.encode_utf16().collect();
                let mut req = pack_lookup(&units, fh);
                assert_eq!(
                    NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req.as_mut_ptr().cast()),
                    STATUS_SUCCESS
                );
            }

            // Before support init: temp dir prefix is not active yet -> cache hit.
            let mut reason = 99u32;
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(temp_exe).as_ptr(),
                    fh_temp,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);

            // Activate support -> captures %SystemDrive%\TEMP = Q:\CACHE132\TEMP.
            teb::set_last_error(0x1322);
            assert_eq!(BaseInitAppcompatCacheSupport(), TRUE);
            assert_eq!(teb::last_error(), 0x1322);
            assert_eq!(BaseInitAppcompatCache(), TRUE);

            // Temp exe is bypassed (FALSE, reason == 0x12) without eviction;
            // TEMPORARY boundary exe and normal exe still hit!
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(temp_exe).as_ptr(),
                    fh_temp,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 0x12);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(normal_exe).as_ptr(),
                    fh_norm,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);

            // Uncached temp exe returns FALSE with reason 0x13 (miss 0x1 | temp 0x10 | bypass 0x2).
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(r"Q:\cache132\TEMP\uncached.exe").as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 0x13);

            // BaseCleanupAppcompatCache detaches client temp dirs while preserving
            // support_active so BaseInitAppcompatCache can re-attach!
            teb::set_last_error(0x1323);
            assert_eq!(BaseCleanupAppcompatCache(), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1323);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(temp_exe).as_ptr(),
                    fh_temp,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);
            assert_eq!(BaseInitAppcompatCache(), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(temp_exe).as_ptr(),
                    fh_temp,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 0x12);

            // Persist via BaseCleanupAppcompatCacheSupport(non-null PAGE_NOACCESS sentinel):
            // pointer must never be dereferenced, entries persist to guest HKLM!
            let noacc = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_NOACCESS,
            );
            assert!(!noacc.is_null());
            teb::set_last_error(0x1324);
            assert_eq!(BaseCleanupAppcompatCacheSupport(noacc), TRUE);
            assert_eq!(teb::last_error(), 0x1324);
            assert_eq!(BaseInitAppcompatCache(), FALSE);

            // Flush live cache -> normal_exe misses.
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(normal_exe).as_ptr(),
                    fh_norm,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);

            // Modify modified_exe on disk so its file stamp diverges from persisted blob.
            let extra = b"-mutated-payload";
            let mut written = 0u32;
            assert_eq!(
                WriteFile(
                    fh_mod,
                    extra.as_ptr().cast(),
                    extra.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                ),
                TRUE
            );

            // Re-init support -> hydrates persisted blob from HKLM!
            assert_eq!(BaseInitAppcompatCacheSupport(), TRUE);
            assert_eq!(BaseDumpAppcompatCache(), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(normal_exe).as_ptr(),
                    fh_norm,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(modified_exe).as_ptr(),
                    fh_mod,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);

            // Custom SDB exclusion (`HKLM\...\AppCompatFlags\Custom\normal_app.exe`).
            let custom_sub = to_wide_z(&format!(r"{CUSTOM_SDB_SUBKEY_PREFIX}\normal_app.exe"));
            let mut hcustom: HANDLE = NULL;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    custom_sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_SET_VALUE,
                    std::ptr::null_mut(),
                    &mut hcustom,
                    std::ptr::null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let dummy_ts = 0x01DB_1111_2222_3333u64.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hcustom,
                    to_wide_z("{11223344-5566-7788-99aa-bbccddeeff00}.sdb").as_ptr(),
                    0,
                    REG_QWORD,
                    dummy_ts.as_ptr(),
                    dummy_ts.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hcustom), err::ERROR_SUCCESS);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(normal_exe).as_ptr(),
                    fh_norm,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);

            // AppHelp SdbRegisterDatabase / SdbUnregisterDatabase cache invalidation.
            let sdb_guid = Guid::new(
                0xA1B2_C3D4,
                0x1320,
                0x4567,
                [0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67],
            );
            let sdb_host = dir.join("apps").join("cache132.sdb");
            std::fs::write(&sdb_host, build_minimal_sdb("Cache132SDB", sdb_guid)).unwrap();
            let sdb_win = to_wide_z(r"Q:\cache132\apps\cache132.sdb");

            let units_b: Vec<u16> = boundary_exe.encode_utf16().collect();
            let mut req_b = pack_lookup(&units_b, fh_bound);
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_b.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(SdbRegisterDatabase(sdb_win.as_ptr(), 0), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_UPDATE, req_b.as_mut_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(SdbUnregisterDatabase(&sdb_guid), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );

            // Corrupt registry value (wrong type REG_DWORD) is safely ignored on init.
            let mut hcache: HANDLE = NULL;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    to_wide_z(APPCOMPAT_CACHE_SUBKEY).as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_SET_VALUE,
                    std::ptr::null_mut(),
                    &mut hcache,
                    std::ptr::null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let bad_dw = 0xDEAD_BEEFu32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hcache,
                    to_wide_z(APPCOMPAT_CACHE_VALUE).as_ptr(),
                    0,
                    REG_DWORD,
                    bad_dw.as_ptr(),
                    bad_dw.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hcache), err::ERROR_SUCCESS);
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(BaseInitAppcompatCacheSupport(), TRUE);
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );

            // Unwritable reason pointer check.
            let ro = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READONLY,
            );
            assert!(!ro.is_null());
            assert_eq!(
                BaseCheckAppcompatCache(
                    to_wide_z(boundary_exe).as_ptr(),
                    fh_bound,
                    std::ptr::null(),
                    ro.cast(),
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noacc, 0, MEM_RELEASE), TRUE);

            for (path, fh) in [
                (temp_exe, fh_temp),
                (boundary_exe, fh_bound),
                (normal_exe, fh_norm),
                (modified_exe, fh_mod),
            ] {
                assert_eq!(CloseHandle(fh), TRUE);
                assert_eq!(DeleteFileW(to_wide_z(path).as_ptr()), TRUE);
            }
            let _ = DeleteFileW(sdb_win.as_ptr());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_last_console_event_active_gates_ctrl_routine_last_close_event() {
        static HITS: AtomicU32 = AtomicU32::new(0);
        static LAST_EVENT: AtomicU32 = AtomicU32::new(0xFFFF_FFFF);

        unsafe extern "win64" fn handler(ctrl_event: u32) -> BOOL {
            HITS.fetch_add(1, Ordering::AcqRel);
            LAST_EVENT.store(ctrl_event, Ordering::Release);
            TRUE
        }

        unsafe {
            let _: unsafe extern "win64" fn() = SetLastConsoleEventActive;

            LAST_CONSOLE_EVENT_ACTIVE.store(false, Ordering::Release);
            HITS.store(0, Ordering::Release);
            LAST_EVENT.store(0xFFFF_FFFF, Ordering::Release);

            assert_eq!(SetConsoleCtrlHandler(handler as *const c_void, TRUE), TRUE);

            // Before SetLastConsoleEventActive: CTRL_LAST_CLOSE_EVENT (3) is gated off.
            assert!(!is_last_console_event_active());
            assert_eq!(CtrlRoutine(3usize as *mut c_void), 0);
            assert_eq!(HITS.load(Ordering::Acquire), 0);

            // Normal CTRL_CLOSE_EVENT (2) still dispatches unaffected.
            assert_eq!(CtrlRoutine(2usize as *mut c_void), 1);
            assert_eq!(HITS.load(Ordering::Acquire), 1);
            assert_eq!(LAST_EVENT.load(Ordering::Acquire), 2);

            // SetLastConsoleEventActive latches true and preserves LastError.
            teb::set_last_error(0xCAFE_0132);
            SetLastConsoleEventActive();
            assert_eq!(teb::last_error(), 0xCAFE_0132);
            assert!(is_last_console_event_active());

            // CTRL_LAST_CLOSE_EVENT (3) now dispatches to registered handlers.
            assert_eq!(CtrlRoutine(3usize as *mut c_void), 1);
            assert_eq!(HITS.load(Ordering::Acquire), 2);
            assert_eq!(LAST_EVENT.load(Ordering::Acquire), 3);

            assert_eq!(SetConsoleCtrlHandler(handler as *const c_void, FALSE), TRUE);
            LAST_CONSOLE_EVENT_ACTIVE.store(false, Ordering::Release);
        }
    }

    #[test]
    fn cache132_exports_bound_in_kernel32_and_kernelbase_and_withheld_stay_stubs() {
        for (dll, name) in [
            ("kernel32.dll", "BaseInitAppcompatCacheSupport"),
            ("kernel32.dll", "BaseCleanupAppcompatCacheSupport"),
            ("kernel32.dll", "BaseInitAppcompatCache"),
            ("kernel32.dll", "BaseCleanupAppcompatCache"),
            ("kernel32.dll", "SetLastConsoleEventActive"),
            ("kernelbase.dll", "BaseInitAppcompatCacheSupport"),
            ("kernelbase.dll", "BaseCleanupAppcompatCacheSupport"),
            ("kernelbase.dll", "SetLastConsoleEventActive"),
        ] {
            let ptr = crate::lookup(dll, name).expect(name);
            assert!(
                !crate::is_wine_stub(ptr),
                "{dll}!{name} must not be a wine stub"
            );
        }
        for shared in [
            "BaseInitAppcompatCacheSupport",
            "BaseCleanupAppcompatCacheSupport",
            "SetLastConsoleEventActive",
        ] {
            assert_eq!(
                crate::lookup("kernel32.dll", shared),
                crate::lookup("kernelbase.dll", shared),
                "{shared} must share one address across kernel32.dll and kernelbase.dll"
            );
        }
        for withheld in [
            "BaseAttachCompleteThunk",
            "BaseProcessInitPostImport",
            "ConsoleSubst",
            "CreateKernelThread",
            "GetNextVDMCommand",
            "GetProductName",
            "HeapSetFlags",
            "InvalidateConsoleDIBits",
            "NotifyNLSUserCache",
            "RegisterConsoleOS2",
            "RegisterSysMsgHandler",
            "RegisterWowExec",
            "SetConsoleCursor",
            "SetConsoleLocalEUDC",
            "SetConsoleOS2OemFormat",
            "SetDaylightFlag",
            "SetMessageWaitingIndicator",
            "VDMOperationStarted",
            "_DebugOut",
            "_DebugPrintf",
            "dprintf",
        ] {
            let ptr = crate::lookup("kernel32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(ptr),
                "kernel32.dll!{withheld} must remain a wine stub"
            );
        }
    }
}
