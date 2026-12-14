//! Retail-verified guest-local `setupapi.dll` INF/path/version helpers
//! replacing Wine 12 `db/wine12_exports.tsv` stub rows:
//! - `InfIsFromOemLocation`
//! - `pSetupDirectoryIdToPath`
//! - `pSetupGetOsLoaderDriveAndPath`
//! - `pSetupGetVersionDatum`
//!
//! # Static retail ABI evidence
//! Verified via read-only `llvm-objdump` disassembly and exact CodeView RSDS
//! GUID/age + OMAP/PDB symbol inspection against Microsoft Symbol Server (MSDL)
//! retail binaries in isolated scratch directories:
//! - Windows XP SP3 x86 `setupapi.dll` (`5.1.2600.5512`, PE32 `0x14c`,
//!   `ImageBase 0x77920000`, `TimeDateStamp 0x4802a10b`, `SizeOfImage 0xf3000`,
//!   MSDL key `4802A10Bf3000`, SHA-256
//!   `b1c5a16a73250dea900ff6ece71f604e2411b4fdfd497564beb7d867a75640bf`) and
//!   matching `setupapi.pdb` (`GUID 9D52182415AA4179960B37F4C694F90D`, `age 2`,
//!   SHA-256 `c5c1a2a4fdb349604721959e67d7780fa0a7b8f068a550eaa79f1a37ed8f0576`).
//! - Windows XP SP2 x86 `setupapi.pdb` (`GUID B088BF8A977643268B32931FF2715FAB`,
//!   `age 2`, SHA-256
//!   `91bf05dde4c2d310d0c957b64e6a391571e18a7863496be02e664ecd6928d1c7`).
//! - Windows 7 SP1 `setupapi.pdb` x64 (`GUID 59FE89504C234732A39999043CA804FE`,
//!   `age 2`, SHA-256
//!   `2cc60eb08d30de7f5f5c2412cdb61aa6e2c15d7dfc4b567e7ff5884185a79bc5`) and x86
//!   (`GUID C6B7CC380FCD42C29EDB1B61757DFD92`, `age 2`, SHA-256
//!   `c357b0e484dbf670439a1de3da31e747f1005dcd848a90fc8768727b81d2e575`).
//! - Windows 10 19041 x64 `spinf.dll` (`10.0.19041.1`, PE32+ `0x8664`,
//!   `ImageBase 0x161000000`, `TimeDateStamp 0x53514c77`, `SizeOfImage 0x1b000`,
//!   MSDL key `53514C771b000`, SHA-256
//!   `899e7b8c9b976b0da029f1708e981eb49d739f53d5cebc7fab8f9aaf5afe1f03`) and
//!   matching `spinf.pdb` (`GUID 3D8E62E0A6964053B12F170B519774A4`, `age 1`,
//!   SHA-256 `88020afee9e42e4b11fd39421f569e26de4ad017e1cac49b1959624a50e85bf0`).
//! - Windows 10 19041 x64 `setupapi.dll` (`10.0.19041.1`, PE32+ `0x8664`,
//!   `ImageBase 0x180000000`, `TimeDateStamp 0xacf10cd5`, `SizeOfImage 0x467000`,
//!   MSDL key `ACF10CD5467000`, SHA-256
//!   `700e8dbe6619118a8130e7ef6514e1cc88e00c380ff941cb0590fc0bad25398c`,
//!   `setupapi.pdb` `B840AFC04EE91C5E734F87A0821C33C71`, SHA-256
//!   `edec9e714252db78ba22fb25d4acf7793c0f116dc47829fdf6dbe4b66e088250`) and
//!   Windows 10 10240 x64 `setupapi.dll` (`10.0.10240.16384`, MSDL key
//!   `559F39071c5000`, SHA-256
//!   `803c191d73e0630a05e7c2278d4e9c825e06f92168cf7c48b8f256be5d860223`,
//!   `setupapi.pdb` `E4B4F7CBB4BD4B73949B15C82DB5BA681`, SHA-256
//!   `df8c8de4dbd00bdbd1dc1be6c98bf5346d0de096bab16490424029d2774511fb`).
//!
//! ## Implemented exports
//! - `InfIsFromOemLocation`: verified against exported
//!   `pSetupInfIsFromOemLocation` (XP SP3 ord `#558`, RVA `0x1041b`,
//!   `_pSetupInfIsFromOemLocation@8`, VA `0x7793041b..0x7793049c` + cold block
//!   `0x77932b4b..0x77932b72`). Signature: `(PCWSTR FullName, BOOL InfDirOnly) -> BOOL`.
//!   Extracts the directory prefix via `MyGetFileTitle` semantics (retaining a
//!   trailing `\` only for drive roots `X:\`) and compares case-insensitively
//!   against `C:\Windows\inf` alone (`InfDirOnly != 0`) or every entry of the
//!   guest `HKLM\Software\Microsoft\Windows\CurrentVersion\DevicePath` list via
//!   `MultiSzFromSearchControl(0xFFFFFFFF, ...)` (`InfDirOnly == 0`), returning
//!   `FALSE` on match and `TRUE` when the INF is from an OEM location.
//! - `pSetupGetOsLoaderDriveAndPath`: verified against XP SP3
//!   `_pSetupGetOsLoaderDriveAndPath@16` (RVA `0x60f43`, VA
//!   `0x77980f43..0x7798109d`), `_pSetupGetOsLoaderPath@0` (`0x77928af9`), and
//!   `_pSetupGetSystemPartitionRoot@0` (`0x77927ded`). Signature:
//!   `(BOOL DriveOnly, PWSTR ReturnBuffer, DWORD ReturnBufferSize, PDWORD RequiredSize) -> DWORD`.
//!   Reads guest `HKLM\Software\Microsoft\Windows\CurrentVersion\Setup\BootDir`,
//!   falling back to `\\?\GLOBALROOT\` joined with guest
//!   `HKLM\SYSTEM\Setup\SystemPartition` (`ERROR_OUTOFMEMORY` when both are
//!   absent), appends guest `HKLM\SYSTEM\Setup\OsLoaderPath` when `!DriveOnly`,
//!   and writes the required/output UTF-16 length and buffer.
//! - `pSetupDirectoryIdToPath`: verified against XP SP3
//!   `_pSetupDirectoryIdToPath@20` (RVA `0x58845` -> `_pSetupDirectoryIdToPathEx@24`,
//!   RVA `0x58139`, VA `0x77978139..0x77978600`). Signature:
//!   `(PCWSTR DirectoryId, PUINT DirectoryIdInt, PCWSTR SubDirectory, PCWSTR InfSourcePath, PWSTR *OsLoaderPath) -> PWSTR`.
//!   Resolves numeric/string DirIDs (`0`/`0xFFFF`/`-1`, `1`, `10..25`, `30`,
//!   `50..55`, unknown `< 0x4000` -> `System32\unknown`, CSIDL/user `>= 0x4000`
//!   -> `NULL` with `LastError = 0`), delegates DIRID `30`/`54` to
//!   `pSetupGetOsLoaderDriveAndPath` with optional `*OsLoaderPath` caching,
//!   DIRID `52`/`55` to `winspool_drv`, DIRID `53` to `USERPROFILE`, joins
//!   `SubDirectory`, strips a single trailing `\` except `X:\`, and returns a
//!   `MyMalloc`-owned UTF-16 string.
//! - `pSetupGetVersionDatum`: verified against XP SP3 `_pSetupGetVersionDatum@8`
//!   (RVA `0x65aa4`, VA `0x77985aa4..0x77985aff`), Win7 SP1 x64/x86
//!   `SpInfGetVersionDatum`/`_SpInfGetVersionDatum@8`, and Win10 19041 x64
//!   `spinf.dll!SpInfGetVersionDatum` (ord `#33`, RVA `0xac10`, VA
//!   `0x16100ac10..0x16100aca8`) + `SpInfVersionNodeFromInfInformation`
//!   (ord `#49`, RVA `0xaf50`). Signature:
//!   `(const INF_VERSION_NODE *VersionNode, PCWSTR DatumName) -> PCWSTR`.
//!   Reads `DataBlock` (`+0x10`) and `DatumCount` (`+0x1c`) from the Win64
//!   `INF_VERSION_NODE`, walks `DatumCount` packed `key\0value\0` UTF-16 pairs
//!   using case-insensitive `_wcsicmp`, and returns the direct pointer into
//!   `DataBlock` on match or `NULL` on miss/invalid input.
//!
//! ## Withheld stubs (left unwired as preserved Wine 12 exception thunks)
//! - `SearchForInfFile`: absent from retail XP SP3, Vista, Win7, and Win10
//!   export tables, and its internal Microsoft ABI changed incompatibly across
//!   releases: 6-arg `_SearchForInfFile@24(InfName, FindData, SearchControl,
//!   ReturnBuffer, ReturnBufferSize, RequiredSize)` in XP SP2/SP3 (`0x77974c19`)
//!   vs 5-arg `_SearchForInfFile@20(InfName, SearchControl, ReturnBuffer,
//!   ReturnBufferSize, RequiredSize)` in Win7 SP1 (`seg 1:0x63166`, dropping
//!   `FindData` and shifting `SearchControl` into arg 2) and WPO-folded 3-arg
//!   internal `SearchForInfFile` in Win10 10240 (`0x295a4`) and 19041 (`0x1b168`).
//!   Because arg 2 is a `WIN32_FIND_DATAW *` pointer in XP vs a `DWORD` integer
//!   in Win7/Win10 and no retail Win64 binary exports it, no single unguessed
//!   Win64 export ABI exists.
//! - `GetNewInfName`: absent from retail XP SP3, Win7, and Win10 export tables;
//!   in XP SP2/SP3 (`_GetNewInfName@72`, RVA `0x29a35`, VA `0x77949a35`), it is
//!   an 18-argument (`0x48`-byte) internal helper called solely by
//!   `__SetupCopyOEMInf@80` that runs driver-signing verification
//!   (`__VerifyFile@68`) and mutates `%SystemRoot%\inf` / catalog files, and was
//!   removed in Win7/Win10. No authoritative Win64 export ABI exists.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::process::GetEnvironmentVariableW;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::misc::winspool_drv::{GetPrintProcessorDirectoryW, GetPrinterDriverDirectoryW};
use crate::strings::to_wide_z;
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_OUTOFMEMORY, ERROR_SUCCESS,
};
use crate::types::{BOOL, FALSE, FILETIME, HANDLE, LPCWSTR, LPWSTR, TRUE};
use crate::ucrt::string::_wcsicmp;

use super::cfgmgr::accessible;
use super::set_err;
use super::strings::MyMalloc;
use super::MultiSzFromSearchControl;

const MAX_WIDE_SCAN: usize = 32_768;
const MAX_PATH_CHARS: usize = 260;
const MAX_REG_STRING_BYTES: u32 = 65_536;
const MAX_SEARCH_LIST_UNITS: usize = 1_048_576;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const SEARCH_CONTROL_DEVICE_PATH: u32 = u32::MAX;

/// Win64 `INF_VERSION_NODE` layout verified against `spinf.dll!SpInfGetVersionDatum`
/// (`0x16100ac10..0x16100aca8`) and `spinf.dll!SpInfVersionNodeFromInfInformation`
/// (`0x16100af50..0x16100b01e`).
#[repr(C)]
#[allow(dead_code)]
struct InfVersionNode {
    last_write_time: FILETIME,
    filename_size: u32,
    data_block: LPCWSTR,
    data_size: u32,
    datum_count: u16,
    filename: [u16; MAX_PATH_CHARS],
}

const VERSION_NODE_DATA_BLOCK_OFF: usize = offset_of!(InfVersionNode, data_block);
const VERSION_NODE_DATUM_COUNT_OFF: usize = offset_of!(InfVersionNode, datum_count);
const VERSION_NODE_HEADER_MIN: usize = offset_of!(InfVersionNode, filename);

const _: () = assert!(size_of::<InfVersionNode>() == 0x228);
const _: () = assert!(VERSION_NODE_DATA_BLOCK_OFF == 0x10);
const _: () = assert!(VERSION_NODE_DATUM_COUNT_OFF == 0x1c);
const _: () = assert!(VERSION_NODE_HEADER_MIN == 0x1e);

unsafe fn read_wide_units_checked(ptr: LPCWSTR) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, MAX_WIDE_SCAN).ok()?;
    let mut units = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    Some(units)
}

unsafe fn wide_eq_case_insensitive(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut az = Vec::with_capacity(a.len() + 1);
    az.extend_from_slice(a);
    az.push(0);
    let mut bz = Vec::with_capacity(b.len() + 1);
    bz.extend_from_slice(b);
    bz.push(0);
    _wcsicmp(az.as_ptr(), bz.as_ptr()) == 0
}

fn join_paths_units(lhs: &[u16], rhs: &[u16]) -> Vec<u16> {
    if lhs.is_empty() {
        return rhs.to_vec();
    }
    if rhs.is_empty() {
        return lhs.to_vec();
    }
    let mut lhs_end = lhs.len();
    while lhs_end > 0 && lhs[lhs_end - 1] == b'\\' as u16 {
        lhs_end -= 1;
    }
    let mut rhs_start = 0usize;
    while rhs_start < rhs.len() && rhs[rhs_start] == b'\\' as u16 {
        rhs_start += 1;
    }
    let mut joined = Vec::with_capacity(lhs_end + 1 + (rhs.len() - rhs_start));
    joined.extend_from_slice(&lhs[..lhs_end]);
    joined.push(b'\\' as u16);
    joined.extend_from_slice(&rhs[rhs_start..]);
    joined
}

unsafe fn alloc_setup_wide(units: &[u16]) -> LPWSTR {
    let Some(bytes) = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<u16>()))
        .and_then(|n| u32::try_from(n).ok())
    else {
        set_err(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    };
    let out = MyMalloc(bytes).cast::<u16>();
    if out.is_null() {
        set_err(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        out.add(i).write_unaligned(u);
    }
    out.add(units.len()).write_unaligned(0);
    out
}

unsafe fn query_hklm_string(subkey: &str, value_name: &str) -> Result<Option<Vec<u16>>, u32> {
    let sub_w = to_wide_z(subkey);
    let val_w = to_wide_z(value_name);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return Ok(None);
    }

    let mut ty = 0u32;
    let mut cb_data = 0u32;
    let probe_rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb_data,
    );
    if probe_rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        RegCloseKey(hkey);
        return Ok(None);
    }
    if cb_data > MAX_REG_STRING_BYTES {
        RegCloseKey(hkey);
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }

    let mut raw = vec![0u8; cb_data as usize];
    let mut got = cb_data;
    let read_rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut got,
    );
    RegCloseKey(hkey);
    if read_rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return Ok(None);
    }

    let used = (got as usize).min(raw.len());
    let mut units = Vec::with_capacity(used / 2);
    for pair in raw[..used].chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Ok(Some(units))
}

unsafe fn query_system_partition_root() -> Result<Option<Vec<u16>>, u32> {
    let Some(part) = query_hklm_string(r"SYSTEM\Setup", "SystemPartition")? else {
        return Ok(None);
    };
    let prefix: Vec<u16> = r"\\?\GLOBALROOT\".encode_utf16().collect();
    let mut full = join_paths_units(&prefix, &part);
    if full.len() >= MAX_PATH_CHARS {
        return Ok(None);
    }
    full.truncate(MAX_PATH_CHARS - 1);
    Ok(Some(full))
}

unsafe fn query_system_source_path() -> Vec<u16> {
    if let Ok(Some(src)) = query_hklm_string(
        r"Software\Microsoft\Windows\CurrentVersion\Setup",
        "SourcePath",
    ) {
        if !src.is_empty() {
            return src;
        }
    }
    r"A:\".encode_utf16().collect()
}

fn parse_wcstoul_base10(units: &[u16]) -> Option<u32> {
    let mut i = 0usize;
    while i < units.len() && matches!(units[i], 0x20 | 0x09 | 0x0a | 0x0b | 0x0c | 0x0d) {
        i += 1;
    }
    if i >= units.len() {
        return None;
    }
    let mut neg = false;
    if units[i] == b'+' as u16 {
        i += 1;
    } else if units[i] == b'-' as u16 {
        neg = true;
        i += 1;
    }
    if i >= units.len() || !(b'0' as u16..=b'9' as u16).contains(&units[i]) {
        return None;
    }
    let mut acc: u64 = 0;
    let mut overflow = false;
    while i < units.len() {
        let u = units[i];
        if !(b'0' as u16..=b'9' as u16).contains(&u) {
            return None;
        }
        let digit = (u - b'0' as u16) as u64;
        if !overflow {
            acc = acc * 10 + digit;
            if acc > u32::MAX as u64 {
                overflow = true;
            }
        }
        i += 1;
    }
    if overflow {
        Some(u32::MAX)
    } else if neg {
        Some((acc as u32).wrapping_neg())
    } else {
        Some(acc as u32)
    }
}

fn inf_directory_units() -> Vec<u16> {
    format!(r"{WINDOWS_DIR}\inf").encode_utf16().collect()
}

unsafe fn device_path_search_dirs() -> Vec<Vec<u16>> {
    let mut cap = MAX_PATH_CHARS as u32;
    let mut buf = vec![0u16; cap as usize];
    let mut req = 0u32;
    let mut rc = MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, buf.as_mut_ptr(), cap, &mut req);
    if rc == ERROR_INSUFFICIENT_BUFFER && req > 0 && (req as usize) <= MAX_SEARCH_LIST_UNITS {
        cap = req;
        buf.resize(cap as usize, 0);
        rc = MultiSzFromSearchControl(SEARCH_CONTROL_DEVICE_PATH, buf.as_mut_ptr(), cap, &mut req);
    }
    if rc != ERROR_SUCCESS {
        return vec![inf_directory_units()];
    }
    let mut dirs = Vec::new();
    let mut pos = 0usize;
    let end = (req as usize).min(buf.len());
    while pos < end && buf[pos] != 0 {
        let rel = buf[pos..end]
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(end - pos);
        dirs.push(buf[pos..pos + rel].to_vec());
        pos += rel + 1;
    }
    if dirs.is_empty() {
        dirs.push(inf_directory_units());
    }
    dirs
}

// ============================================================================
// InfIsFromOemLocation
// ============================================================================

/// Return `TRUE` when `full_name` resides outside `C:\Windows\inf` (when
/// `inf_dir_only != 0`) or outside every directory in the guest `DevicePath`
/// INF search list (when `inf_dir_only == 0`), and `FALSE` otherwise.
pub unsafe extern "win64" fn InfIsFromOemLocation(full_name: LPCWSTR, inf_dir_only: BOOL) -> BOOL {
    let Some(units) = read_wide_units_checked(full_name) else {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    };

    // Match MyGetFileTitle: advance past the final '\\', '/', or ':'.
    let mut title_idx = 0usize;
    for (i, &u) in units.iter().enumerate() {
        if u == b'\\' as u16 || u == b'/' as u16 || u == b':' as u16 {
            title_idx = i + 1;
        }
    }

    // Strip a trailing '\\' from the directory prefix unless it is a root
    // directory of the form `X:\`.
    let mut dir_end = title_idx;
    if dir_end > 0 && units[dir_end - 1] == b'\\' as u16 {
        let is_drive_root = dir_end == 3 && units[1] == b':' as u16;
        if !is_drive_root {
            dir_end -= 1;
        }
    }
    let dir_slice = &units[..dir_end];

    if inf_dir_only != FALSE {
        let inf_dir = inf_directory_units();
        return (!wide_eq_case_insensitive(dir_slice, &inf_dir)) as BOOL;
    }

    let dirs = device_path_search_dirs();
    for entry in &dirs {
        if wide_eq_case_insensitive(dir_slice, entry) {
            return FALSE;
        }
    }
    TRUE
}

// ============================================================================
// pSetupGetOsLoaderDriveAndPath
// ============================================================================

/// Query the guest OS loader drive (and optional relative loader path when
/// `drive_only == FALSE`) from guest setup registry state into `return_buffer`.
pub unsafe extern "win64" fn pSetupGetOsLoaderDriveAndPath(
    drive_only: BOOL,
    return_buffer: LPWSTR,
    return_buffer_size: u32,
    required_size: *mut u32,
) -> u32 {
    if !required_size.is_null() && !accessible(required_size as usize, size_of::<u32>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    if return_buffer_size > 0 {
        if return_buffer.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let Some(bytes) = (return_buffer_size as usize).checked_mul(size_of::<u16>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !accessible(return_buffer as usize, bytes, true) {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let mut path_units = match query_hklm_string(
        r"Software\Microsoft\Windows\CurrentVersion\Setup",
        "BootDir",
    ) {
        Ok(Some(mut boot_dir)) => {
            boot_dir.truncate(MAX_PATH_CHARS - 1);
            boot_dir
        }
        Ok(None) => match query_system_partition_root() {
            Ok(Some(root)) => root,
            Ok(None) => return ERROR_OUTOFMEMORY,
            Err(code) => return code,
        },
        Err(code) => return code,
    };

    if drive_only == FALSE {
        match query_hklm_string(r"SYSTEM\Setup", "OsLoaderPath") {
            Ok(Some(rel)) if !rel.is_empty() => {
                path_units = join_paths_units(&path_units, &rel);
            }
            Ok(_) => {}
            Err(code) => return code,
        }
    }

    let Ok(req) = u32::try_from(path_units.len().saturating_add(1)) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    if !required_size.is_null() {
        required_size.write_unaligned(req);
    }
    if return_buffer_size < req {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if return_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(req_bytes) = (req as usize).checked_mul(size_of::<u16>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !accessible(return_buffer as usize, req_bytes, true) {
        return ERROR_INVALID_PARAMETER;
    }
    for (i, &u) in path_units.iter().enumerate() {
        return_buffer.add(i).write_unaligned(u);
    }
    return_buffer.add(path_units.len()).write_unaligned(0);
    ERROR_SUCCESS
}

// ============================================================================
// pSetupDirectoryIdToPath
// ============================================================================

unsafe fn query_spool_dir(
    f: unsafe extern "win64" fn(LPWSTR, LPWSTR, u32, *mut u8, u32, *mut u32) -> BOOL,
) -> Option<Vec<u16>> {
    let mut buf = [0u16; MAX_PATH_CHARS];
    let mut needed = 0u32;
    if f(
        null_mut(),
        null_mut(),
        1,
        buf.as_mut_ptr().cast(),
        (buf.len() * size_of::<u16>()) as u32,
        &mut needed,
    ) == FALSE
    {
        return None;
    }
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    Some(buf[..end].to_vec())
}

unsafe fn resolve_os_loader_dirid(dirid: u32, os_loader_path: *mut LPWSTR) -> Result<Vec<u16>, u32> {
    let mut loader = if !os_loader_path.is_null() {
        if !accessible(os_loader_path as usize, size_of::<LPWSTR>(), true) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let cached = os_loader_path.read_unaligned();
        if !cached.is_null() {
            let mut units = read_wide_units_checked(cached).ok_or(ERROR_INVALID_PARAMETER)?;
            units.truncate(MAX_PATH_CHARS - 1);
            units
        } else {
            let mut buf = [0u16; MAX_PATH_CHARS];
            let mut req = 0u32;
            let rc = pSetupGetOsLoaderDriveAndPath(
                FALSE,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut req,
            );
            if rc != ERROR_SUCCESS {
                return Err(rc);
            }
            let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
            let units = buf[..end].to_vec();
            let cached_copy = alloc_setup_wide(&units);
            if cached_copy.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            os_loader_path.write_unaligned(cached_copy);
            units
        }
    } else {
        let mut buf = [0u16; MAX_PATH_CHARS];
        let mut req = 0u32;
        let rc = pSetupGetOsLoaderDriveAndPath(FALSE, buf.as_mut_ptr(), buf.len() as u32, &mut req);
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        buf[..end].to_vec()
    };

    if dirid == 30 {
        if loader.len() >= 3
            && loader[0] != 0
            && loader[1] == b':' as u16
            && loader[2] == b'\\' as u16
        {
            loader.truncate(3);
        } else if let Ok(Some(root)) = query_system_partition_root() {
            loader = root;
        }
    }
    Ok(loader)
}

/// Resolve a SetupAPI directory identifier (`directory_id` decimal string or
/// `*directory_id_int`) and optional `sub_directory` into a `MyMalloc`-owned
/// UTF-16 path string.
pub unsafe extern "win64" fn pSetupDirectoryIdToPath(
    directory_id: LPCWSTR,
    directory_id_int: *mut u32,
    sub_directory: LPCWSTR,
    inf_source_path: LPCWSTR,
    os_loader_path: *mut LPWSTR,
) -> LPWSTR {
    let dirid = if !directory_id.is_null() {
        let Some(id_units) = read_wide_units_checked(directory_id) else {
            set_err(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        let Some(parsed) = parse_wcstoul_base10(&id_units) else {
            set_err(ERROR_INVALID_DATA);
            return null_mut();
        };
        if !directory_id_int.is_null() {
            if !accessible(directory_id_int as usize, size_of::<u32>(), true) {
                set_err(ERROR_INVALID_PARAMETER);
                return null_mut();
            }
            directory_id_int.write_unaligned(parsed);
        }
        parsed
    } else {
        if directory_id_int.is_null()
            || !accessible(directory_id_int as usize, size_of::<u32>(), false)
        {
            set_err(ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        directory_id_int.read_unaligned()
    };

    let sub_units = if sub_directory.is_null() {
        Vec::new()
    } else {
        let Some(u) = read_wide_units_checked(sub_directory) else {
            set_err(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        u
    };

    let inf_src_units = if inf_source_path.is_null() {
        None
    } else {
        let Some(u) = read_wide_units_checked(inf_source_path) else {
            set_err(ERROR_INVALID_PARAMETER);
            return null_mut();
        };
        Some(u)
    };

    let base: Option<Vec<u16>> = match dirid {
        0 | 0xFFFF | u32::MAX => None,
        1 => Some(match inf_src_units {
            Some(u) => u,
            None => query_system_source_path(),
        }),
        10 | 25 => Some(WINDOWS_DIR.encode_utf16().collect()),
        11 => Some(SYSTEM_DIR.encode_utf16().collect()),
        12 => Some(format!(r"{SYSTEM_DIR}\drivers").encode_utf16().collect()),
        17 => Some(inf_directory_units()),
        18 => Some(format!(r"{WINDOWS_DIR}\help").encode_utf16().collect()),
        20 => Some(format!(r"{WINDOWS_DIR}\fonts").encode_utf16().collect()),
        21 => Some(format!(r"{SYSTEM_DIR}\viewers").encode_utf16().collect()),
        23 => Some(
            format!(r"{SYSTEM_DIR}\spool\drivers\color")
                .encode_utf16()
                .collect(),
        ),
        24 => {
            let mut root: Vec<u16> = WINDOWS_DIR.encode_utf16().collect();
            root.truncate(2);
            Some(root)
        }
        30 | 54 => match resolve_os_loader_dirid(dirid, os_loader_path) {
            Ok(p) => Some(p),
            Err(code) => {
                set_err(code);
                return null_mut();
            }
        },
        50 => Some(format!(r"{WINDOWS_DIR}\system").encode_utf16().collect()),
        51 => Some(format!(r"{SYSTEM_DIR}\spool").encode_utf16().collect()),
        52 => match query_spool_dir(GetPrinterDriverDirectoryW) {
            Some(p) => Some(p),
            None => return null_mut(),
        },
        53 => {
            let name = to_wide_z("USERPROFILE");
            let mut env_buf = [0u16; MAX_PATH_CHARS];
            let len = GetEnvironmentVariableW(name.as_ptr(), env_buf.as_mut_ptr(), MAX_PATH_CHARS as u32);
            if len == 0 || len as usize >= MAX_PATH_CHARS {
                return null_mut();
            }
            Some(env_buf[..len as usize].to_vec())
        }
        55 => match query_spool_dir(GetPrintProcessorDirectoryW) {
            Some(p) => Some(p),
            None => return null_mut(),
        },
        d if d >= 0x8000 || (d & 0x4000) != 0 => {
            set_err(ERROR_SUCCESS);
            return null_mut();
        }
        _ => Some(format!(r"{SYSTEM_DIR}\unknown").encode_utf16().collect()),
    };

    let mut result = match base {
        Some(base_units) => join_paths_units(&base_units, &sub_units),
        None => sub_units,
    };

    // Strip a single trailing backslash unless the result is a drive root `X:\`.
    if !result.is_empty() && result.last() == Some(&(b'\\' as u16)) {
        let is_drive_root = result.len() == 3 && result[1] == b':' as u16;
        if !is_drive_root {
            result.pop();
        }
    }

    alloc_setup_wide(&result)
}

// ============================================================================
// pSetupGetVersionDatum
// ============================================================================

/// Look up `datum_name` (case-insensitive `_wcsicmp`) in a Win64
/// `INF_VERSION_NODE` (`+0x10` `DataBlock`, `+0x1c` `DatumCount`), returning
/// the direct UTF-16 value pointer inside `DataBlock` or `NULL` on miss.
pub unsafe extern "win64" fn pSetupGetVersionDatum(
    version_node: *const u8,
    datum_name: LPCWSTR,
) -> LPCWSTR {
    if version_node.is_null()
        || datum_name.is_null()
        || !accessible(version_node as usize, VERSION_NODE_HEADER_MIN, false)
    {
        return null();
    }
    let Some(mut needle) = read_wide_units_checked(datum_name) else {
        return null();
    };
    needle.push(0);

    let data_block = version_node
        .add(VERSION_NODE_DATA_BLOCK_OFF)
        .cast::<LPCWSTR>()
        .read_unaligned();
    let datum_count = version_node
        .add(VERSION_NODE_DATUM_COUNT_OFF)
        .cast::<u16>()
        .read_unaligned();

    let size = version_node.add(offset_of!(InfVersionNode, data_size)).cast::<u32>().read_unaligned() as usize;
    if datum_count == 0 || data_block.is_null() || size % 2 != 0
        || size < usize::from(datum_count) * 4 || size > 16 * 1024 * 1024
    {
        return null();
    }

    let mut cur_addr = data_block as usize;
    let Some(end) = cur_addr.checked_add(size) else { return null() };
    for _ in 0..datum_count {
        let Ok(key_raw) = read_terminated_bytes::<2>(cur_addr, MAX_WIDE_SCAN.min((end - cur_addr) / 2)) else {
            return null();
        };
        let key_len = key_raw.len() / 2;
        let Some(val_addr) = cur_addr.checked_add((key_len + 1) * size_of::<u16>()) else {
            return null();
        };
        let Ok(val_raw) = read_terminated_bytes::<2>(val_addr, MAX_WIDE_SCAN.min((end - val_addr) / 2)) else {
            return null();
        };

        let mut key_w = Vec::with_capacity(key_len + 1);
        for pair in key_raw.chunks_exact(2) {
            key_w.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        key_w.push(0);

        if _wcsicmp(key_w.as_ptr(), needle.as_ptr()) == 0 {
            return val_addr as LPCWSTR;
        }

        let val_len = val_raw.len() / 2;
        let Some(next_addr) = val_addr.checked_add((val_len + 1) * size_of::<u16>()) else {
            return null();
        };
        cur_addr = next_addr;
    }

    null()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::misc::setupapi::inf::{
        SetupCloseInfFile, SetupGetInfInformationW, SetupOpenInfFileW,
        SetupQueryInfVersionInformationW,
    };
    use crate::misc::setupapi::strings::MyFree;
    use crate::path::tests::scoped_mount_for_test;
    use crate::strings::from_wide;
    use crate::teb::last_error;
    use crate::types::INVALID_HANDLE_VALUE;
    use std::fs;
    use std::path::PathBuf;

    const KEY_WRITE: u32 = 0x0002_0006;
    const INFINFO_INF_SPEC_IS_HINF: u32 = 1;
    const INF_STYLE_WIN4: u32 = 2;

    struct RegValueGuard {
        subkey: String,
        value_name: String,
        saved: Option<(u32, Vec<u8>)>,
    }

    impl RegValueGuard {
        unsafe fn save(subkey: &str, value_name: &str) -> Self {
            let sub_w = to_wide_z(subkey);
            let val_w = to_wide_z(value_name);
            let mut hkey: HANDLE = null_mut();
            let mut saved = None;
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, KEY_READ, &mut hkey)
                == ERROR_SUCCESS
            {
                let mut ty = 0u32;
                let mut len = 0u32;
                if RegQueryValueExW(
                    hkey,
                    val_w.as_ptr(),
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    &mut len,
                ) == ERROR_SUCCESS
                {
                    let mut buf = vec![0u8; len as usize];
                    let mut got = len;
                    if RegQueryValueExW(
                        hkey,
                        val_w.as_ptr(),
                        null_mut(),
                        &mut ty,
                        buf.as_mut_ptr(),
                        &mut got,
                    ) == ERROR_SUCCESS
                    {
                        buf.truncate(got as usize);
                        saved = Some((ty, buf));
                    }
                }
                RegCloseKey(hkey);
            }
            Self {
                subkey: subkey.to_owned(),
                value_name: value_name.to_owned(),
                saved,
            }
        }

        unsafe fn set_sz(&self, ty: u32, text: &str) {
            let wide = to_wide_z(text);
            let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
            self.set_raw(ty, &bytes);
        }

        unsafe fn set_raw(&self, ty: u32, bytes: &[u8]) {
            let sub_w = to_wide_z(&self.subkey);
            let val_w = to_wide_z(&self.value_name);
            let mut hkey: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_w.as_ptr(),
                    0,
                    ty,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hkey);
        }

        unsafe fn delete(&self) {
            let sub_w = to_wide_z(&self.subkey);
            let val_w = to_wide_z(&self.value_name);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey)
                == ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(hkey, val_w.as_ptr());
                RegCloseKey(hkey);
            }
        }
    }

    impl Drop for RegValueGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.saved {
                    Some((ty, bytes)) => self.set_raw(*ty, bytes),
                    None => self.delete(),
                }
            }
        }
    }

    struct EnvGuard {
        name: Vec<u16>,
        saved: Option<Vec<u16>>,
    }

    impl EnvGuard {
        unsafe fn save(name: &str) -> Self {
            let name_w = to_wide_z(name);
            let mut buf = [0u16; 1024];
            let len = GetEnvironmentVariableW(name_w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
            let saved = if len > 0 && (len as usize) < buf.len() {
                let mut v = buf[..len as usize].to_vec();
                v.push(0);
                Some(v)
            } else {
                None
            };
            Self {
                name: name_w,
                saved,
            }
        }

        unsafe fn set(&self, val: &str) {
            let v = to_wide_z(val);
            assert_eq!(SetEnvironmentVariableW(self.name.as_ptr(), v.as_ptr()), TRUE);
        }

        unsafe fn clear(&self) {
            let _ = SetEnvironmentVariableW(self.name.as_ptr(), null());
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.saved {
                    Some(v) => {
                        let _ = SetEnvironmentVariableW(self.name.as_ptr(), v.as_ptr());
                    }
                    None => {
                        let _ = SetEnvironmentVariableW(self.name.as_ptr(), null());
                    }
                }
            }
        }
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "setupapi-paths75-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn inf_is_from_oem_location_checks_inf_dir_and_device_path_and_unaligned_input() {
        unsafe {
            let _dp = RegValueGuard::save(r"Software\Microsoft\Windows\CurrentVersion", "DevicePath");
            let _env = EnvGuard::save("GUEST_OEM_INF_ROOT");
            let system_root = EnvGuard::save("SystemRoot");
            system_root.set(r"C:\Windows");
            _env.set(r"C:\GuestPaths75");
            _dp.set_sz(REG_EXPAND_SZ, r"%SystemRoot%\inf;%GUEST_OEM_INF_ROOT%\extra\");

            // Negative: null and unmapped pointers.
            set_err(0);
            assert_eq!(InfIsFromOemLocation(null(), FALSE), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            set_err(0);
            assert_eq!(InfIsFromOemLocation(0x1000usize as LPCWSTR, TRUE), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Standard C:\Windows\inf matches case-insensitively under both modes.
            let sys_inf = to_wide_z(r"c:\windows\INF\layout.inf");
            assert_eq!(InfIsFromOemLocation(sys_inf.as_ptr(), TRUE), FALSE);
            assert_eq!(InfIsFromOemLocation(sys_inf.as_ptr(), FALSE), FALSE);

            // Subdirectory of C:\Windows\inf is NOT C:\Windows\inf itself -> OEM.
            let sub_inf = to_wide_z(r"C:\Windows\inf\sub\drv.inf");
            assert_eq!(InfIsFromOemLocation(sub_inf.as_ptr(), TRUE), TRUE);
            assert_eq!(InfIsFromOemLocation(sub_inf.as_ptr(), FALSE), TRUE);

            // Directory in DevicePath: FALSE when InfDirOnly == FALSE, TRUE when InfDirOnly == TRUE.
            let extra_inf = to_wide_z(r"C:\GuestPaths75\EXTRA\custom.inf");
            // Pass via odd-aligned guest buffer to exercise unaligned reads.
            let mut raw = vec![0x5au8; 1 + extra_inf.len() * 2 + 1];
            let odd = raw.as_mut_ptr().add(1).cast::<u16>();
            for (i, &u) in extra_inf.iter().enumerate() {
                odd.add(i).write_unaligned(u);
            }
            assert_eq!(InfIsFromOemLocation(odd, FALSE), FALSE);
            assert_eq!(InfIsFromOemLocation(odd, TRUE), TRUE);
            assert_eq!((raw[0], *raw.last().unwrap()), (0x5a, 0x5a));

            // External OEM path, drive root path, and bare filename -> TRUE (OEM).
            let oem_inf = to_wide_z(r"D:\DriverDisk\oem.inf");
            let root_inf = to_wide_z(r"C:\root.inf");
            let bare_inf = to_wide_z("bare.inf");
            assert_eq!(InfIsFromOemLocation(oem_inf.as_ptr(), FALSE), TRUE);
            assert_eq!(InfIsFromOemLocation(root_inf.as_ptr(), FALSE), TRUE);
            assert_eq!(InfIsFromOemLocation(bare_inf.as_ptr(), TRUE), TRUE);
        }
    }

    #[test]
    fn get_os_loader_drive_and_path_reads_registry_fallbacks_and_unaligned_buffers() {
        unsafe {
            let _boot = RegValueGuard::save(
                r"Software\Microsoft\Windows\CurrentVersion\Setup",
                "BootDir",
            );
            let _part = RegValueGuard::save(r"SYSTEM\Setup", "SystemPartition");
            let _rel = RegValueGuard::save(r"SYSTEM\Setup", "OsLoaderPath");

            // Absent BootDir and SystemPartition -> ERROR_OUTOFMEMORY (14).
            _boot.delete();
            _part.delete();
            _rel.delete();
            let mut out = [0u16; 128];
            let mut req = 0u32;
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(FALSE, out.as_mut_ptr(), out.len() as u32, &mut req),
                ERROR_OUTOFMEMORY
            );

            // SystemPartition fallback -> \\?\GLOBALROOT\<SystemPartition> (+ OsLoaderPath when !DriveOnly).
            _part.set_sz(REG_SZ, r"\Device\HarddiskVolume1");
            _rel.set_sz(REG_SZ, r"\EFI\Microsoft\Boot");
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(TRUE, out.as_mut_ptr(), out.len() as u32, &mut req),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(out.as_ptr()), r"\\?\GLOBALROOT\Device\HarddiskVolume1");
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(FALSE, out.as_mut_ptr(), out.len() as u32, &mut req),
                ERROR_SUCCESS
            );
            assert_eq!(
                from_wide(out.as_ptr()),
                r"\\?\GLOBALROOT\Device\HarddiskVolume1\EFI\Microsoft\Boot"
            );

            // BootDir takes precedence over SystemPartition; probe size with NULL buffer & size 0.
            _boot.set_sz(REG_SZ, r"D:\");
            let mut probe_req = 0u32;
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(FALSE, null_mut(), 0, &mut probe_req),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(probe_req as usize, r"D:\EFI\Microsoft\Boot".len() + 1);

            // Unaligned output buffer and unaligned RequiredSize.
            let mut raw_buf = vec![0x99u8; 1 + (probe_req as usize) * 2 + 1];
            let mut raw_req = [0x77u8; 6];
            let odd_buf = raw_buf.as_mut_ptr().add(1).cast::<u16>();
            let odd_req = raw_req.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(FALSE, odd_buf, probe_req, odd_req),
                ERROR_SUCCESS
            );
            assert_eq!((raw_buf[0], *raw_buf.last().unwrap()), (0x99, 0x99));
            assert_eq!((raw_req[0], raw_req[5]), (0x77, 0x77));
            assert_eq!(odd_req.read_unaligned(), probe_req);
            let mut units = Vec::with_capacity(probe_req as usize);
            for i in 0..probe_req as usize {
                units.push(odd_buf.add(i).read_unaligned());
            }
            assert_eq!(from_wide(units.as_ptr()), r"D:\EFI\Microsoft\Boot");

            // DriveOnly == TRUE omits OsLoaderPath.
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(TRUE, out.as_mut_ptr(), out.len() as u32, &mut req),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(out.as_ptr()), r"D:\");

            // Negative: null buffer with nonzero size, unmapped RequiredSize.
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(TRUE, null_mut(), 16, &mut req),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                pSetupGetOsLoaderDriveAndPath(
                    TRUE,
                    out.as_mut_ptr(),
                    out.len() as u32,
                    0x1000usize as *mut u32
                ),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn directory_id_to_path_resolves_standard_loader_spool_env_and_error_cases() {
        unsafe {
            let _boot = RegValueGuard::save(
                r"Software\Microsoft\Windows\CurrentVersion\Setup",
                "BootDir",
            );
            let _src = RegValueGuard::save(
                r"Software\Microsoft\Windows\CurrentVersion\Setup",
                "SourcePath",
            );
            let _rel = RegValueGuard::save(r"SYSTEM\Setup", "OsLoaderPath");
            let _user = EnvGuard::save("USERPROFILE");

            _boot.set_sz(REG_SZ, r"E:\");
            _rel.set_sz(REG_SZ, r"\osloader");
            _src.set_sz(REG_SZ, r"F:\InstallSrc");
            _user.set(r"C:\Users\Guest75");

            // String DirID with unaligned DirectoryIdInt writeback + SubDirectory trailing slash trim.
            let mut raw_id_out = [0x44u8; 6];
            let odd_id_out = raw_id_out.as_mut_ptr().add(1).cast::<u32>();
            let id11 = to_wide_z("11");
            let sub = to_wide_z(r"\drivers\etc\");
            let p11 = pSetupDirectoryIdToPath(id11.as_ptr(), odd_id_out, sub.as_ptr(), null(), null_mut());
            assert!(!p11.is_null());
            assert_eq!(odd_id_out.read_unaligned(), 11);
            assert_eq!((raw_id_out[0], raw_id_out[5]), (0x44, 0x44));
            assert_eq!(from_wide(p11), format!(r"{SYSTEM_DIR}\drivers\etc"));
            MyFree(p11.cast());

            // Integer DirID (DirectoryId == NULL) for DIRID 17 (INF), 24 (C:), 1 (explicit & registry), 53 (USERPROFILE).
            let mut id_val = 17u32;
            let p17 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p17), format!(r"{WINDOWS_DIR}\inf"));
            MyFree(p17.cast());

            id_val = 24;
            let p24 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p24), &WINDOWS_DIR[..2]);
            MyFree(p24.cast());

            let explicit_src = to_wide_z(r"G:\PkgSrc\");
            id_val = 1;
            let p1_exp = pSetupDirectoryIdToPath(null(), &mut id_val, null(), explicit_src.as_ptr(), null_mut());
            assert_eq!(from_wide(p1_exp), r"G:\PkgSrc");
            MyFree(p1_exp.cast());

            let p1_reg = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p1_reg), r"F:\InstallSrc");
            MyFree(p1_reg.cast());

            id_val = 53;
            let p53 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p53), r"C:\Users\Guest75");
            MyFree(p53.cast());

            // Spooler DIRIDs 52 and 55 match live winspool_drv providers.
            let mut exp_drv = [0u16; MAX_PATH_CHARS];
            let mut needed = 0u32;
            assert_eq!(
                GetPrinterDriverDirectoryW(null_mut(), null_mut(), 1, exp_drv.as_mut_ptr().cast(), (exp_drv.len() * 2) as u32, &mut needed),
                TRUE
            );
            id_val = 52;
            let p52 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p52), from_wide(exp_drv.as_ptr()));
            MyFree(p52.cast());

            let mut exp_pp = [0u16; MAX_PATH_CHARS];
            assert_eq!(
                GetPrintProcessorDirectoryW(null_mut(), null_mut(), 1, exp_pp.as_mut_ptr().cast(), (exp_pp.len() * 2) as u32, &mut needed),
                TRUE
            );
            id_val = 55;
            let p55 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p55), from_wide(exp_pp.as_ptr()));
            MyFree(p55.cast());

            // DIRID 30 & 54 populate and reuse the MyMalloc-owned *OsLoaderPath cache.
            let mut cached_loader: LPWSTR = null_mut();
            id_val = 30;
            let p30 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), &mut cached_loader);
            assert_eq!(from_wide(p30), r"E:\");
            assert!(!cached_loader.is_null());
            assert_eq!(from_wide(cached_loader), r"E:\osloader");
            MyFree(p30.cast());

            // Mutate BootDir; DIRID 54 with cached_loader must reuse the cached string.
            _boot.set_sz(REG_SZ, r"Z:\");
            id_val = 54;
            let p54 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), &mut cached_loader);
            assert_eq!(from_wide(p54), r"E:\osloader");
            MyFree(p54.cast());
            MyFree(cached_loader.cast());

            // DIRID -1 (0xFFFFFFFF) duplicates SubDirectory directly.
            let neg1 = to_wide_z("-1");
            let abs_sub = to_wide_z(r"C:\Direct\Path\");
            let mut parsed_neg = 0u32;
            let p_abs = pSetupDirectoryIdToPath(neg1.as_ptr(), &mut parsed_neg, abs_sub.as_ptr(), null(), null_mut());
            assert_eq!(parsed_neg, u32::MAX);
            assert_eq!(from_wide(p_abs), r"C:\Direct\Path");
            MyFree(p_abs.cast());

            // Unknown < 0x4000 -> System32\unknown.
            id_val = 99;
            let p99 = pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut());
            assert_eq!(from_wide(p99), format!(r"{SYSTEM_DIR}\unknown"));
            MyFree(p99.cast());

            // CSIDL (0x4026) and user DIRID (0x8000) -> NULL with LastError == 0.
            set_err(ERROR_INVALID_DATA);
            id_val = 0x4026;
            assert!(pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut()).is_null());
            assert_eq!(last_error(), ERROR_SUCCESS);
            set_err(ERROR_INVALID_DATA);
            id_val = 0x8000;
            assert!(pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut()).is_null());
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Negative: invalid decimal string -> ERROR_INVALID_DATA; both null -> ERROR_INVALID_PARAMETER.
            let bad = to_wide_z("12xyz");
            assert!(pSetupDirectoryIdToPath(bad.as_ptr(), null_mut(), null(), null(), null_mut()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert!(pSetupDirectoryIdToPath(null(), null_mut(), null(), null(), null_mut()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            _user.clear();
            id_val = 53;
            assert!(pSetupDirectoryIdToPath(null(), &mut id_val, null(), null(), null_mut()).is_null());
        }
    }

    #[test]
    fn get_version_datum_queries_real_guest_inf_version_node_and_handles_unaligned_io() {
        let dir = TempDirGuard::new("inf");
        let _mount = scoped_mount_for_test(r"Q:\Paths75", &dir.0);
        let inf_text = concat!(
            "[Version]\r\n",
            "Signature=\"$Windows NT$\"\r\n",
            "Class=Display\r\n",
            "ClassGUID={4d36e968-e325-11ce-bfc1-08002be10318}\r\n",
            "Provider=%VendorName%\r\n",
            "DriverVer=03/20/2025,2.4.6.8\r\n",
            "[Strings]\r\n",
            "VendorName=\"Paths75 Graphics\"\r\n",
        );
        fs::write(dir.0.join("sample.inf"), inf_text.as_bytes()).unwrap();

        unsafe {
            let inf_path = to_wide_z(r"Q:\Paths75\sample.inf");
            let mut err_line = 0u32;
            let hinf = SetupOpenInfFileW(inf_path.as_ptr(), null(), INF_STYLE_WIN4, &mut err_line);
            assert_ne!(hinf, INVALID_HANDLE_VALUE);

            // Extract real [Version] metadata via SetupGetInfInformationW + SetupQueryInfVersionInformationW.
            let mut info_bytes = 0u32;
            assert_eq!(
                SetupGetInfInformationW(
                    hinf.cast(),
                    INFINFO_INF_SPEC_IS_HINF,
                    null_mut(),
                    0,
                    &mut info_bytes,
                ),
                TRUE
            );
            let mut info_buf = vec![0u8; info_bytes as usize];
            assert_eq!(
                SetupGetInfInformationW(
                    hinf.cast(),
                    INFINFO_INF_SPEC_IS_HINF,
                    info_buf.as_mut_ptr(),
                    info_bytes,
                    &mut info_bytes,
                ),
                TRUE
            );

            let mut keys_len = 0u32;
            assert_eq!(
                SetupQueryInfVersionInformationW(
                    info_buf.as_ptr(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    &mut keys_len,
                ),
                TRUE
            );
            let mut keys_msz = vec![0u16; keys_len as usize];
            assert_eq!(
                SetupQueryInfVersionInformationW(
                    info_buf.as_ptr(),
                    0,
                    null(),
                    keys_msz.as_mut_ptr(),
                    keys_len,
                    &mut keys_len,
                ),
                TRUE
            );

            // Pack real (key\0value\0) pairs into an odd-aligned DataBlock and odd-aligned INF_VERSION_NODE.
            let mut data_block_units: Vec<u16> = Vec::new();
            let mut datum_count: u16 = 0;
            let mut pos = 0usize;
            while pos < keys_msz.len() && keys_msz[pos] != 0 {
                let rel = keys_msz[pos..]
                    .iter()
                    .position(|&u| u == 0)
                    .unwrap_or(keys_msz.len() - pos);
                let key_slice = &keys_msz[pos..pos + rel];
                let mut key_z = key_slice.to_vec();
                key_z.push(0);
                pos += rel + 1;

                let mut val_len = 0u32;
                assert_eq!(
                    SetupQueryInfVersionInformationW(
                        info_buf.as_ptr(),
                        0,
                        key_z.as_ptr(),
                        null_mut(),
                        0,
                        &mut val_len,
                    ),
                    TRUE
                );
                let mut val_z = vec![0u16; val_len as usize];
                assert_eq!(
                    SetupQueryInfVersionInformationW(
                        info_buf.as_ptr(),
                        0,
                        key_z.as_ptr(),
                        val_z.as_mut_ptr(),
                        val_len,
                        &mut val_len,
                    ),
                    TRUE
                );
                data_block_units.extend_from_slice(&key_z);
                data_block_units.extend_from_slice(&val_z);
                datum_count += 1;
            }
            assert!(datum_count >= 5);

            let mut raw_data = vec![0xa5u8; 1 + data_block_units.len() * 2 + 1];
            let odd_data = raw_data.as_mut_ptr().add(1).cast::<u16>();
            for (i, &u) in data_block_units.iter().enumerate() {
                odd_data.add(i).write_unaligned(u);
            }

            let mut raw_node = vec![0x5au8; 1 + size_of::<InfVersionNode>() + 1];
            let node_ptr = raw_node.as_mut_ptr().add(1);
            node_ptr
                .add(VERSION_NODE_DATA_BLOCK_OFF)
                .cast::<LPCWSTR>()
                .write_unaligned(odd_data);
            let size = node_ptr.add(offset_of!(InfVersionNode, data_size)).cast::<u32>();
            size.write_unaligned((data_block_units.len() * 2) as u32);
            node_ptr
                .add(VERSION_NODE_DATUM_COUNT_OFF)
                .cast::<u16>()
                .write_unaligned(datum_count);

            // Positive: case-insensitive lookup returns direct pointer inside odd_data.
            let q_prov = to_wide_z("provider");
            let p_prov = pSetupGetVersionDatum(node_ptr, q_prov.as_ptr());
            assert!(!p_prov.is_null());
            assert!((p_prov as usize) >= (odd_data as usize));
            assert!((p_prov as usize) < (odd_data as usize) + data_block_units.len() * 2);
            assert_eq!(from_wide(p_prov), "Paths75 Graphics");

            let q_guid = to_wide_z("CLASSGUID");
            let p_guid = pSetupGetVersionDatum(node_ptr, q_guid.as_ptr());
            assert_eq!(from_wide(p_guid), "{4d36e968-e325-11ce-bfc1-08002be10318}");

            let q_ver = to_wide_z("DriverVer");
            let p_ver = pSetupGetVersionDatum(node_ptr, q_ver.as_ptr());
            assert_eq!(from_wide(p_ver), "03/20/2025,2.4.6.8");

            // Negative: absent datum, zero DatumCount, null / unmapped pointers.
            let q_miss = to_wide_z("CatalogFile");
            assert!(pSetupGetVersionDatum(node_ptr, q_miss.as_ptr()).is_null());
            assert!(pSetupGetVersionDatum(null(), q_prov.as_ptr()).is_null());
            assert!(pSetupGetVersionDatum(node_ptr, null()).is_null());
            assert!(pSetupGetVersionDatum(0x1000usize as *const u8, q_prov.as_ptr()).is_null());
            assert!(pSetupGetVersionDatum(node_ptr, 0x1000usize as LPCWSTR).is_null());
            size.write_unaligned(u32::from(datum_count) * 4);
            assert!(pSetupGetVersionDatum(node_ptr, q_prov.as_ptr()).is_null());
            size.write_unaligned((data_block_units.len() * 2) as u32);

            node_ptr
                .add(VERSION_NODE_DATUM_COUNT_OFF)
                .cast::<u16>()
                .write_unaligned(0);
            assert!(pSetupGetVersionDatum(node_ptr, q_prov.as_ptr()).is_null());
            assert_eq!((raw_node[0], *raw_node.last().unwrap()), (0x5a, 0x5a));
            assert_eq!((raw_data[0], *raw_data.last().unwrap()), (0xa5, 0xa5));

            SetupCloseInfFile(hinf);
        }
    }
}
