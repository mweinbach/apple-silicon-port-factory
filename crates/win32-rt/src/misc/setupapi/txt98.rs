//! Retail-verified guest-local `setupapi.dll` legacy MultiSz append,
//! text-file reader, and driver-signing policy exports replacing Wine 12
//! `db/wine12_exports.tsv` stub rows:
//! - `pSetupAppendStringToMultiSz`
//! - `AppendStringToMultiSz`
//! - `ReadAsciiOrUnicodeTextFile`
//! - `DestroyTextFileReadBuffer`
//! - `GetCurrentDriverSigningPolicy`
//!
//! # Static retail ABI evidence
//! Verified via read-only PE/CodeView header parsing, PDB `S_PUB32` +
//! `OMAP_FROM_SRC` symbol resolution, and `llvm-objdump -d --no-show-raw-insn`
//! against Microsoft Symbol Server (MSDL) retail binaries downloaded into
//! isolated scratch directories (never executed or copied):
//! - **Windows XP SP3 x86 `setupapi.dll` (`5.1.2600.5512`)**: PE32 `0x014c`,
//!   `ImageBase 0x77920000`, `TimeDateStamp 0x4802a10b`, `SizeOfImage 0xf3000`,
//!   MSDL key `4802A10Bf3000`, SHA-256
//!   `b1c5a16a73250dea900ff6ece71f604e2411b4fdfd497564beb7d867a75640bf`, with
//!   matching **`setupapi.pdb`** (`GUID 9D52182415AA4179960B37F4C694F90D`,
//!   `age 2`, SHA-256
//!   `c5c1a2a4fdb349604721959e67d7780fa0a7b8f068a550eaa79f1a37ed8f0576`).
//! - **Windows 10 10240 x64 `setupapi.dll` (`10.0.10240.16384`)**: PE32+
//!   `0x8664`, `ImageBase 0x180000000`, `TimeDateStamp 0x559f3b77`,
//!   `SizeOfImage 0x1c5000`, MSDL key `559F3B771c5000`, SHA-256
//!   `803c191d73e0630a05e7c2278d4e9c825e06f92168cf7c48b8f256be5d860223`, with
//!   matching **`setupapi.pdb`** (`GUID E4B4F7CBB4BD4B73949B15C82DB5BA68`,
//!   `age 1`, SHA-256
//!   `df8c8de4dbd00bdbd1dc1be6c98bf5346d0de096bab16490424029d2774511fb`), plus
//!   **Windows 7 SP1 x64 `setupapi.pdb`** (`59FE89504C234732A39999043CA804FE2`,
//!   SHA-256
//!   `2cc60eb08d30de7f5f5c2412cdb61aa6e2c15d7dfc4b567e7ff5884185a79bc5`).
//!
//! ## Verified entry points
//! - `pSetupAppendStringToMultiSz` (XP SP3 ord `#535`, RVA `0x6e77b`,
//!   `_pSetupAppendStringToMultiSz@24` -> `__AppendStringToMultiSz@24` at RVA
//!   `0x6e3a9`; corroborated on x64 by Win7 SP1 `0x8b9d4` and Win10 10240
//!   `0x9a0d8`) and legacy unprefixed alias `AppendStringToMultiSz`:
//!   `DWORD WINAPI pSetupAppendStringToMultiSz(HKEY Key, PCWSTR SubKeyName, DEVINST DevInst, PCWSTR ValueName, PCWSTR String, BOOL AllowDuplicates)`.
//!   Rejects NULL or empty `String` with `ERROR_INVALID_PARAMETER` (`87`).
//!   When `SubKeyName` is non-NULL and non-empty, opens/creates `SubKeyName`
//!   under `Key`, reads/writes the `REG_MULTI_SZ` value `ValueName`, and closes
//!   the subkey. Otherwise, when `DevInst != 0` and `ValueName` matches
//!   `_InfRegValToDevRegProp` (`0x7799eab8`), routes through
//!   `CM_Get_DevNode_Registry_PropertyW` / `CM_Set_DevNode_Registry_PropertyW`
//!   (mapping `CR_NO_SUCH_VALUE` to empty, `CR_INVALID_DEVNODE` /
//!   `CR_NO_SUCH_DEVNODE` to `ERROR_NO_SUCH_DEVINST` `0xE000020B`, and non-
//!   `REG_MULTI_SZ` or other errors to `ERROR_INVALID_DATA`); otherwise reads
//!   and writes `ValueName` directly on `Key`. When `AllowDuplicates == FALSE`,
//!   case-insensitively deduplicates via `_wcsicmp` and returns `ERROR_SUCCESS`
//!   without rewriting on match.
//! - `ReadAsciiOrUnicodeTextFile` (XP SP3 internal `_ReadAsciiOrUnicodeTextFile@12`,
//!   RVA `0x52821`, VA `0x77972821..0x7797299a`, paired with
//!   `_pSetupMapFileForRead@16` at RVA `0x112a4` and
//!   `_pSetupUnmapAndCloseFile@12` at RVA `0x6f263`):
//!   `DWORD WINAPI ReadAsciiOrUnicodeTextFile(HANDLE FileHandle, PTEXTFILE_READ_BUFFER Result, PVOID LogContext)`.
//!   Maps `FileHandle` read-only (`CreateFileMappingW` + `MapViewOfFile`,
//!   closing `FileHandle` on mapping failure). Detects UTF-16LE via `0xFEFF`
//!   BOM (stripping the 2-byte BOM) or `IsTextUnicode(ptr, len, NULL)`. On
//!   Unicode, transfers ownership of the file/mapping/view to `Result`
//!   (`TextBuffer`, `TextBufferSize` in `WCHAR`s, `FileHandle`, `MappingHandle`,
//!   `BaseAddress`). On ANSI, allocates a `MyMalloc` UTF-16 buffer, converts
//!   via `MultiByteToWideChar(CP_ACP, MB_PRECOMPOSED, ...)`, shrinks via
//!   `MyRealloc`, writes `TextBuffer`, `TextBufferSize`, and
//!   `FileHandle = INVALID_HANDLE_VALUE`, and unmaps/closes the file.
//! - `DestroyTextFileReadBuffer` (XP SP3 internal `_DestroyTextFileReadBuffer@4`,
//!   RVA `0x529bd`, VA `0x779729bd..0x779729e8`):
//!   `BOOL WINAPI DestroyTextFileReadBuffer(PTEXTFILE_READ_BUFFER ReadBuffer)`.
//!   When `FileHandle != INVALID_HANDLE_VALUE`, calls `UnmapAndCloseFile` and
//!   returns its `BOOL` result. When `FileHandle == INVALID_HANDLE_VALUE`,
//!   releases `MyMalloc`-owned `TextBuffer` via `MyFree` and returns `TRUE`.
//! - `GetCurrentDriverSigningPolicy` (verified against XP SP3 ord `#547`
//!   `pSetupGetCurrentDriverSigningPolicy` at RVA `0x543fd`,
//!   `_pSetupGetCurrentDriverSigningPolicy@4`, VA `0x779743fd..0x77974558`,
//!   `_pSetupGetRealSystemTime@4` at RVA `0x690b1`, and Win10 10240 x64 ord
//!   `#623` at RVA `0x7c5b0`):
//!   `DWORD WINAPI GetCurrentDriverSigningPolicy(BOOL IsDriver)`.
//!   Returns `DRIVERSIGN_BLOCKING` (`2`) immediately when
//!   `SetupGetNonInteractiveMode()` is enabled (`GlobalSetupFlags & 0x4`).
//!   Otherwise evaluates the guest-local HKLM system policy
//!   (`HKLM\Software\Microsoft\{Driver,Non-Driver} Signing\Policy`,
//!   `REG_BINARY` byte 0 in `0..=2`, default `1` for driver / `0` for
//!   non-driver) and HKCU user policy (Group Policy
//!   `HKCU\Software\Policies\Microsoft\Windows NT\{Driver,Non-Driver} Signing\BehaviorOnFailedVerify`
//!   `REG_DWORD`, falling back to
//!   `HKCU\Software\Microsoft\{Driver,Non-Driver} Signing\Policy` `REG_DWORD`,
//!   default `0`), returning the more restrictive `max(system, user)`.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{offset_of, size_of};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::ptr::{null, null_mut};

use crate::advapi32::{
    IsTextUnicode, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW,
};
use crate::kernel32::file::{CreateFileMappingW, GetFileSizeEx, MapViewOfFile};
use crate::kernel32::memory::{read_terminated_bytes, PAGE_READONLY};
use crate::kernel32::string::MultiByteToWideChar;
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::err::{
    ERROR_INVALID_DATA, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_SUCCESS,
};
use crate::types::{BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPVOID, LPWSTR, TRUE};
use crate::ucrt::string::_wcsicmp;

use super::cfgmgr::{
    accessible, CM_Get_DevNode_Registry_PropertyW, CM_Set_DevNode_Registry_PropertyW,
};
use super::read_only::UnmapAndCloseFile;
use super::retail::{QueryMultiSzValueToArray, SetArrayToMultiSzValue};
use super::set_err;
use super::strings::{MyFree, MyMalloc, MyRealloc, SetupGetNonInteractiveMode};
use super::text71::FreeStringArray;

const MAX_WIDE_SCAN: usize = 32_768;
const MAX_MULTISZ_BYTES: u32 = 4 * 1024 * 1024;
const MAX_TEXT_FILE_BYTES: u32 = 128 * 1024 * 1024;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const FILE_MAP_READ: u32 = 4;
const CP_ACP: u32 = 0;
const MB_PRECOMPOSED: u32 = 1;

const ERROR_FILE_TOO_LARGE: u32 = 223;
const ERROR_FILE_INVALID: u32 = 1006;
const ERROR_NO_SUCH_DEVINST: u32 = 0xE000_020B;

const CR_SUCCESS: u32 = 0;
const CR_INVALID_DEVNODE: u32 = 5;
const CR_NO_SUCH_DEVNODE: u32 = 0x0d;
const CR_BUFFER_SMALL: u32 = 0x1a;
const CR_NO_SUCH_VALUE: u32 = 0x25;

const DRIVERSIGN_NONE: u32 = 0;
const DRIVERSIGN_WARNING: u32 = 1;
const DRIVERSIGN_BLOCKING: u32 = 2;

/// Win64 natural-aligned `TEXTFILE_READ_BUFFER` layout (0x28 bytes), widened
/// from the 32-bit XP SP3 layout (`+0x00/+0x04/+0x08/+0x0c/+0x10`) under
/// `setupapi`'s `_WIN64` `pshpack8.h` alignment.
#[repr(C)]
#[allow(dead_code)]
struct TextFileReadBuffer {
    text_buffer: LPCWSTR,
    text_buffer_size: u32,
    file_handle: HANDLE,
    mapping_handle: HANDLE,
    base_address: LPVOID,
}

const TEXTFILE_BUF_SIZE: usize = size_of::<TextFileReadBuffer>();
// The descriptor is guest-writable. Only release an allocation or view
// issued by this API, and never trust substituted handles in a copy.
#[derive(PartialEq, Eq)]
enum TextOwner {
    Heap,
    View { file: usize, mapping: usize, base: usize },
}
static TEXT_OWNERS: LazyLock<Mutex<HashMap<usize, TextOwner>>> = LazyLock::new(Default::default);
const TEXTFILE_OFF_TEXT_BUFFER: usize = offset_of!(TextFileReadBuffer, text_buffer);
const TEXTFILE_OFF_TEXT_BUFFER_SIZE: usize = offset_of!(TextFileReadBuffer, text_buffer_size);
const TEXTFILE_OFF_FILE_HANDLE: usize = offset_of!(TextFileReadBuffer, file_handle);
const TEXTFILE_OFF_MAPPING_HANDLE: usize = offset_of!(TextFileReadBuffer, mapping_handle);
const TEXTFILE_OFF_BASE_ADDRESS: usize = offset_of!(TextFileReadBuffer, base_address);

const _: () = {
    assert!(TEXTFILE_BUF_SIZE == 0x28);
    assert!(TEXTFILE_OFF_TEXT_BUFFER == 0x00);
    assert!(TEXTFILE_OFF_TEXT_BUFFER_SIZE == 0x08);
    assert!(TEXTFILE_OFF_FILE_HANDLE == 0x10);
    assert!(TEXTFILE_OFF_MAPPING_HANDLE == 0x18);
    assert!(TEXTFILE_OFF_BASE_ADDRESS == 0x20);
};

/// Exact non-empty `_InfRegValToDevRegProp` mapping from XP SP3 `setupapi.dll`
/// (`0x7799eab8`): maps registry value names to `CM_DRP_*` property codes.
const INF_REG_VAL_TO_DEV_REG_PROP: &[(&str, u32)] = &[
    ("DeviceDesc", 0x01),
    ("HardwareID", 0x02),
    ("CompatibleIDs", 0x03),
    ("Service", 0x05),
    ("Class", 0x08),
    ("ClassGUID", 0x09),
    ("Driver", 0x0a),
    ("ConfigFlags", 0x0b),
    ("Mfg", 0x0c),
    ("FriendlyName", 0x0d),
    ("LocationInformation", 0x0e),
    ("Capabilities", 0x10),
    ("UINumber", 0x11),
    ("UpperFilters", 0x12),
    ("LowerFilters", 0x13),
    ("Security", 0x19),
    ("DeviceType", 0x1a),
    ("Exclusive", 0x1b),
    ("DeviceCharacteristics", 0x1c),
    ("UINumberDescFormat", 0x1e),
    ("RemovalPolicy", 0x22),
];

unsafe fn read_optional_wide_z(ptr: LPCWSTR) -> Result<Option<Vec<u16>>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, MAX_WIDE_SCAN)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut units = Vec::with_capacity(raw.len() / 2 + 1);
    for pair in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    units.push(0);
    Ok(Some(units))
}

unsafe fn lookup_dev_reg_prop(name_z: &[u16]) -> Option<u32> {
    for &(entry_name, prop_id) in INF_REG_VAL_TO_DEV_REG_PROP {
        let wide = to_wide_z(entry_name);
        if _wcsicmp(wide.as_ptr(), name_z.as_ptr()) == 0 {
            return Some(prop_id);
        }
    }
    None
}

fn split_multisz_bytes(raw: &[u8]) -> Result<Vec<Vec<u16>>, u32> {
    let mut words = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        words.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    let mut items = Vec::new();
    let mut pos = 0usize;
    while pos < words.len() {
        if words[pos] == 0 {
            return Ok(items);
        }
        let Some(rel) = words[pos..].iter().position(|&u| u == 0) else {
            return Err(ERROR_INVALID_DATA);
        };
        let mut s = Vec::with_capacity(rel + 1);
        s.extend_from_slice(&words[pos..pos + rel]);
        s.push(0);
        items.push(s);
        pos += rel + 1;
    }
    Ok(items)
}

unsafe fn query_dev_reg_prop_multisz(dev_inst: u32, prop_id: u32) -> Result<Vec<Vec<u16>>, u32> {
    let mut ty = 0u32;
    let mut size = 0u32;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let cr = CM_Get_DevNode_Registry_PropertyW(
            dev_inst,
            prop_id,
            &mut ty,
            if buf.is_empty() {
                null_mut()
            } else {
                buf.as_mut_ptr()
            },
            &mut size,
            0,
        );
        match cr {
            CR_SUCCESS => {
                if ty != REG_MULTI_SZ {
                    return Err(ERROR_INVALID_DATA);
                }
                let used = (size as usize).min(buf.len());
                if used == 0 {
                    return Ok(Vec::new());
                }
                return split_multisz_bytes(&buf[..used]);
            }
            CR_NO_SUCH_VALUE => return Ok(Vec::new()),
            CR_INVALID_DEVNODE | CR_NO_SUCH_DEVNODE => return Err(ERROR_NO_SUCH_DEVINST),
            CR_BUFFER_SMALL => {
                if size == 0 || size > MAX_MULTISZ_BYTES {
                    return Err(ERROR_NOT_ENOUGH_MEMORY);
                }
                buf.resize(size as usize, 0);
            }
            _ => return Err(ERROR_INVALID_DATA),
        }
    }
}

unsafe fn set_dev_reg_prop_multisz(dev_inst: u32, prop_id: u32, items: &[Vec<u16>]) -> u32 {
    let mut bytes: Vec<u8> = Vec::new();
    if items.is_empty() {
        bytes.extend_from_slice(&[0u8; 4]);
    } else {
        for item in items {
            let content = match item.iter().position(|&u| u == 0) {
                Some(idx) => &item[..idx],
                None => item.as_slice(),
            };
            if content.is_empty() {
                return ERROR_INVALID_DATA;
            }
            for &u in content {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
            bytes.extend_from_slice(&[0u8, 0u8]);
        }
        bytes.extend_from_slice(&[0u8, 0u8]);
    }
    let Ok(len) = u32::try_from(bytes.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    match CM_Set_DevNode_Registry_PropertyW(dev_inst, prop_id, bytes.as_ptr(), len, 0) {
        CR_SUCCESS => ERROR_SUCCESS,
        CR_INVALID_DEVNODE | CR_NO_SUCH_DEVNODE => ERROR_NO_SUCH_DEVINST,
        _ => ERROR_INVALID_DATA,
    }
}

// ============================================================================
// pSetupAppendStringToMultiSz / AppendStringToMultiSz
// ============================================================================

/// Append a UTF-16 string to a `REG_MULTI_SZ` registry value (or device-node
/// registry property when `subkey_name` is NULL/empty and `dev_inst != 0` with
/// a recognized `_InfRegValToDevRegProp` value name), optionally deduplicating
/// case-insensitively when `allow_duplicates == FALSE`.
pub unsafe extern "win64" fn pSetupAppendStringToMultiSz(
    key: HANDLE,
    subkey_name: LPCWSTR,
    dev_inst: u32,
    value_name: LPCWSTR,
    string: LPCWSTR,
    allow_duplicates: BOOL,
) -> u32 {
    let string_units = match read_optional_wide_z(string) {
        Ok(Some(u)) if u.first().copied().unwrap_or(0) != 0 => u,
        _ => return ERROR_INVALID_PARAMETER,
    };
    let subkey_units = match read_optional_wide_z(subkey_name) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let val_units = match read_optional_wide_z(value_name) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let has_subkey = subkey_units
        .as_ref()
        .is_some_and(|u| u.first().copied().unwrap_or(0) != 0);
    let has_val_name = val_units
        .as_ref()
        .is_some_and(|u| u.first().copied().unwrap_or(0) != 0);

    // Subkey absent + DevInst non-zero + ValueName in _InfRegValToDevRegProp -> CM property route.
    if !has_subkey && dev_inst != 0 && has_val_name {
        if let Some(prop_id) = lookup_dev_reg_prop(val_units.as_ref().unwrap()) {
            let mut items = match query_dev_reg_prop_multisz(dev_inst, prop_id) {
                Ok(v) => v,
                Err(e) => return e,
            };
            if allow_duplicates == FALSE
                && items
                    .iter()
                    .any(|entry| _wcsicmp(entry.as_ptr(), string_units.as_ptr()) == 0)
            {
                return ERROR_SUCCESS;
            }
            items.push(string_units);
            return set_dev_reg_prop_multisz(dev_inst, prop_id, &items);
        }
    }

    let (target_key, close_target) = if has_subkey {
        let mut created: HANDLE = null_mut();
        let mut disp = 0u32;
        let rc = RegCreateKeyExW(
            key,
            subkey_units.as_ref().unwrap().as_ptr(),
            0,
            null_mut(),
            0,
            KEY_READ | KEY_SET_VALUE,
            null_mut(),
            &mut created,
            &mut disp,
        );
        if rc != ERROR_SUCCESS {
            return rc;
        }
        (created, true)
    } else {
        (key, false)
    };

    let val_ptr = val_units.as_ref().map_or(null(), |v| v.as_ptr());
    let mut arr: *mut LPWSTR = null_mut();
    let mut count = 0u32;
    let query_rc = QueryMultiSzValueToArray(target_key, null(), val_ptr, &mut arr, &mut count, FALSE);
    if query_rc != ERROR_SUCCESS {
        if close_target {
            RegCloseKey(target_key);
        }
        return query_rc;
    }

    let mut duplicate = false;
    if allow_duplicates == FALSE {
        for i in 0..count as usize {
            let existing = arr.add(i).read_unaligned();
            if !existing.is_null() && _wcsicmp(existing, string_units.as_ptr()) == 0 {
                duplicate = true;
                break;
            }
        }
    }

    let status = if duplicate {
        ERROR_SUCCESS
    } else {
        let mut next_ptrs: Vec<LPCWSTR> = Vec::with_capacity(count as usize + 1);
        for i in 0..count as usize {
            next_ptrs.push(arr.add(i).read_unaligned() as LPCWSTR);
        }
        next_ptrs.push(string_units.as_ptr());
        SetArrayToMultiSzValue(
            target_key,
            null(),
            val_ptr,
            next_ptrs.as_ptr(),
            next_ptrs.len() as u32,
        )
    };

    FreeStringArray(arr, count);
    if close_target {
        RegCloseKey(target_key);
    }
    status
}

/// Legacy Windows 2000 unprefixed alias for `pSetupAppendStringToMultiSz`.
pub unsafe extern "win64" fn AppendStringToMultiSz(
    key: HANDLE,
    subkey_name: LPCWSTR,
    dev_inst: u32,
    value_name: LPCWSTR,
    string: LPCWSTR,
    allow_duplicates: BOOL,
) -> u32 {
    pSetupAppendStringToMultiSz(
        key,
        subkey_name,
        dev_inst,
        value_name,
        string,
        allow_duplicates,
    )
}

// ============================================================================
// ReadAsciiOrUnicodeTextFile / DestroyTextFileReadBuffer
// ============================================================================

/// Read an open file handle containing ANSI or UTF-16LE text into a Win64
/// `TEXTFILE_READ_BUFFER` (`0x28` bytes), returning a Win32 error code.
///
/// Ownership follows retail XP SP3 (`_ReadAsciiOrUnicodeTextFile@12` RVA
/// `0x52821`):
/// - On Unicode input, ownership of `file_handle`, the read-only mapping, and
///   the mapped view transfers into `result` (released later by
///   `DestroyTextFileReadBuffer`).
/// - On ANSI input, `file_handle` is unmapped and closed before returning, and
///   `result->TextBuffer` holds a `MyMalloc`-owned UTF-16 conversion with
///   `result->FileHandle = INVALID_HANDLE_VALUE`.
/// - On mapping/conversion failure, `file_handle` is closed (when valid) and
///   `result` is left unmodified.
pub unsafe extern "win64" fn ReadAsciiOrUnicodeTextFile(
    file_handle: HANDLE,
    result: *mut u8,
    _log_context: LPVOID,
) -> u32 {
    if result.is_null() || !accessible(result as usize, TEXTFILE_BUF_SIZE, true) {
        return ERROR_INVALID_PARAMETER;
    }
    if file_handle.is_null() || file_handle == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_HANDLE;
    }

    let mut file_len = 0i64;
    if GetFileSizeEx(file_handle, &mut file_len) == FALSE {
        let code = last_error();
        CloseHandle(file_handle);
        return if code != 0 {
            code
        } else {
            ERROR_INVALID_HANDLE
        };
    }
    if file_len < 0 || file_len > MAX_TEXT_FILE_BYTES as i64 {
        CloseHandle(file_handle);
        return ERROR_FILE_TOO_LARGE;
    }
    let file_size = file_len as u32;

    let mapping = CreateFileMappingW(file_handle, null_mut(), PAGE_READONLY, 0, file_size, null());
    if mapping.is_null() {
        let code = last_error();
        CloseHandle(file_handle);
        return if code != 0 { code } else { ERROR_FILE_INVALID };
    }
    let base_addr = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, file_size as usize);
    if base_addr.is_null() {
        let code = last_error();
        CloseHandle(mapping);
        CloseHandle(file_handle);
        return if code != 0 {
            code
        } else {
            ERROR_NOT_ENOUGH_MEMORY
        };
    }

    let mut data_ptr = base_addr.cast::<u8>();
    let mut byte_count = file_size;
    let is_unicode = if byte_count >= 2 && data_ptr.cast::<u16>().read_unaligned() == 0xFEFF {
        data_ptr = data_ptr.add(2);
        byte_count -= 2;
        true
    } else {
        IsTextUnicode(data_ptr.cast(), byte_count as i32, null_mut()) != FALSE
    };

    if is_unicode {
        TEXT_OWNERS.lock().unwrap().insert(data_ptr as usize, TextOwner::View {
            file: file_handle as usize,
            mapping: mapping as usize,
            base: base_addr as usize,
        });
        result
            .add(TEXTFILE_OFF_TEXT_BUFFER)
            .cast::<LPCWSTR>()
            .write_unaligned(data_ptr.cast::<u16>() as LPCWSTR);
        result
            .add(TEXTFILE_OFF_TEXT_BUFFER_SIZE)
            .cast::<u32>()
            .write_unaligned(byte_count >> 1);
        result
            .add(TEXTFILE_OFF_FILE_HANDLE)
            .cast::<HANDLE>()
            .write_unaligned(file_handle);
        result
            .add(TEXTFILE_OFF_MAPPING_HANDLE)
            .cast::<HANDLE>()
            .write_unaligned(mapping);
        result
            .add(TEXTFILE_OFF_BASE_ADDRESS)
            .cast::<LPVOID>()
            .write_unaligned(base_addr);
        return ERROR_SUCCESS;
    }

    let Some(alloc_bytes) = byte_count.checked_mul(2) else {
        UnmapAndCloseFile(file_handle, mapping, base_addr);
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let wide_buf = MyMalloc(alloc_bytes).cast::<u16>();
    if wide_buf.is_null() {
        UnmapAndCloseFile(file_handle, mapping, base_addr);
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let converted = MultiByteToWideChar(
        CP_ACP,
        MB_PRECOMPOSED,
        data_ptr,
        byte_count as i32,
        wide_buf,
        byte_count as i32,
    );
    if converted <= 0 {
        let code = last_error();
        MyFree(wide_buf.cast());
        UnmapAndCloseFile(file_handle, mapping, base_addr);
        return if code != 0 {
            code
        } else {
            ERROR_INVALID_DATA
        };
    }

    let final_bytes = (converted as u32).saturating_mul(2);
    let shrunk = MyRealloc(wide_buf.cast(), final_bytes).cast::<u16>();
    let final_buf = if !shrunk.is_null() { shrunk } else { wide_buf };
    TEXT_OWNERS.lock().unwrap().insert(final_buf as usize, TextOwner::Heap);

    result
        .add(TEXTFILE_OFF_TEXT_BUFFER)
        .cast::<LPCWSTR>()
        .write_unaligned(final_buf as LPCWSTR);
    result
        .add(TEXTFILE_OFF_TEXT_BUFFER_SIZE)
        .cast::<u32>()
        .write_unaligned(converted as u32);
    result
        .add(TEXTFILE_OFF_FILE_HANDLE)
        .cast::<HANDLE>()
        .write_unaligned(INVALID_HANDLE_VALUE);

    UnmapAndCloseFile(file_handle, mapping, base_addr);
    ERROR_SUCCESS
}

/// Release a `TEXTFILE_READ_BUFFER` populated by `ReadAsciiOrUnicodeTextFile`.
pub unsafe extern "win64" fn DestroyTextFileReadBuffer(read_buffer: *mut u8) -> BOOL {
    if read_buffer.is_null() || !accessible(read_buffer as usize, TEXTFILE_BUF_SIZE, false) {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let desc = read_buffer.cast::<TextFileReadBuffer>().read_unaligned();
    let ptr = desc.text_buffer as usize;
    let expected = if desc.file_handle == INVALID_HANDLE_VALUE {
        TextOwner::Heap
    } else {
        TextOwner::View {
            file: desc.file_handle as usize,
            mapping: desc.mapping_handle as usize,
            base: desc.base_address as usize,
        }
    };
    let owner = {
        let mut owners = TEXT_OWNERS.lock().unwrap();
        if owners.get(&ptr) != Some(&expected) {
            set_err(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        owners.remove(&ptr).unwrap()
    };
    match owner {
        TextOwner::View { file, mapping, base } => {
            UnmapAndCloseFile(file as HANDLE, mapping as HANDLE, base as LPVOID)
        }
        TextOwner::Heap => {
            MyFree(ptr as LPVOID);
            TRUE
        }
    }
}

// ============================================================================
// GetCurrentDriverSigningPolicy
// ============================================================================

unsafe fn query_hkcu_policy_dword(subkey: &str, value: &str) -> Option<u32> {
    let sub_w = to_wide_z(subkey);
    let val_w = to_wide_z(value);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let mut ty = 0u32;
    let mut raw = [0u8; 4];
    let mut len = 4u32;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(hkey);
    if rc == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        let v = u32::from_le_bytes(raw);
        if v <= DRIVERSIGN_BLOCKING {
            return Some(v);
        }
    }
    None
}

unsafe fn query_hklm_policy_binary(subkey: &str, default_policy: u32) -> u32 {
    let sub_w = to_wide_z(subkey);
    let val_w = to_wide_z("Policy");
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return default_policy;
    }
    let mut ty = 0u32;
    let mut raw = [0u8; 4];
    let mut len = 4u32;
    let rc = RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(hkey);
    if rc == ERROR_SUCCESS && ty == REG_BINARY && len >= 1 {
        let v = raw[0] as u32;
        if v <= DRIVERSIGN_BLOCKING {
            return v;
        }
    }
    default_policy
}

/// Query the active guest driver-signing (`is_driver != FALSE`) or
/// non-driver-signing (`is_driver == FALSE`) enforcement policy (`0` = ignore,
/// `1` = warn, `2` = block).
pub unsafe extern "win64" fn GetCurrentDriverSigningPolicy(is_driver: BOOL) -> u32 {
    if SetupGetNonInteractiveMode() != FALSE {
        return DRIVERSIGN_BLOCKING;
    }

    let (sys_path, gpo_path, default_sys) = if is_driver != FALSE {
        (
            r"Software\Microsoft\Driver Signing",
            r"Software\Policies\Microsoft\Windows NT\Driver Signing",
            DRIVERSIGN_WARNING,
        )
    } else {
        (
            r"Software\Microsoft\Non-Driver Signing",
            r"Software\Policies\Microsoft\Windows NT\Non-Driver Signing",
            DRIVERSIGN_NONE,
        )
    };

    let system_policy = query_hklm_policy_binary(sys_path, default_sys);
    let user_policy = query_hkcu_policy_dword(gpo_path, "BehaviorOnFailedVerify")
        .or_else(|| query_hkcu_policy_dword(sys_path, "Policy"))
        .unwrap_or(DRIVERSIGN_NONE);

    system_policy.max(user_policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::file::CreateFileW;
    use crate::misc::setupapi::devices::{
        SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDestroyDeviceInfoList,
        SetupDiRegisterDeviceInfo, SetupDiRemoveDevice,
    };
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::misc::setupapi::strings::SetupSetNonInteractiveMode;
    use crate::strings::from_wide;

    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    const KEY_WRITE: u32 = 0x0002_0006;

    struct RegValueGuard {
        root: HANDLE,
        subkey: String,
        value: String,
        saved: Option<(u32, Vec<u8>)>,
    }

    impl RegValueGuard {
        unsafe fn save(root: HANDLE, subkey: &str, value: &str) -> Self {
            let sub_w = to_wide_z(subkey);
            let val_w = to_wide_z(value);
            let mut hkey: HANDLE = null_mut();
            let mut saved = None;
            if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) == ERROR_SUCCESS {
                let mut ty = 0u32;
                let mut len = 0u32;
                if RegQueryValueExW(hkey, val_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len)
                    == ERROR_SUCCESS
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
                root,
                subkey: subkey.to_string(),
                value: value.to_string(),
                saved,
            }
        }
    }

    impl Drop for RegValueGuard {
        fn drop(&mut self) {
            unsafe {
                let sub_w = to_wide_z(&self.subkey);
                let val_w = to_wide_z(&self.value);
                let mut hkey: HANDLE = null_mut();
                match &self.saved {
                    Some((ty, data)) => {
                        let mut disp = 0u32;
                        if RegCreateKeyExW(
                            self.root,
                            sub_w.as_ptr(),
                            0,
                            null_mut(),
                            0,
                            KEY_WRITE,
                            null_mut(),
                            &mut hkey,
                            &mut disp,
                        ) == ERROR_SUCCESS
                        {
                            RegSetValueExW(
                                hkey,
                                val_w.as_ptr(),
                                0,
                                *ty,
                                data.as_ptr(),
                                data.len() as u32,
                            );
                            RegCloseKey(hkey);
                        }
                    }
                    None => {
                        if RegOpenKeyExW(self.root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey)
                            == ERROR_SUCCESS
                        {
                            RegDeleteValueW(hkey, val_w.as_ptr());
                            RegCloseKey(hkey);
                        }
                    }
                }
            }
        }
    }

    struct NonInteractiveGuard(BOOL);

    impl NonInteractiveGuard {
        unsafe fn new() -> Self {
            Self(SetupGetNonInteractiveMode())
        }
    }

    impl Drop for NonInteractiveGuard {
        fn drop(&mut self) {
            unsafe {
                SetupSetNonInteractiveMode(self.0);
            }
        }
    }

    unsafe fn set_reg_value(root: HANDLE, subkey: &str, value: &str, ty: u32, data: &[u8]) {
        let sub_w = to_wide_z(subkey);
        let val_w = to_wide_z(value);
        let mut hkey: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            RegCreateKeyExW(
                root,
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
                data.as_ptr(),
                data.len() as u32
            ),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
    }

    unsafe fn delete_reg_value(root: HANDLE, subkey: &str, value: &str) {
        let sub_w = to_wide_z(subkey);
        let val_w = to_wide_z(value);
        let mut hkey: HANDLE = null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    unsafe fn read_multisz_array(root: HANDLE, subkey: &str, value: &str) -> Vec<String> {
        let sub_w = to_wide_z(subkey);
        let val_w = to_wide_z(value);
        let mut arr: *mut LPWSTR = null_mut();
        let mut count = 0u32;
        assert_eq!(
            QueryMultiSzValueToArray(root, sub_w.as_ptr(), val_w.as_ptr(), &mut arr, &mut count, TRUE),
            ERROR_SUCCESS
        );
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            out.push(from_wide(arr.add(i).read_unaligned()));
        }
        FreeStringArray(arr, count);
        out
    }

    #[test]
    fn append_string_to_multisz_registry_dedup_duplicates_and_errors() {
        unsafe {
            let subkey = r"Software\PortTxt98AppendReg";
            let sub_w = to_wide_z(subkey);
            let val_w = to_wide_z("Filters");
            let empty_w = to_wide_z("");

            // Reject NULL/empty string.
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    null(),
                    FALSE,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    empty_w.as_ptr(),
                    TRUE,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Create subkey + append initial string via pSetupAppendStringToMultiSz.
            let first = to_wide_z("AlphaFilter");
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    first.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            // Case-insensitive duplicate is suppressed when AllowDuplicates == FALSE.
            let dup = to_wide_z("alphafilter");
            assert_eq!(
                AppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    dup.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_multisz_array(HKEY_CURRENT_USER, subkey, "Filters"),
                vec!["AlphaFilter"]
            );

            // Distinct string appends, and AllowDuplicates == TRUE appends duplicate.
            let second = to_wide_z("BetaFilter");
            assert_eq!(
                AppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    second.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    val_w.as_ptr(),
                    dup.as_ptr(),
                    TRUE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_multisz_array(HKEY_CURRENT_USER, subkey, "Filters"),
                vec!["AlphaFilter", "BetaFilter", "alphafilter"]
            );

            // Unaligned UTF-16 input string with direct HKEY (SubKeyName == NULL).
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    KEY_READ | KEY_SET_VALUE,
                    &mut hkey
                ),
                ERROR_SUCCESS
            );
            let gamma = to_wide_z("GammaFilter");
            let mut raw = vec![0xA5u8; 1 + gamma.len() * 2 + 1];
            for (i, u) in gamma.iter().enumerate() {
                raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let odd_ptr = raw.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                pSetupAppendStringToMultiSz(hkey, null(), 0, val_w.as_ptr(), odd_ptr, FALSE),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_multisz_array(HKEY_CURRENT_USER, subkey, "Filters"),
                vec!["AlphaFilter", "BetaFilter", "alphafilter", "GammaFilter"]
            );

            // Non-REG_MULTI_SZ value returns ERROR_INVALID_DATA without overwriting.
            let dw_val = to_wide_z("DwordVal");
            let dw_bytes = 42u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, dw_val.as_ptr(), 0, REG_DWORD, dw_bytes.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    hkey,
                    null(),
                    0,
                    dw_val.as_ptr(),
                    first.as_ptr(),
                    FALSE,
                ),
                ERROR_INVALID_DATA
            );
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, sub_w.as_ptr());
        }
    }

    #[test]
    fn append_string_to_multisz_routes_devinst_properties() {
        unsafe {
            let class_guid: [u8; 16] = [
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
                0xff, 0x01,
            ];
            let set = SetupDiCreateDeviceInfoList(class_guid.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            let mut dev = [0u8; 32];
            dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            let name = to_wide_z("Txt98MultiSzDev");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    name.as_ptr(),
                    class_guid.as_ptr(),
                    null(),
                    null_mut(),
                    1,
                    dev.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            let devinst = u32::from_le_bytes([dev[20], dev[21], dev[22], dev[23]]);
            assert_ne!(devinst, 0);

            let prop_name = to_wide_z("hardwareid");
            let id1 = to_wide_z(r"ROOT\TXT98_ONE");
            let id1_dup = to_wide_z(r"root\txt98_one");
            let id2 = to_wide_z(r"ROOT\TXT98_TWO");

            assert_eq!(
                pSetupAppendStringToMultiSz(
                    null_mut(),
                    null(),
                    devinst,
                    prop_name.as_ptr(),
                    id1.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    null_mut(),
                    null(),
                    devinst,
                    prop_name.as_ptr(),
                    id1_dup.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                AppendStringToMultiSz(
                    null_mut(),
                    null(),
                    devinst,
                    prop_name.as_ptr(),
                    id2.as_ptr(),
                    FALSE,
                ),
                ERROR_SUCCESS
            );

            let mut ty = 0u32;
            let mut len = 0u32;
            assert_eq!(
                CM_Get_DevNode_Registry_PropertyW(devinst, 2, &mut ty, null_mut(), &mut len, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!(ty, REG_MULTI_SZ);
            let mut buf = vec![0u8; len as usize];
            assert_eq!(
                CM_Get_DevNode_Registry_PropertyW(
                    devinst,
                    2,
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len,
                    0
                ),
                CR_SUCCESS
            );
            let parsed = split_multisz_bytes(&buf[..len as usize]).unwrap();
            let strings: Vec<String> = parsed.iter().map(|w| from_wide(w.as_ptr())).collect();
            assert_eq!(strings, vec![r"ROOT\TXT98_ONE", r"ROOT\TXT98_TWO"]);

            // Invalid DevInst maps to ERROR_NO_SUCH_DEVINST.
            assert_eq!(
                pSetupAppendStringToMultiSz(
                    null_mut(),
                    null(),
                    0xDEAD_BEEF,
                    prop_name.as_ptr(),
                    id1.as_ptr(),
                    FALSE,
                ),
                ERROR_NO_SUCH_DEVINST
            );

            assert_eq!(SetupDiRemoveDevice(set, dev.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn read_and_destroy_ascii_and_unicode_text_files_with_unaligned_struct() {
        let mut mount = TestMount::new();
        let ascii_path = mount.write("ansi.txt", b"[Version]\r\nSignature=\"$Windows NT$\"\r\n");

        let mut bom_bytes = Vec::new();
        bom_bytes.extend_from_slice(&0xFEFFu16.to_le_bytes());
        for u in "Hello UTF16\r\n".encode_utf16() {
            bom_bytes.extend_from_slice(&u.to_le_bytes());
        }
        let bom_path = mount.write("utf16_bom.txt", &bom_bytes);

        let mut nobom_bytes = Vec::new();
        for u in "Plain UTF16 No BOM\r\n".encode_utf16() {
            nobom_bytes.extend_from_slice(&u.to_le_bytes());
        }
        let nobom_path = mount.write("utf16_nobom.txt", &nobom_bytes);
        let empty_path = mount.write("empty.txt", b"");

        unsafe {
            // Invalid output pointer & invalid handle checks.
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(INVALID_HANDLE_VALUE, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut raw = [0xC3u8; 1 + TEXTFILE_BUF_SIZE + 1];
            let unaligned = raw.as_mut_ptr().add(1);
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(INVALID_HANDLE_VALUE, unaligned, null_mut()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(raw, [0xC3; 1 + TEXTFILE_BUF_SIZE + 1]);
            assert_eq!(DestroyTextFileReadBuffer(null_mut()), FALSE);

            // 1. ANSI file -> MyMalloc-owned UTF-16 buffer, FileHandle == INVALID_HANDLE_VALUE.
            let h_ansi = CreateFileW(
                to_wide_z(&ascii_path).as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_ansi, INVALID_HANDLE_VALUE);
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(h_ansi, unaligned, null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(raw[0], 0xC3);
            assert_eq!(raw[raw.len() - 1], 0xC3);
            let text_ptr = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER)
                .cast::<LPCWSTR>()
                .read_unaligned();
            let text_len = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER_SIZE)
                .cast::<u32>()
                .read_unaligned();
            let stored_h = unaligned
                .add(TEXTFILE_OFF_FILE_HANDLE)
                .cast::<HANDLE>()
                .read_unaligned();
            assert_eq!(stored_h, INVALID_HANDLE_VALUE);
            assert!(crate::heap::is_ours(text_ptr.cast_mut().cast()));
            let units: Vec<u16> = (0..text_len as usize)
                .map(|i| text_ptr.add(i).read_unaligned())
                .collect();
            assert_eq!(
                String::from_utf16(&units).unwrap(),
                "[Version]\r\nSignature=\"$Windows NT$\"\r\n"
            );
            // Source file handle was already closed on ANSI conversion.
            assert_eq!(CloseHandle(h_ansi), FALSE);
            let unrelated = MyMalloc(32);
            assert!(!unrelated.is_null());
            unaligned.cast::<LPVOID>().write_unaligned(unrelated);
            assert_eq!(DestroyTextFileReadBuffer(unaligned), FALSE);
            assert!(crate::heap::is_ours(unrelated.cast()));
            MyFree(unrelated);
            unaligned.cast::<LPCWSTR>().write_unaligned(text_ptr);
            assert_eq!(DestroyTextFileReadBuffer(unaligned), TRUE);

            // 2. UTF-16LE with BOM -> strips 0xFEFF, maps in place, preserves handles.
            raw.fill(0x5Au8);
            let h_bom = CreateFileW(
                to_wide_z(&bom_path).as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_bom, INVALID_HANDLE_VALUE);
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(h_bom, unaligned, null_mut()),
                ERROR_SUCCESS
            );
            let text_ptr = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER)
                .cast::<LPCWSTR>()
                .read_unaligned();
            let text_len = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER_SIZE)
                .cast::<u32>()
                .read_unaligned();
            let stored_h = unaligned
                .add(TEXTFILE_OFF_FILE_HANDLE)
                .cast::<HANDLE>()
                .read_unaligned();
            let base_addr = unaligned
                .add(TEXTFILE_OFF_BASE_ADDRESS)
                .cast::<LPVOID>()
                .read_unaligned();
            assert_eq!(stored_h, h_bom);
            assert_eq!(text_ptr as usize, (base_addr as usize) + 2);
            let units: Vec<u16> = (0..text_len as usize)
                .map(|i| text_ptr.add(i).read_unaligned())
                .collect();
            assert_eq!(String::from_utf16(&units).unwrap(), "Hello UTF16\r\n");
            assert_eq!(DestroyTextFileReadBuffer(unaligned), TRUE);
            assert_eq!(DestroyTextFileReadBuffer(unaligned), FALSE);

            // 3. UTF-16LE without BOM -> IsTextUnicode detects Unicode, BaseAddress == TextBuffer.
            raw.fill(0x77u8);
            let h_nobom = CreateFileW(
                to_wide_z(&nobom_path).as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_nobom, INVALID_HANDLE_VALUE);
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(h_nobom, unaligned, null_mut()),
                ERROR_SUCCESS
            );
            let text_ptr = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER)
                .cast::<LPCWSTR>()
                .read_unaligned();
            let text_len = unaligned
                .add(TEXTFILE_OFF_TEXT_BUFFER_SIZE)
                .cast::<u32>()
                .read_unaligned();
            let base_addr = unaligned
                .add(TEXTFILE_OFF_BASE_ADDRESS)
                .cast::<LPVOID>()
                .read_unaligned();
            assert_eq!(text_ptr as usize, base_addr as usize);
            let units: Vec<u16> = (0..text_len as usize)
                .map(|i| text_ptr.add(i).read_unaligned())
                .collect();
            assert_eq!(
                String::from_utf16(&units).unwrap(),
                "Plain UTF16 No BOM\r\n"
            );
            assert_eq!(DestroyTextFileReadBuffer(unaligned), TRUE);

            // 4. Empty 0-byte file -> ERROR_FILE_INVALID (1006), closes handle, leaves output untouched.
            raw.fill(0x99u8);
            let h_empty = CreateFileW(
                to_wide_z(&empty_path).as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            assert_ne!(h_empty, INVALID_HANDLE_VALUE);
            assert_eq!(
                ReadAsciiOrUnicodeTextFile(h_empty, unaligned, null_mut()),
                ERROR_FILE_INVALID
            );
            assert_eq!(raw, [0x99; 1 + TEXTFILE_BUF_SIZE + 1]);
            assert_eq!(CloseHandle(h_empty), FALSE);

            // 5. Forged non-heap TextBuffer with FileHandle == INVALID_HANDLE_VALUE is rejected.
            let mut forged = [0u8; TEXTFILE_BUF_SIZE];
            forged[TEXTFILE_OFF_TEXT_BUFFER..TEXTFILE_OFF_TEXT_BUFFER + 8]
                .copy_from_slice(&0x1000usize.to_le_bytes());
            forged[TEXTFILE_OFF_FILE_HANDLE..TEXTFILE_OFF_FILE_HANDLE + 8]
                .copy_from_slice(&(INVALID_HANDLE_VALUE as usize).to_le_bytes());
            assert_eq!(DestroyTextFileReadBuffer(forged.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn driver_signing_policy_honors_noninteractive_hklm_hkcu_and_gpo_precedence() {
        unsafe {
            let _ni = NonInteractiveGuard::new();
            let drv_sys = r"Software\Microsoft\Driver Signing";
            let non_sys = r"Software\Microsoft\Non-Driver Signing";
            let drv_gpo = r"Software\Policies\Microsoft\Windows NT\Driver Signing";
            let non_gpo = r"Software\Policies\Microsoft\Windows NT\Non-Driver Signing";

            let _g1 = RegValueGuard::save(HKEY_LOCAL_MACHINE, drv_sys, "Policy");
            let _g2 = RegValueGuard::save(HKEY_LOCAL_MACHINE, non_sys, "Policy");
            let _g3 = RegValueGuard::save(HKEY_CURRENT_USER, drv_sys, "Policy");
            let _g4 = RegValueGuard::save(HKEY_CURRENT_USER, non_sys, "Policy");
            let _g5 = RegValueGuard::save(HKEY_CURRENT_USER, drv_gpo, "BehaviorOnFailedVerify");
            let _g6 = RegValueGuard::save(HKEY_CURRENT_USER, non_gpo, "BehaviorOnFailedVerify");

            SetupSetNonInteractiveMode(FALSE);
            delete_reg_value(HKEY_LOCAL_MACHINE, drv_sys, "Policy");
            delete_reg_value(HKEY_LOCAL_MACHINE, non_sys, "Policy");
            delete_reg_value(HKEY_CURRENT_USER, drv_sys, "Policy");
            delete_reg_value(HKEY_CURRENT_USER, non_sys, "Policy");
            delete_reg_value(HKEY_CURRENT_USER, drv_gpo, "BehaviorOnFailedVerify");
            delete_reg_value(HKEY_CURRENT_USER, non_gpo, "BehaviorOnFailedVerify");

            // Clean defaults: Driver=WARNING (1), Non-Driver=NONE (0).
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_WARNING);
            assert_eq!(GetCurrentDriverSigningPolicy(FALSE), DRIVERSIGN_NONE);

            // HKLM REG_BINARY lowers driver floor to NONE (0) and raises non-driver to WARNING (1).
            set_reg_value(HKEY_LOCAL_MACHINE, drv_sys, "Policy", REG_BINARY, &[0]);
            set_reg_value(HKEY_LOCAL_MACHINE, non_sys, "Policy", REG_BINARY, &[1]);
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_NONE);
            assert_eq!(GetCurrentDriverSigningPolicy(FALSE), DRIVERSIGN_WARNING);

            // HKCU user Policy raises effective policy via max(sys, user).
            set_reg_value(
                HKEY_CURRENT_USER,
                drv_sys,
                "Policy",
                REG_DWORD,
                &2u32.to_le_bytes(),
            );
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_BLOCKING);

            // HKCU Group Policy BehaviorOnFailedVerify takes precedence over HKCU Policy
            // (so GPO=1 overrides HKCU Policy=2, giving max(sys=0, gpo=1) == 1).
            set_reg_value(
                HKEY_CURRENT_USER,
                drv_gpo,
                "BehaviorOnFailedVerify",
                REG_DWORD,
                &1u32.to_le_bytes(),
            );
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_WARNING);

            // Out-of-range GPO value (3) is ignored and falls back to HKCU Policy (2).
            set_reg_value(
                HKEY_CURRENT_USER,
                drv_gpo,
                "BehaviorOnFailedVerify",
                REG_DWORD,
                &3u32.to_le_bytes(),
            );
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_BLOCKING);

            // Non-interactive mode always returns DRIVERSIGN_BLOCKING (2) for both modes.
            SetupSetNonInteractiveMode(TRUE);
            assert_eq!(GetCurrentDriverSigningPolicy(TRUE), DRIVERSIGN_BLOCKING);
            assert_eq!(GetCurrentDriverSigningPolicy(FALSE), DRIVERSIGN_BLOCKING);
        }
    }
}
