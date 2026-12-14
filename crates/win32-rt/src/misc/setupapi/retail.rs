//! Retail-verified guest-local `setupapi.dll` exports replacing Wine 12 stubs.
//!
//! ABI and behavioral contracts verified via read-only `llvm-objdump -p` and
//! `-d --no-show-raw-insn` against the Microsoft x64 `setupapi.dll` reference
//! binary and PDB RVA map (`setupapi.map`):
//! - String table enumeration: `pSetupStringTableEnum` (ord 667, RVA `0xbf140`,
//!   inner `0x33eac`, lock `0x2c800`) and its canonical Wine alias
//!   `StringTableEnum`. Walks the 509-bucket UTF-16 string-table arena, validates
//!   `ExtraDataBufferSize >= table.extra` when `ExtraDataBuffer != NULL`, copies
//!   each entry's extra bytes before invoking the 6-argument callback
//!   `(table, id, string, extra_ptr, extra_size, lparam) -> BOOL`, and stops
//!   early with `TRUE` when the callback returns `FALSE`.
//! - Driver store enumeration: `DriverStoreEnumDriverPackageA` (ord 232,
//!   RVA `0xbbe10`) and `DriverStoreEnumDriverPackageW` (ord 233, RVA `0xbbed0`,
//!   shared bridge `0xbabe0`). Rejects null/invalid callbacks with `E_INVALIDARG`,
//!   enumerates guest-local staged packages under
//!   `C:\Windows\system32\DriverStore\FileRepository`, matches published INFs in
//!   `C:\Windows\inf`, populates `DRIVERSTORE_DRIVERPACKAGE_INFOW` (`0x2b8` bytes)
//!   or `DRIVERSTORE_DRIVERPACKAGE_INFOA` (`0x160` bytes), stops early with `S_OK`
//!   when the callback returns `FALSE`, and maps SetupAPI (`0xE000xxxx` ->
//!   `0x800Fxxxx`) and Win32 errors to `HRESULT`.
//! - Registry `REG_MULTI_SZ` string-array helpers: `QueryMultiSzValueToArray`
//!   (verified against `pSetupQueryMultiSzValueToArray`, ord 653, RVA `0x45a80`,
//!   query helper `0x35884`, splitter `0x6da8`) and `SetArrayToMultiSzValue`
//!   (verified against `pSetupSetArrayToMultiSzValue`, ord 658, RVA `0xb7360`,
//!   builder `0x2151c`). Allocates string arrays and duplicated UTF-16 entries on
//!   SetupAPI's `MyMalloc` heap, preserves `FailIfNotPresent == FALSE` empty-array
//!   synthesis, enforces `REG_MULTI_SZ` type and non-empty element checks
//!   (`ERROR_INVALID_DATA`), and writes directly to `Root` when `Subkey` is null
//!   or empty.
//! - Service configuration query helper: `RetrieveServiceConfig` (verified
//!   against `pSetupRetrieveServiceConfig`, ord 656, RVA `0x7bf10`). Probes and
//!   allocates a `MyMalloc`-owned `QUERY_SERVICE_CONFIGW` buffer via
//!   `advapi32::QueryServiceConfigW`, clearing `*ServiceConfig` on entry and
//!   failure.
//!
//! Scope and limits:
//! - Operates strictly on guest-local string tables, virtual driver store mounts,
//!   guest registry keys, and guest SCM service handles.
//! - Zero host identity, network, driver-signing policy, or interactive GUI
//!   dialog operations. Unverified, inert, failure-only, UI-only, and
//!   policy-dependent Wine 12 `setupapi.dll` stubs remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::mem::{offset_of, size_of};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr::{copy_nonoverlapping, null, null_mut};

use crate::advapi32::{
    QueryServiceConfigW, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::string::wide_to_mb;
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::kernel32::threadpool::valid_callback;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA,
    ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use crate::types::{
    BOOL, E_INVALIDARG, FALSE, HANDLE, HRESULT, LPCWSTR, LPVOID, LPWSTR, S_OK, TRUE,
};

use super::cfgmgr::accessible;
use super::inf::store::{component, mapped};
use super::inf::{SetupCloseInfFile, SetupOpenInfFileW};
use super::strings::{enum_entries, DuplicateString, MyFree, MyMalloc};

const MAX_WIDE_SCAN: usize = 32_768;
const MAX_INF_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STORE_ENTRIES: usize = 8_192;
const MAX_PUBLISHED_BYTES: u64 = MAX_INF_BYTES * 8;
const MAX_SERVICE_RETRIES: usize = 8;

const ERROR_READ_FAULT: u32 = 30;
const KEY_READ: u32 = 0x0002_0019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_MULTI_SZ: u32 = 7;
const INF_STYLE_WIN4: u32 = 2;

const PROCESSOR_ARCHITECTURE_INTEL: u16 = 0;
const PROCESSOR_ARCHITECTURE_ARM: u16 = 5;
const PROCESSOR_ARCHITECTURE_IA64: u16 = 6;
const PROCESSOR_ARCHITECTURE_AMD64: u16 = 9;
const PROCESSOR_ARCHITECTURE_ARM64: u16 = 12;

const DRIVER_PACKAGE_INBOX: u32 = 1;
const LOCALE_NAME_MAX_LENGTH: usize = 85;
const MAX_PATH_CHARS: usize = 260;

/// Win64 `DRIVERSTORE_DRIVERPACKAGE_INFOW` layout verified at `0x1800bac53..0x1800bacc1`.
#[repr(C)]
#[derive(Clone, Copy)]
struct DriverStoreDriverPackageInfoW {
    flags: u32,
    processor_architecture: u16,
    locale_name: [u16; LOCALE_NAME_MAX_LENGTH],
    published_inf_name: [u16; MAX_PATH_CHARS],
}
const _: () = assert!(size_of::<DriverStoreDriverPackageInfoW>() == 0x2b8);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoW, flags) == 0x000);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoW, processor_architecture) == 0x004);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoW, locale_name) == 0x006);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoW, published_inf_name) == 0x0b0);

/// Win64 `DRIVERSTORE_DRIVERPACKAGE_INFOA` layout verified at `0x1800bace5..0x1800bad96`.
#[repr(C)]
#[derive(Clone, Copy)]
struct DriverStoreDriverPackageInfoA {
    flags: u32,
    processor_architecture: u16,
    locale_name: [u8; LOCALE_NAME_MAX_LENGTH],
    published_inf_name: [u8; MAX_PATH_CHARS],
}
const _: () = assert!(size_of::<DriverStoreDriverPackageInfoA>() == 0x160);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoA, flags) == 0x000);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoA, processor_architecture) == 0x004);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoA, locale_name) == 0x006);
const _: () = assert!(offset_of!(DriverStoreDriverPackageInfoA, published_inf_name) == 0x05b);

fn hresult_from_setup_error(err: u32) -> HRESULT {
    if err == 0 {
        S_OK
    } else if (err & 0xE000_0000) == 0xE000_0000 {
        (0x800F_0000 | (err & 0xFFFF)) as HRESULT
    } else if (err as i32) <= 0 {
        err as HRESULT
    } else {
        (0x8007_0000 | (err & 0xFFFF)) as HRESULT
    }
}

fn io_error_to_win32(e: std::io::Error) -> u32 {
    match e.kind() {
        std::io::ErrorKind::NotFound => ERROR_FILE_NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => ERROR_ACCESS_DENIED,
        _ => ERROR_READ_FAULT,
    }
}

fn read_regular_file_bounded(host: &Path, max: u64) -> Result<Vec<u8>, u32> {
    let attrs = fs::symlink_metadata(host).map_err(io_error_to_win32)?;
    if !attrs.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    if attrs.len() > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .map_err(io_error_to_win32)?;
    let opened = file.metadata().map_err(io_error_to_win32)?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (attrs.dev(), attrs.ino()) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(attrs.len() as usize)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(io_error_to_win32)?;
    if data.len() as u64 > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(data)
}

unsafe fn copy_wide_arg(ptr: LPCWSTR) -> Result<Option<Vec<u16>>, u32> {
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

// ============================================================================
// pSetupStringTableEnum / StringTableEnum
// ============================================================================

/// Enumerate every entry in a SetupAPI string table, passing each entry's ID,
/// UTF-16 text, and optional copied extra data to `callback`.
pub unsafe extern "win64" fn pSetupStringTableEnum(
    table: HANDLE,
    extra_data_buffer: LPVOID,
    extra_data_buffer_size: u32,
    callback: usize,
    lparam: isize,
) -> BOOL {
    if !valid_callback(callback) {
        return FALSE;
    }
    let capacity = (!extra_data_buffer.is_null()).then_some(extra_data_buffer_size);
    let Some(entries) = enum_entries(table, capacity) else {
        return FALSE;
    };
    for entry in entries {
        let extra = entry.extra;
        if !extra.is_empty() {
            if !accessible(extra_data_buffer as usize, extra.len(), true) {
                return FALSE;
            }
            copy_nonoverlapping(extra.as_ptr(), extra_data_buffer.cast::<u8>(), extra.len());
        }
        let keep_going = crate::call_guest8(
            callback,
            table as u64,
            entry.id as u64,
            entry.text.as_ptr() as u64,
            extra_data_buffer as u64,
            extra.len() as u64,
            lparam as u64,
            0,
            0,
        ) as BOOL;
        if keep_going == FALSE {
            break;
        }
    }
    TRUE
}

pub use self::pSetupStringTableEnum as StringTableEnum;

// ============================================================================
// DriverStoreEnumDriverPackageW / DriverStoreEnumDriverPackageA
// ============================================================================

fn driver_store_repository() -> String {
    format!(r"{SYSTEM_DIR}\DriverStore\FileRepository")
}

fn is_inf_leaf(leaf: &str) -> bool {
    leaf.len() > 4 && leaf.to_ascii_lowercase().ends_with(".inf") && component(leaf)
}

fn is_oem_published_leaf(leaf: &str) -> bool {
    let lower = leaf.to_ascii_lowercase();
    lower
        .strip_prefix("oem")
        .and_then(|n| n.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn parse_package_dir_arch(dir: &str, leaf: &str) -> Option<u16> {
    if !is_inf_leaf(leaf) || !component(dir) {
        return None;
    }
    let lower = dir.to_ascii_lowercase();
    let name = leaf.to_ascii_lowercase();
    let suffix = lower
        .strip_prefix(&name)
        .or_else(|| lower.strip_prefix(&name[..name.len() - 4]))
        .and_then(|s| s.strip_prefix('_'))?;
    let (arch, hash) = if let Some(rest) = suffix.strip_prefix("amd64_") {
        (PROCESSOR_ARCHITECTURE_AMD64, rest)
    } else if let Some(rest) = suffix.strip_prefix("x86_") {
        (PROCESSOR_ARCHITECTURE_INTEL, rest)
    } else if let Some(rest) = suffix.strip_prefix("arm64_") {
        (PROCESSOR_ARCHITECTURE_ARM64, rest)
    } else if let Some(rest) = suffix.strip_prefix("arm_") {
        (PROCESSOR_ARCHITECTURE_ARM, rest)
    } else if let Some(rest) = suffix.strip_prefix("ia64_") {
        (PROCESSOR_ARCHITECTURE_IA64, rest)
    } else if let Some(rest) = suffix.strip_prefix("neutral_") {
        (PROCESSOR_ARCHITECTURE_AMD64, rest)
    } else {
        (PROCESSOR_ARCHITECTURE_AMD64, suffix)
    };
    (!hash.is_empty() && hash.bytes().all(|c| c.is_ascii_hexdigit())).then_some(arch)
}

struct PublishedCandidate {
    leaf: String,
    guest: String,
    host: PathBuf,
}

struct PublishedIndex {
    by_size: HashMap<u64, Vec<PublishedCandidate>>,
    bytes_left: u64,
}

impl PublishedIndex {
    fn open() -> Result<Self, u32> {
        let mut index = Self {
            by_size: HashMap::new(),
            bytes_left: MAX_PUBLISHED_BYTES,
        };
        let root = format!(r"{WINDOWS_DIR}\inf");
        let host = match mapped(&root) {
            Ok(p) => p,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(index),
            Err(e) => return Err(e),
        };
        let mut count = 0usize;
        for entry in fs::read_dir(&host).map_err(io_error_to_win32)? {
            count += 1;
            if count > MAX_STORE_ENTRIES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let entry = entry.map_err(io_error_to_win32)?;
            let Ok(leaf) = entry.file_name().into_string() else {
                continue;
            };
            if !is_inf_leaf(&leaf) || !entry.file_type().map_err(io_error_to_win32)?.is_file() {
                continue;
            }
            let size = entry.metadata().map_err(io_error_to_win32)?.len();
            if size > MAX_INF_BYTES {
                continue;
            }
            let guest = format!(r"{root}\{leaf}");
            let Ok(resolved) = mapped(&guest) else {
                continue;
            };
            if resolved != entry.path() {
                continue;
            }
            index
                .by_size
                .entry(size)
                .or_default()
                .push(PublishedCandidate {
                    leaf,
                    guest,
                    host: resolved,
                });
        }
        Ok(index)
    }

    fn match_package(&mut self, original_leaf: &str, data: &[u8]) -> Result<(u32, String), u32> {
        let Some(candidates) = self.by_size.get(&(data.len() as u64)) else {
            return Ok((0, String::new()));
        };
        let mut matched: Option<(u32, String)> = None;
        for cand in candidates {
            let is_oem = is_oem_published_leaf(&cand.leaf);
            let is_same = cand.leaf.eq_ignore_ascii_case(original_leaf);
            if !is_oem && !is_same {
                continue;
            }
            if mapped(&cand.guest).ok().as_ref() != Some(&cand.host) {
                continue;
            }
            let cap = self.bytes_left.min(MAX_INF_BYTES);
            if cap < data.len() as u64 {
                break;
            }
            let Ok(bytes) = read_regular_file_bounded(&cand.host, cap) else {
                continue;
            };
            self.bytes_left -= bytes.len() as u64;
            if bytes == data {
                let flags = if is_oem { 0 } else { DRIVER_PACKAGE_INBOX };
                if matched.replace((flags, cand.leaf.clone())).is_some() {
                    return Ok((0, String::new()));
                }
            }
        }
        Ok(matched.unwrap_or_else(|| (0, String::new())))
    }
}

struct StagedPackage {
    guest_path: String,
    arch: u16,
    flags: u32,
    published_inf: String,
}

unsafe fn collect_staged_packages() -> Result<Vec<StagedPackage>, u32> {
    let root = driver_store_repository();
    let host_root = match mapped(&root) {
        Ok(p) => p,
        Err(ERROR_FILE_NOT_FOUND) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut published = PublishedIndex::open()?;
    let mut entries_seen = 0usize;
    let mut packages = Vec::new();
    for dir_item in fs::read_dir(&host_root).map_err(io_error_to_win32)? {
        entries_seen += 1;
        if entries_seen > MAX_STORE_ENTRIES {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let dir_item = dir_item.map_err(io_error_to_win32)?;
        let Ok(dir_name) = dir_item.file_name().into_string() else {
            continue;
        };
        if !component(&dir_name) || !dir_item.file_type().map_err(io_error_to_win32)?.is_dir() {
            continue;
        }
        let guest_dir = format!(r"{root}\{dir_name}");
        let Ok(host_dir) = mapped(&guest_dir) else {
            continue;
        };
        if host_dir != dir_item.path() {
            continue;
        }
        for file_item in fs::read_dir(&host_dir).map_err(io_error_to_win32)? {
            entries_seen += 1;
            if entries_seen > MAX_STORE_ENTRIES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let file_item = file_item.map_err(io_error_to_win32)?;
            let Ok(leaf) = file_item.file_name().into_string() else {
                continue;
            };
            let Some(arch) = parse_package_dir_arch(&dir_name, &leaf) else {
                continue;
            };
            if !file_item.file_type().map_err(io_error_to_win32)?.is_file() {
                continue;
            }
            let guest_path = format!(r"{guest_dir}\{leaf}");
            let Ok(host_file) = mapped(&guest_path) else {
                continue;
            };
            if host_file != file_item.path() {
                continue;
            }
            let Ok(bytes) = read_regular_file_bounded(&host_file, MAX_INF_BYTES) else {
                continue;
            };
            let wide_path = to_wide_z(&guest_path);
            let hinf = SetupOpenInfFileW(wide_path.as_ptr(), null(), INF_STYLE_WIN4, null_mut());
            if hinf == crate::types::INVALID_HANDLE_VALUE {
                continue;
            }
            SetupCloseInfFile(hinf);
            let (flags, published_inf) = published.match_package(&leaf, &bytes)?;
            packages.push(StagedPackage {
                guest_path,
                arch,
                flags,
                published_inf,
            });
        }
    }
    packages.sort_by(|a, b| {
        a.guest_path
            .to_ascii_lowercase()
            .cmp(&b.guest_path.to_ascii_lowercase())
    });
    Ok(packages)
}

fn fill_wide_fixed<const N: usize>(dst: &mut [u16; N], text: &str) -> Result<(), u32> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() >= N {
        return Err(ERROR_INVALID_DATA);
    }
    dst.fill(0);
    dst[..units.len()].copy_from_slice(&units);
    Ok(())
}

fn fill_ansi_fixed<const N: usize>(dst: &mut [u8; N], text: &str) -> Result<(), u32> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let (bytes, _) = unsafe { wide_to_mb(0, 0, &units, None) }.map_err(|_| ERROR_INVALID_DATA)?;
    if bytes.len() >= N {
        return Err(ERROR_INVALID_DATA);
    }
    dst.fill(0);
    dst[..bytes.len()].copy_from_slice(&bytes);
    Ok(())
}

/// Enumerate guest-local staged driver packages (UTF-16 callback).
pub unsafe extern "win64" fn DriverStoreEnumDriverPackageW(
    callback: usize,
    context: LPVOID,
) -> HRESULT {
    if !valid_callback(callback) {
        return E_INVALIDARG;
    }
    let packages = match collect_staged_packages() {
        Ok(list) => list,
        Err(e) => return hresult_from_setup_error(e),
    };
    for pkg in packages {
        let mut info = DriverStoreDriverPackageInfoW {
            flags: pkg.flags & DRIVER_PACKAGE_INBOX,
            processor_architecture: pkg.arch,
            locale_name: [0u16; LOCALE_NAME_MAX_LENGTH],
            published_inf_name: [0u16; MAX_PATH_CHARS],
        };
        if let Err(e) = fill_wide_fixed(&mut info.published_inf_name, &pkg.published_inf) {
            return hresult_from_setup_error(e);
        }
        let path_w = to_wide_z(&pkg.guest_path);
        let cont = crate::call_guest8(
            callback,
            path_w.as_ptr() as u64,
            std::ptr::from_ref(&info) as u64,
            context as u64,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if cont == FALSE {
            break;
        }
    }
    S_OK
}

/// Enumerate guest-local staged driver packages (ANSI callback).
pub unsafe extern "win64" fn DriverStoreEnumDriverPackageA(
    callback: usize,
    context: LPVOID,
) -> HRESULT {
    if !valid_callback(callback) {
        return E_INVALIDARG;
    }
    let packages = match collect_staged_packages() {
        Ok(list) => list,
        Err(e) => return hresult_from_setup_error(e),
    };
    for pkg in packages {
        let mut info = DriverStoreDriverPackageInfoA {
            flags: pkg.flags & DRIVER_PACKAGE_INBOX,
            processor_architecture: pkg.arch,
            locale_name: [0u8; LOCALE_NAME_MAX_LENGTH],
            published_inf_name: [0u8; MAX_PATH_CHARS],
        };
        if let Err(e) = fill_ansi_fixed(&mut info.published_inf_name, &pkg.published_inf) {
            return hresult_from_setup_error(e);
        }
        let units: Vec<u16> = pkg.guest_path.encode_utf16().collect();
        let (mut path_a, _) = match wide_to_mb(0, 0, &units, None) {
            Ok(v) => v,
            Err(e) => return hresult_from_setup_error(e),
        };
        path_a.push(0);
        let cont = crate::call_guest8(
            callback,
            path_a.as_ptr() as u64,
            std::ptr::from_ref(&info) as u64,
            context as u64,
            0,
            0,
            0,
            0,
            0,
        ) as BOOL;
        if cont == FALSE {
            break;
        }
    }
    S_OK
}

// ============================================================================
// QueryMultiSzValueToArray / SetArrayToMultiSzValue
// ============================================================================

unsafe fn write_empty_string_array(array_out: *mut *mut LPWSTR, count_out: *mut u32) -> u32 {
    let arr = MyMalloc(size_of::<LPWSTR>() as u32).cast::<LPWSTR>();
    if arr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    arr.write_unaligned(null_mut());
    array_out.write_unaligned(arr);
    count_out.write_unaligned(0);
    ERROR_SUCCESS
}

unsafe fn split_multisz_to_array(
    raw_bytes: &[u8],
    array_out: *mut *mut LPWSTR,
    count_out: *mut u32,
) -> u32 {
    let word_count = raw_bytes.len() / 2;
    let mut words = Vec::with_capacity(word_count);
    for pair in raw_bytes.chunks_exact(2) {
        words.push(u16::from_le_bytes([pair[0], pair[1]]));
    }

    let mut slices: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    loop {
        if pos >= words.len() {
            return ERROR_INVALID_DATA;
        }
        if words[pos] == 0 {
            break;
        }
        let Some(rel) = words[pos..].iter().position(|&u| u == 0) else {
            return ERROR_INVALID_DATA;
        };
        slices.push((pos, pos + rel + 1));
        pos += rel + 1;
    }

    let slot_count = slices.len().max(1);
    let Some(alloc_bytes) = slot_count
        .checked_mul(size_of::<LPWSTR>())
        .and_then(|n| u32::try_from(n).ok())
    else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let arr = MyMalloc(alloc_bytes).cast::<LPWSTR>();
    if arr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if slices.is_empty() {
        arr.write_unaligned(null_mut());
        array_out.write_unaligned(arr);
        count_out.write_unaligned(0);
        return ERROR_SUCCESS;
    }

    for (idx, (start, end)) in slices.iter().copied().enumerate() {
        let dup = DuplicateString(words[start..end].as_ptr());
        if dup.is_null() {
            for j in 0..idx {
                MyFree(arr.add(j).read_unaligned().cast());
            }
            MyFree(arr.cast());
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        arr.add(idx).write_unaligned(dup);
    }

    array_out.write_unaligned(arr);
    count_out.write_unaligned(slices.len() as u32);
    ERROR_SUCCESS
}

/// Query a `REG_MULTI_SZ` registry value and split it into a `MyMalloc`-owned
/// array of `MyMalloc`-owned UTF-16 strings.
pub unsafe extern "win64" fn QueryMultiSzValueToArray(
    root: HANDLE,
    subkey: LPCWSTR,
    value_name: LPCWSTR,
    array: *mut *mut LPWSTR,
    string_count: *mut u32,
    fail_if_not_present: BOOL,
) -> u32 {
    if !accessible(array as usize, size_of::<*mut LPWSTR>(), true)
        || !accessible(string_count as usize, size_of::<u32>(), true)
    {
        return ERROR_INVALID_PARAMETER;
    }
    let sub_buf = match copy_wide_arg(subkey) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let val_buf = match copy_wide_arg(value_name) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let sub_ptr = sub_buf.as_ref().map_or(null(), |v| v.as_ptr());
    let val_ptr = val_buf.as_ref().map_or(null(), |v| v.as_ptr());

    let mut hkey: HANDLE = null_mut();
    let open_rc = RegOpenKeyExW(root, sub_ptr, 0, KEY_READ, &mut hkey);
    if open_rc != ERROR_SUCCESS {
        return if fail_if_not_present != FALSE {
            open_rc
        } else {
            write_empty_string_array(array, string_count)
        };
    }

    let mut ty = 0u32;
    let mut size = 0u32;
    let probe_rc = RegQueryValueExW(hkey, val_ptr, null_mut(), &mut ty, null_mut(), &mut size);
    if probe_rc != ERROR_SUCCESS {
        RegCloseKey(hkey);
        return if fail_if_not_present != FALSE {
            probe_rc
        } else {
            write_empty_string_array(array, string_count)
        };
    }
    if size == 0 {
        RegCloseKey(hkey);
        return if ty == REG_MULTI_SZ {
            write_empty_string_array(array, string_count)
        } else {
            ERROR_INVALID_DATA
        };
    }

    let mut data = vec![0u8; size as usize];
    let mut read_len = size;
    let mut read_rc = RegQueryValueExW(
        hkey,
        val_ptr,
        null_mut(),
        &mut ty,
        data.as_mut_ptr(),
        &mut read_len,
    );
    if read_rc == ERROR_INSUFFICIENT_BUFFER && read_len > size {
        data.resize(read_len as usize, 0);
        let mut retry_len = read_len;
        read_rc = RegQueryValueExW(
            hkey,
            val_ptr,
            null_mut(),
            &mut ty,
            data.as_mut_ptr(),
            &mut retry_len,
        );
        read_len = retry_len;
    }
    RegCloseKey(hkey);

    if read_rc != ERROR_SUCCESS {
        return if fail_if_not_present != FALSE {
            read_rc
        } else {
            write_empty_string_array(array, string_count)
        };
    }
    if ty != REG_MULTI_SZ {
        return ERROR_INVALID_DATA;
    }
    let used = (read_len as usize).min(data.len());
    if used == 0 {
        return write_empty_string_array(array, string_count);
    }
    split_multisz_to_array(&data[..used], array, string_count)
}

/// Serialize a UTF-16 string array into a `REG_MULTI_SZ` registry value.
pub unsafe extern "win64" fn SetArrayToMultiSzValue(
    root: HANDLE,
    subkey: LPCWSTR,
    value_name: LPCWSTR,
    string_array: *const LPCWSTR,
    string_count: u32,
) -> u32 {
    if string_count != 0 {
        let Some(ptr_bytes) = (string_count as usize).checked_mul(size_of::<LPCWSTR>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !accessible(string_array as usize, ptr_bytes, false) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let sub_buf = match copy_wide_arg(subkey) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let val_buf = match copy_wide_arg(value_name) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let mut multisz: Vec<u8> = Vec::new();
    if string_count == 0 {
        multisz.extend_from_slice(&[0u8; 4]);
    } else {
        for i in 0..string_count as usize {
            let elem = string_array.add(i).read_unaligned();
            if elem.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let raw = match read_terminated_bytes::<2>(elem as usize, MAX_WIDE_SCAN) {
                Ok(b) => b,
                Err(_) => return ERROR_INVALID_PARAMETER,
            };
            if raw.is_empty() {
                return ERROR_INVALID_DATA;
            }
            multisz.extend_from_slice(&raw);
            multisz.extend_from_slice(&[0u8, 0u8]);
        }
        multisz.extend_from_slice(&[0u8, 0u8]);
    }
    let Ok(multisz_len) = u32::try_from(multisz.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let (target_key, close_target) = match sub_buf.as_ref() {
        Some(units) if units.first().copied().unwrap_or(0) != 0 => {
            let mut created: HANDLE = null_mut();
            let mut disp = 0u32;
            let rc = RegCreateKeyExW(
                root,
                units.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_SET_VALUE,
                null_mut(),
                &mut created,
                &mut disp,
            );
            if rc != ERROR_SUCCESS {
                return rc;
            }
            (created, true)
        }
        _ => (root, false),
    };

    let val_ptr = val_buf.as_ref().map_or(null(), |v| v.as_ptr());
    let set_rc = RegSetValueExW(
        target_key,
        val_ptr,
        0,
        REG_MULTI_SZ,
        multisz.as_ptr(),
        multisz_len,
    );
    if close_target {
        RegCloseKey(target_key);
    }
    set_rc
}

// ============================================================================
// RetrieveServiceConfig
// ============================================================================

/// Allocate and populate a `MyMalloc`-owned `QUERY_SERVICE_CONFIGW` buffer
/// for a guest SCM service handle.
pub unsafe extern "win64" fn RetrieveServiceConfig(
    service_handle: HANDLE,
    service_config: *mut LPVOID,
) -> u32 {
    if !accessible(service_config as usize, size_of::<LPVOID>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    service_config.write_unaligned(null_mut());

    let mut buf: LPVOID = null_mut();
    let mut buf_size = 0u32;
    for _ in 0..MAX_SERVICE_RETRIES {
        let mut needed = 0u32;
        if QueryServiceConfigW(service_handle, buf.cast::<u8>(), buf_size, &mut needed) != FALSE {
            return ERROR_SUCCESS;
        }
        let err = teb::last_error();
        if !buf.is_null() {
            MyFree(buf);
        }
        if err == ERROR_INSUFFICIENT_BUFFER && needed > 0 {
            let next = MyMalloc(needed);
            if next.is_null() {
                service_config.write_unaligned(null_mut());
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            service_config.write_unaligned(next);
            buf = next;
            buf_size = needed;
            continue;
        }
        service_config.write_unaligned(null_mut());
        return if err == 0 {
            ERROR_INVALID_PARAMETER
        } else {
            err
        };
    }

    if !buf.is_null() {
        MyFree(buf);
    }
    service_config.write_unaligned(null_mut());
    ERROR_INSUFFICIENT_BUFFER
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseServiceHandle, CreateServiceW, DeleteService, OpenSCManagerW, RegDeleteKeyW,
    };
    use crate::misc::setupapi::strings::{
        StringTableAddStringEx, StringTableDestroy, StringTableInitializeEx,
    };
    use crate::path::tests::scoped_mount_for_test;
    use crate::strings::{from_ansi, from_wide};

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const ERROR_INVALID_HANDLE: u32 = 6;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "setupapi-retail-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct EnumState {
        table: HANDLE,
        seen: Vec<(u32, String, Option<u32>, u32)>,
        stop_after: usize,
    }

    unsafe extern "win64" fn string_table_cb(
        table: u64,
        id: u64,
        text: u64,
        extra: u64,
        extra_len: u64,
        lparam: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state = &mut *(lparam as *mut EnumState);
        assert_eq!(table as HANDLE, state.table);
        let s = from_wide(text as LPCWSTR);
        let extra_val = if extra != 0 && extra_len >= 4 {
            Some((extra as *const u8).cast::<u32>().read_unaligned())
        } else {
            None
        };
        state.seen.push((id as u32, s, extra_val, extra_len as u32));
        if state.stop_after > 0 && state.seen.len() >= state.stop_after {
            FALSE as u64
        } else {
            TRUE as u64
        }
    }

    #[test]
    fn string_table_enum_walks_entries_copies_unaligned_extra_and_stops_early() {
        unsafe {
            let table = StringTableInitializeEx(4, 0);
            assert!(!table.is_null());

            let alpha_w = to_wide_z("AlphaKey");
            let beta_w = to_wide_z("BetaKey");
            let v1 = 0x1122_3344u32;
            let v2 = 0x5566_7788u32;
            let id1 = StringTableAddStringEx(
                table,
                alpha_w.as_ptr(),
                1,
                std::ptr::from_ref(&v1).cast(),
                4,
            );
            let id2 = StringTableAddStringEx(
                table,
                beta_w.as_ptr(),
                1,
                std::ptr::from_ref(&v2).cast(),
                4,
            );
            assert_ne!(id1, u32::MAX);
            assert_ne!(id2, u32::MAX);

            let cb = string_table_cb as *const () as usize;

            // Negative: undersized extra buffer, null/invalid handle, null callback.
            let mut raw = [0xa5u8; 6];
            let odd_extra = raw.as_mut_ptr().add(1).cast::<std::ffi::c_void>();
            assert_eq!(pSetupStringTableEnum(table, odd_extra, 3, cb, 0), FALSE);
            assert_eq!(
                pSetupStringTableEnum(null_mut(), odd_extra, 4, cb, 0),
                FALSE
            );
            assert_eq!(
                pSetupStringTableEnum(0x1234usize as HANDLE, odd_extra, 4, cb, 0),
                FALSE
            );
            assert_eq!(pSetupStringTableEnum(table, odd_extra, 4, 0, 0), FALSE);

            // Positive: unaligned extra buffer with sentinels, full enumeration via alias.
            let mut st = EnumState {
                table,
                seen: Vec::new(),
                stop_after: 0,
            };
            assert_eq!(
                StringTableEnum(
                    table,
                    odd_extra,
                    4,
                    cb,
                    std::ptr::from_mut(&mut st) as isize
                ),
                TRUE
            );
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
            assert_eq!(st.seen.len(), 2);
            assert!(st.seen.iter().any(|(id, s, ex, sz)| *id == id1
                && s == "AlphaKey"
                && *ex == Some(v1)
                && *sz == 4));
            assert!(st.seen.iter().any(|(id, s, ex, sz)| *id == id2
                && s == "BetaKey"
                && *ex == Some(v2)
                && *sz == 4));

            // Positive: NULL extra buffer passes (NULL, 0) and early stop returns TRUE.
            let mut st_null = EnumState {
                table,
                seen: Vec::new(),
                stop_after: 1,
            };
            assert_eq!(
                pSetupStringTableEnum(
                    table,
                    null_mut(),
                    0,
                    cb,
                    std::ptr::from_mut(&mut st_null) as isize
                ),
                TRUE
            );
            assert_eq!(st_null.seen.len(), 1);
            assert_eq!(st_null.seen[0].2, None);
            assert_eq!(st_null.seen[0].3, 0);

            StringTableDestroy(table);
            assert_eq!(pSetupStringTableEnum(table, null_mut(), 0, cb, 0), FALSE);
        }
    }

    struct StoreEnumLog {
        items: Vec<(String, u32, u16, String, String)>,
        stop_after: usize,
    }

    unsafe extern "win64" fn store_cb_w(
        inf_path: u64,
        info_ptr: u64,
        ctx: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let log = &mut *(ctx as *mut StoreEnumLog);
        let info = (info_ptr as *const DriverStoreDriverPackageInfoW).read_unaligned();
        log.items.push((
            from_wide(inf_path as LPCWSTR),
            info.flags,
            info.processor_architecture,
            from_wide(info.locale_name.as_ptr()),
            from_wide(info.published_inf_name.as_ptr()),
        ));
        if log.stop_after > 0 && log.items.len() >= log.stop_after {
            FALSE as u64
        } else {
            TRUE as u64
        }
    }

    unsafe extern "win64" fn store_cb_a(
        inf_path: u64,
        info_ptr: u64,
        ctx: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let log = &mut *(ctx as *mut StoreEnumLog);
        let info = (info_ptr as *const DriverStoreDriverPackageInfoA).read_unaligned();
        log.items.push((
            from_ansi(inf_path as *const u8),
            info.flags,
            info.processor_architecture,
            from_ansi(info.locale_name.as_ptr()),
            from_ansi(info.published_inf_name.as_ptr()),
        ));
        if log.stop_after > 0 && log.items.len() >= log.stop_after {
            FALSE as u64
        } else {
            TRUE as u64
        }
    }

    #[test]
    fn driver_store_enum_enumerates_staged_packages_matches_published_and_stops() {
        let tmp = TempDir::new("store");
        let repo_dir = tmp.0.join("FileRepository");
        let inf_dir = tmp.0.join("inf");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&inf_dir).unwrap();

        let _m_repo = scoped_mount_for_test(&driver_store_repository(), &repo_dir);
        let _m_inf = scoped_mount_for_test(&format!(r"{WINDOWS_DIR}\inf"), &inf_dir);

        let inf1_body = b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=Display\r\n";
        let inf2_body = b"[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=HIDClass\r\n";
        let pkg1_dir = repo_dir.join("alpha.inf_amd64_1122aabb");
        let pkg2_dir = repo_dir.join("beta.inf_x86_3344ccdd");
        let bad_dir = repo_dir.join("notapackage");
        fs::create_dir_all(&pkg1_dir).unwrap();
        fs::create_dir_all(&pkg2_dir).unwrap();
        fs::create_dir_all(&bad_dir).unwrap();
        fs::write(pkg1_dir.join("alpha.inf"), inf1_body).unwrap();
        fs::write(pkg2_dir.join("beta.inf"), inf2_body).unwrap();
        fs::write(bad_dir.join("ignored.inf"), inf1_body).unwrap();
        fs::write(inf_dir.join("oem42.inf"), inf1_body).unwrap();

        unsafe {
            assert_eq!(DriverStoreEnumDriverPackageW(0, null_mut()), E_INVALIDARG);
            assert_eq!(DriverStoreEnumDriverPackageA(0, null_mut()), E_INVALIDARG);

            let mut log_w = StoreEnumLog {
                items: Vec::new(),
                stop_after: 0,
            };
            assert_eq!(
                DriverStoreEnumDriverPackageW(
                    store_cb_w as *const () as usize,
                    std::ptr::from_mut(&mut log_w).cast()
                ),
                S_OK
            );
            assert_eq!(log_w.items.len(), 2);
            assert!(log_w.items[0]
                .0
                .ends_with(r"\alpha.inf_amd64_1122aabb\alpha.inf"));
            assert_eq!(log_w.items[0].1, 0);
            assert_eq!(log_w.items[0].2, PROCESSOR_ARCHITECTURE_AMD64);
            assert_eq!(log_w.items[0].4, "oem42.inf");
            assert!(log_w.items[1]
                .0
                .ends_with(r"\beta.inf_x86_3344ccdd\beta.inf"));
            assert_eq!(log_w.items[1].2, PROCESSOR_ARCHITECTURE_INTEL);
            assert_eq!(log_w.items[1].4, "");

            // Narrow callback + early stop after 1 entry.
            let mut log_a = StoreEnumLog {
                items: Vec::new(),
                stop_after: 1,
            };
            assert_eq!(
                DriverStoreEnumDriverPackageA(
                    store_cb_a as *const () as usize,
                    std::ptr::from_mut(&mut log_a).cast()
                ),
                S_OK
            );
            assert_eq!(log_a.items.len(), 1);
            assert_eq!(log_a.items[0].4, "oem42.inf");
        }
    }

    #[test]
    fn multisz_registry_helpers_roundtrip_and_validate_errors_and_unaligned_io() {
        unsafe {
            let sub = format!(
                r"Software\PortTestSetupRetailMultiSz_{}",
                std::process::id()
            );
            let sub_w = to_wide_z(&sub);
            let val_w = to_wide_z("Items");
            let missing_val_w = to_wide_z("AbsentValue");
            let s1 = to_wide_z("FirstEntry");
            let s2 = to_wide_z("SecondEntry");
            let empty_s = to_wide_z("");

            // Negative: NULL array with non-zero count -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                SetArrayToMultiSzValue(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    null(),
                    1
                ),
                ERROR_INVALID_PARAMETER
            );
            // Negative: empty element inside array -> ERROR_INVALID_DATA.
            let bad_elems = [s1.as_ptr(), empty_s.as_ptr()];
            assert_eq!(
                SetArrayToMultiSzValue(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    bad_elems.as_ptr(),
                    2
                ),
                ERROR_INVALID_DATA
            );

            // Positive: unaligned input pointer array -> write REG_MULTI_SZ.
            let mut raw_in = [0x5au8; 18];
            let odd_in = raw_in.as_mut_ptr().add(1).cast::<LPCWSTR>();
            odd_in.write_unaligned(s1.as_ptr());
            odd_in.add(1).write_unaligned(s2.as_ptr());
            assert_eq!(
                SetArrayToMultiSzValue(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    odd_in,
                    2
                ),
                ERROR_SUCCESS
            );

            // Positive: unaligned output pointers with sentinels -> query back.
            let mut raw_out = [0x77u8; 16];
            let odd_arr = raw_out.as_mut_ptr().add(1).cast::<*mut LPWSTR>();
            let odd_cnt = raw_out.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    odd_arr,
                    odd_cnt,
                    TRUE
                ),
                ERROR_SUCCESS
            );
            assert_eq!((raw_out[0], raw_out[13]), (0x77, 0x77));
            let count = odd_cnt.read_unaligned();
            let arr = odd_arr.read_unaligned();
            assert_eq!(count, 2);
            assert!(!arr.is_null());
            let p0 = arr.read_unaligned();
            let p1 = arr.add(1).read_unaligned();
            assert_eq!(from_wide(p0), "FirstEntry");
            assert_eq!(from_wide(p1), "SecondEntry");
            MyFree(p0.cast());
            MyFree(p1.cast());
            MyFree(arr.cast());

            // Positive: FailIfNotPresent == FALSE yields empty 0-count array on missing value.
            let mut empty_arr: *mut LPWSTR = null_mut();
            let mut empty_cnt = 99u32;
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    missing_val_w.as_ptr(),
                    &mut empty_arr,
                    &mut empty_cnt,
                    FALSE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(empty_cnt, 0);
            assert!(!empty_arr.is_null());
            MyFree(empty_arr.cast());

            // Negative: FailIfNotPresent == TRUE returns ERROR_FILE_NOT_FOUND.
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    missing_val_w.as_ptr(),
                    &mut empty_arr,
                    &mut empty_cnt,
                    TRUE
                ),
                ERROR_FILE_NOT_FOUND
            );

            // Positive: SetArrayToMultiSzValue with count == 0 writes empty REG_MULTI_SZ.
            assert_eq!(
                SetArrayToMultiSzValue(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    null(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    &mut empty_arr,
                    &mut empty_cnt,
                    TRUE
                ),
                ERROR_SUCCESS
            );
            assert_eq!(empty_cnt, 0);
            MyFree(empty_arr.cast());

            // Negative: wrong registry value type -> ERROR_INVALID_DATA.
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey
                ),
                0
            );
            let dword_val = 42u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, val_w.as_ptr(), 0, 4, dword_val.as_ptr(), 4),
                0
            );
            RegCloseKey(hkey);
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub_w.as_ptr(),
                    val_w.as_ptr(),
                    &mut empty_arr,
                    &mut empty_cnt,
                    TRUE
                ),
                ERROR_INVALID_DATA
            );

            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, sub_w.as_ptr());
        }
    }

    #[test]
    fn retrieve_service_config_allocates_config_and_clears_on_error() {
        unsafe {
            assert_eq!(
                RetrieveServiceConfig(null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );

            let mut out_raw = [0xc3u8; 10];
            let odd_out = out_raw.as_mut_ptr().add(1).cast::<LPVOID>();
            odd_out.write_unaligned(0x1234usize as LPVOID);
            assert_eq!(
                RetrieveServiceConfig(null_mut(), odd_out),
                ERROR_INVALID_HANDLE
            );
            assert!(odd_out.read_unaligned().is_null());
            assert_eq!((out_raw[0], out_raw[9]), (0xc3, 0xc3));

            let scm = OpenSCManagerW(null(), null(), 0x000F_003F);
            assert!(!scm.is_null());
            let svc_name = to_wide_z(&format!("SetupRetailSvc_{}", std::process::id()));
            let disp_name = to_wide_z("Setup Retail Test Service");
            let bin_path = to_wide_z(r"C:\Guest\retail_svc.exe");
            let svc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                disp_name.as_ptr(),
                0x000F_01FF,
                0x10,
                3,
                1,
                bin_path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!svc.is_null());

            assert_eq!(RetrieveServiceConfig(svc, odd_out), ERROR_SUCCESS);
            assert_eq!((out_raw[0], out_raw[9]), (0xc3, 0xc3));
            let cfg_ptr = odd_out.read_unaligned().cast::<u8>();
            assert!(!cfg_ptr.is_null());
            // Win64 QUERY_SERVICE_CONFIGW: dwServiceType@0, dwStartType@4, dwErrorControl@8,
            // lpBinaryPathName@16, lpDisplayName@56.
            assert_eq!(cfg_ptr.cast::<u32>().read_unaligned(), 0x10);
            assert_eq!(cfg_ptr.add(4).cast::<u32>().read_unaligned(), 3);
            let got_bin = cfg_ptr.add(16).cast::<LPCWSTR>().read_unaligned();
            let got_disp = cfg_ptr.add(56).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(from_wide(got_bin), r"C:\Guest\retail_svc.exe");
            assert_eq!(from_wide(got_disp), "Setup Retail Test Service");
            MyFree(cfg_ptr.cast());

            assert_eq!(DeleteService(svc), TRUE);
            assert_eq!(CloseServiceHandle(svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }
}
