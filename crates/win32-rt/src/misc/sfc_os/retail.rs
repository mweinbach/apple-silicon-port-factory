//! Retail Windows x64 `sfc_os.dll` file-map enumeration exports replacing the
//! three remaining Wine 12 stub rows in `db/wine12_exports.tsv`:
//! - `BeginFileMapEnumeration` (retail ordinal `#1`, RVA `0x11a0`)
//! - `CloseFileMapEnumeration` (retail ordinal `#2`, RVA `0x12f0`)
//! - `GetNextFileMapContent`   (retail ordinal `#3`, RVA `0x1210`)
//!
//! # Static factual ABI evidence
//! Verified statically via read-only `llvm-objdump -p/-d/-s` against retail x64
//! `sfc_os.dll` (`BeginFileMapEnumeration` `0x11a0`, `GetNextFileMapContent`
//! `0x1210`, `CloseFileMapEnumeration` `0x12f0`) and its delay-loaded internal
//! implementation in `servicingcommon.dll` (`BeginFileMapEnumerationInternal`
//! `0x6a940`, `CloseFileMapEnumerationInternal` `0x6ad30`,
//! `GetNextFileMapContentInternal` `0x6ad70` -> `0x6a540`, directory loader
//! `0x6a78c`, file reader `0x6a0d8`, and `PcmH` v1 CDF parser `0x8214c..0x83090`):
//!
//! - `BOOL WINAPI BeginFileMapEnumeration(DWORD dwFlags, LPCWSTR pwszWindowsDir, HANDLE *phEnum)`:
//!   - Rejects `phEnum == NULL` with `ERROR_INVALID_PARAMETER` (`87`).
//!   - Zeroes `*phEnum = NULL` before checking `dwFlags`.
//!   - Accepts `dwFlags` with only bit 0 set (`0` or `1`, `testl $0xfffffffe, %ecx`);
//!     `BeginFileMapEnumerationInternal` ignores bit 0 and rejects any other bits
//!     with `ERROR_INVALID_PARAMETER`.
//!   - When `pwszWindowsDir == NULL`, enumerates `<SystemWindowsDir>\WinSxS\FileMaps`
//!     with prefixKind 1 = `\SystemRoot` and prefixKind 2 = `\??\<SystemDrive>:`.
//!   - When `pwszWindowsDir != NULL`, converts Win32 path (rejecting `< 2` chars
//!     or raw `\??\` prefix), strips trailing `\`, enumerates `<dir>\WinSxS\FileMaps`
//!     with prefixKind 1 = `\??\<dir>` and prefixKind 2 = parent via `SplitNtPath`.
//!   - Immediately loads the first non-directory FileMap (`PcmH` v1 `.cdf-ms`)
//!     file during `BeginFileMapEnumeration`; an empty `FileMaps` directory fails
//!     with `ERROR_NO_MORE_FILES` (`18`), and a non-CDF file fails with
//!     `ERROR_INVALID_PARAMETER` (`87`).
//! - `BOOL WINAPI GetNextFileMapContent(DWORD dwFlags, HANDLE hEnum, SIZE_T cbBuffer, LPVOID pvBuffer, SIZE_T *pcbRequired)`:
//!   - Pre-zeroes `*pcbRequired = 0` (when non-null) and `memset(pvBuffer, 0, cbBuffer)`
//!     (when `pvBuffer != NULL`) before parameter checks.
//!   - Requires `dwFlags == 0`, `hEnum != NULL`, `pcbRequired != NULL`, and
//!     `pvBuffer != NULL` whenever `cbBuffer != 0`.
//!   - Lazily parses CDF Table 0 (file entries) and skips any entry equal to `"."`.
//!   - When current CDF file is exhausted (`STATUS_NO_MORE_ENTRIES`), advances to
//!     the next non-directory file in `WinSxS\FileMaps` (failing with
//!     `ERROR_NO_MORE_FILES` when no files remain, or `ERROR_NO_MORE_ITEMS` if the
//!     next file also has zero entries).
//!   - Required buffer size is `12 + prefix_bytes + map_dir_bytes + entry_bytes`
//!     (8-byte `u64` byte-length header + UTF-16LE path payload with separators).
//!     If `cbBuffer < required`, writes `*pcbRequired = required`, leaves cursor
//!     unchanged, and fails with `ERROR_INSUFFICIENT_BUFFER` (`122`).
//!   - On success, writes `*(u64 *)pvBuffer = payload_bytes`, writes UTF-16LE
//!     `[prefix\][map_dir\]entry` at `pvBuffer + 8` (omitting leading `\` when
//!     `prefix` is empty per enabled feature `0x2313091`), writes `*pcbRequired`,
//!     and advances the entry cursor.
//! - `BOOL WINAPI CloseFileMapEnumeration(HANDLE hEnum)`:
//!   - Rejects `hEnum == NULL` with `ERROR_INVALID_PARAMETER` (`87`).
//!   - Closes the active enumeration handle and returns `TRUE`.
//!
//! # Scope and limitations
//! - Purely guest-local: reads only guest `WinSxS\FileMaps` directories and
//!   `PcmH` v1 `.cdf-ms` files through checked Win32 guest file APIs
//!   (`GetSystemWindowsDirectoryW`, `GetFullPathNameW`, `GetFileAttributesW`,
//!   `FindFirstFileW`/`FindNextFileW`/`FindClose`, `CreateFileW`, `GetFileSizeEx`,
//!   `ReadFile`, `CloseHandle`). Never accesses host paths directly and never
//!   fabricates FileMap entries.
//! - Uses a process-local handle table rather than raw heap pointers, so forged
//!   or already-closed non-null handles fail safely with `ERROR_INVALID_HANDLE`
//!   (`6`) instead of dereferencing arbitrary guest memory.
//! - File read size is capped at 64 MiB (`MAX_CDF_FILE_BYTES`) to prevent guest
//!   OOM; larger files fail with `ERROR_NOT_ENOUGH_MEMORY` (`8`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

use crate::kernel32::file::{
    CreateFileW, FindClose, FindFirstFileW, FindNextFileW, GetFileAttributesW, GetFileSizeEx,
    GetFullPathNameW, ReadFile, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::sysinfo::GetSystemWindowsDirectoryW;
use crate::kernel32::threads::CloseHandle;
use crate::teb::{last_error, set_last_error};
use crate::types::{
    err, BOOL, DWORD, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, LPVOID, SIZE_T, TRUE,
};

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

const ERROR_BAD_PATHNAME: u32 = 161;
const ERROR_DIRECTORY: u32 = 267;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;
const ERROR_INTERNAL_ERROR: u32 = 1359;

const MAX_NAME_UNITS: usize = 32_768;
const MAX_CDF_FILE_BYTES: usize = 64 * 1024 * 1024;
const WIN32_FIND_DATAW_SIZE: usize = 592;
const WIN32_FIND_DATAW_NAME_OFFSET: usize = 44;
const WIN32_FIND_DATAW_MAX_NAME: usize = 260;

const CDF_HEADER_SIZE: usize = 0x54;
const CDF_MAGIC_PCMH: u32 = 0x486d_6350; // "PcmH"
const CDF_VERSION_1: u32 = 1;
const CDF_TABLE_FILES: u32 = 0;
const CDF_TABLE_DIRECTORY_META: u32 = 1;

const HANDLE_BASE: usize = 0x5FC0_0010;
const HANDLE_STEP: usize = 8;

struct HandleStore {
    next_handle: usize,
    entries: HashMap<usize, Arc<Mutex<FileMapEnum>>>,
}

static ENUM_HANDLES: OnceLock<Mutex<HandleStore>> = OnceLock::new();

fn handle_store() -> &'static Mutex<HandleStore> {
    ENUM_HANDLES.get_or_init(|| {
        Mutex::new(HandleStore {
            next_handle: HANDLE_BASE,
            entries: HashMap::new(),
        })
    })
}

fn fail(code: u32) -> BOOL {
    set_last_error(code);
    FALSE
}

#[inline]
fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn utf16_units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn push_z(mut units: Vec<u16>) -> Vec<u16> {
    units.push(0);
    units
}

struct CdfFile {
    bytes: Vec<u8>,
    num_blobs: usize,
    blob_table_off: usize,
    num_strings: usize,
    string_table_off: usize,
    toc_blob_index: u32,
    table0_blob_index: Option<u32>,
}

impl CdfFile {
    fn parse(bytes: Vec<u8>) -> Result<Self, u32> {
        if bytes.len() < CDF_HEADER_SIZE {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if read_u32_le(&bytes, 0x00) != CDF_MAGIC_PCMH || read_u32_le(&bytes, 0x04) != CDF_VERSION_1
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let num_blobs = read_u32_le(&bytes, 0x14) as usize;
        let blob_table_off = read_u32_le(&bytes, 0x18) as usize;
        let num_strings = read_u32_le(&bytes, 0x1c) as usize;
        let string_table_off = read_u32_le(&bytes, 0x20) as usize;
        let toc_blob_index = read_u32_le(&bytes, 0x3c);

        let blob_table_bytes = num_blobs.checked_mul(8).ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        let string_table_bytes = num_strings
            .checked_mul(4)
            .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        let blob_table_end = blob_table_off
            .checked_add(blob_table_bytes)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let string_table_end = string_table_off
            .checked_add(string_table_bytes)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        if blob_table_end > bytes.len() || string_table_end > bytes.len() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }

        // Validate blob extent matching servicingcommon!0x823e3..0x8248f.
        let mut max_end = 0usize;
        for i in 0..num_blobs {
            let entry_off = blob_table_off + i * 8;
            let size = (read_u32_le(&bytes, entry_off) & 0x00FF_FFFF) as usize;
            let off = read_u32_le(&bytes, entry_off + 4) as usize;
            let end = off.checked_add(size).ok_or(err::ERROR_INVALID_PARAMETER)?;
            if end > max_end {
                max_end = end;
            }
        }
        if max_end > bytes.len() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }

        Ok(Self {
            bytes,
            num_blobs,
            blob_table_off,
            num_strings,
            string_table_off,
            toc_blob_index,
            table0_blob_index: None,
        })
    }

    fn blob(&self, blob_idx: u32) -> Result<&[u8], u32> {
        let idx = blob_idx as usize;
        if idx >= self.num_blobs {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let entry_off = self.blob_table_off + idx * 8;
        let size = (read_u32_le(&self.bytes, entry_off) & 0x00FF_FFFF) as usize;
        let off = read_u32_le(&self.bytes, entry_off + 4) as usize;
        let end = off.checked_add(size).ok_or(err::ERROR_INVALID_PARAMETER)?;
        self.bytes.get(off..end).ok_or(err::ERROR_INVALID_PARAMETER)
    }

    fn string_utf16(&self, string_id: u32) -> Result<Vec<u16>, u32> {
        let idx = string_id as usize;
        if idx >= self.num_strings {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let blob_idx = read_u32_le(&self.bytes, self.string_table_off + idx * 4);
        let raw = self.blob(blob_idx)?;
        if raw.len() > 3 * MAX_NAME_UNITS {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let text = std::str::from_utf8(raw).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)?;
        if text.encode_utf16().count() > MAX_NAME_UNITS || text.contains('\0') {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(text.encode_utf16().collect())
    }

    fn lookup_table(&self, table_id: u32) -> Result<Option<u32>, u32> {
        let toc = self.blob(self.toc_blob_index)?;
        if toc.len() < 4 {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let hdr = read_u32_le(toc, 0);
        let flags = hdr & 0xFF;
        let count = (hdr >> 8) as usize;
        let key_w = if (flags & 0x10) != 0 { 2usize } else { 4usize };
        let val_w = if (flags & 0x20) != 0 { 2usize } else { 4usize };
        let expected = count
            .checked_mul(key_w + val_w)
            .and_then(|n| n.checked_add(4))
            .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        if toc.len() != expected {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let vals_off = 4 + count * key_w;
        for i in 0..count {
            let key = if key_w == 2 {
                read_u16_le(toc, 4 + i * 2) as u32
            } else {
                read_u32_le(toc, 4 + i * 4)
            };
            if key == table_id {
                let val = if val_w == 2 {
                    read_u16_le(toc, vals_off + i * 2) as u32
                } else {
                    read_u32_le(toc, vals_off + i * 4)
                };
                return Ok(Some(val));
            }
        }
        Ok(None)
    }

    fn read_table1_metadata(&self) -> Result<(Vec<u16>, u32), u32> {
        let Some(blob_idx) = self.lookup_table(CDF_TABLE_DIRECTORY_META)? else {
            return Ok((Vec::new(), 0));
        };
        if blob_idx == u32::MAX {
            return Ok((Vec::new(), 0));
        }
        let blob = self.blob(blob_idx)?;
        let mut map_dir = Vec::new();
        let mut root_kind = 0u32;
        if blob.len() >= 4 {
            let dir_str_id = read_u32_le(blob, 0);
            if dir_str_id != u32::MAX {
                map_dir = self.string_utf16(dir_str_id)?;
            }
        }
        if blob.len() >= 8 {
            root_kind = read_u32_le(blob, 4);
        }
        Ok((map_dir, root_kind))
    }

    fn ensure_table0(&mut self) -> Result<u32, u32> {
        if let Some(idx) = self.table0_blob_index {
            return Ok(idx);
        }
        let blob_idx = self.lookup_table(CDF_TABLE_FILES)?.unwrap_or(u32::MAX);
        let blob = self.blob(blob_idx)?;
        if blob.len() < 4 {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let hdr = read_u32_le(blob, 0);
        let flags = hdr & 0xFF;
        let count = (hdr >> 8) as usize;
        let hash_w = if (flags & 0x40) == 0 { 4usize } else { 0usize };
        let key_w = if (flags & 0x10) != 0 { 2usize } else { 4usize };
        let val_w = if (flags & 0x20) != 0 { 2usize } else { 4usize };
        let expected = count
            .checked_mul(hash_w + key_w + val_w)
            .and_then(|n| n.checked_add(4))
            .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        if blob.len() != expected {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        self.table0_blob_index = Some(blob_idx);
        Ok(blob_idx)
    }

    fn entry_name_utf16(&mut self, index: usize) -> Result<Option<Vec<u16>>, u32> {
        let blob_idx = self.ensure_table0()?;
        let blob = self.blob(blob_idx)?;
        let hdr = read_u32_le(blob, 0);
        let flags = hdr & 0xFF;
        let count = (hdr >> 8) as usize;
        if index >= count {
            return Ok(None);
        }
        let mut off = 4usize;
        if (flags & 0x40) == 0 {
            off += count * 4;
        }
        let str_id = if (flags & 0x10) != 0 {
            read_u16_le(blob, off + index * 2) as u32
        } else {
            read_u32_le(blob, off + index * 4)
        };
        Ok(Some(self.string_utf16(str_id)?))
    }
}

struct FileMapEnum {
    filemaps_dir: Vec<u16>,
    win_prefix: Vec<u16>,
    drive_prefix: Vec<u16>,
    find_started: bool,
    find_handle: Option<usize>,
    current: Option<CdfFile>,
    map_dir: Vec<u16>,
    root_kind: u32,
    entry_index: usize,
}

impl Drop for FileMapEnum {
    fn drop(&mut self) {
        if let Some(h) = self.find_handle.take() {
            let saved = last_error();
            unsafe {
                let _ = FindClose(h as HANDLE);
            }
            set_last_error(saved);
        }
    }
}

fn parse_find_entry(data: &[u8; WIN32_FIND_DATAW_SIZE]) -> (u32, Vec<u16>) {
    let attrs = read_u32_le(data, 0);
    let mut name = Vec::new();
    for i in 0..WIN32_FIND_DATAW_MAX_NAME {
        let unit = read_u16_le(data, WIN32_FIND_DATAW_NAME_OFFSET + i * 2);
        if unit == 0 {
            break;
        }
        name.push(unit);
    }
    (attrs, name)
}

unsafe fn read_guest_file_bytes(path_z: &[u16]) -> Result<Vec<u8>, u32> {
    let h = CreateFileW(
        path_z.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }

    let result = (|| -> Result<Vec<u8>, u32> {
        let mut file_size: i64 = 0;
        if GetFileSizeEx(h, &mut file_size) == FALSE {
            return Err(last_error());
        }
        if file_size < 0 || (file_size as u64) > (u32::MAX as u64) {
            return Err(ERROR_ARITHMETIC_OVERFLOW);
        }
        let target_len = file_size as usize;
        if target_len > MAX_CDF_FILE_BYTES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(target_len)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        buf.resize(target_len, 0u8);

        let mut total = 0usize;
        while total < target_len {
            let remaining = (target_len - total) as u32;
            let mut got = 0u32;
            if ReadFile(
                h,
                buf.as_mut_ptr().add(total).cast::<c_void>(),
                remaining,
                &mut got,
                null_mut(),
            ) == FALSE
            {
                return Err(last_error());
            }
            if got == 0 {
                break;
            }
            total += got as usize;
        }
        buf.truncate(total);
        Ok(buf)
    })();

    let _ = CloseHandle(h);
    result
}

impl FileMapEnum {
    unsafe fn next_file_name(&mut self) -> Result<Vec<u16>, u32> {
        let mut data = [0u8; WIN32_FIND_DATAW_SIZE];
        if !self.find_started {
            self.find_started = true;
            let mut pattern = self.filemaps_dir.clone();
            pattern.push(b'\\' as u16);
            pattern.push(b'*' as u16);
            pattern.push(0);
            let h = FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr());
            if h == INVALID_HANDLE_VALUE {
                let code = last_error();
                return Err(if code == err::ERROR_FILE_NOT_FOUND {
                    err::ERROR_NO_MORE_FILES
                } else {
                    code
                });
            }
            self.find_handle = Some(h as usize);
            let (attrs, name) = parse_find_entry(&data);
            if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 && !name.is_empty() {
                return Ok(name);
            }
        }

        let Some(h) = self.find_handle else {
            return Err(err::ERROR_NO_MORE_FILES);
        };
        loop {
            if FindNextFileW(h as HANDLE, data.as_mut_ptr()) == FALSE {
                let code = last_error();
                let _ = FindClose(h as HANDLE);
                self.find_handle = None;
                return Err(if code == err::ERROR_SUCCESS {
                    err::ERROR_NO_MORE_FILES
                } else {
                    code
                });
            }
            let (attrs, name) = parse_find_entry(&data);
            if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 && !name.is_empty() {
                return Ok(name);
            }
        }
    }

    unsafe fn load_next_file_map(&mut self) -> Result<(), u32> {
        self.current = None;
        self.map_dir.clear();
        self.root_kind = 0;
        self.entry_index = 0;

        let name = self.next_file_name()?;
        let mut path = self.filemaps_dir.clone();
        path.push(b'\\' as u16);
        path.extend_from_slice(&name);
        path.push(0);

        let bytes = read_guest_file_bytes(&path)?;
        let cdf = CdfFile::parse(bytes)?;
        let (map_dir, root_kind) = cdf.read_table1_metadata()?;
        self.map_dir = map_dir;
        self.root_kind = root_kind;
        self.current = Some(cdf);
        Ok(())
    }
}

unsafe fn query_system_windows_dir() -> Result<Vec<u16>, u32> {
    let needed = GetSystemWindowsDirectoryW(null_mut(), 0);
    if needed == 0 {
        let code = last_error();
        return Err(if code == 0 {
            err::ERROR_INVALID_PARAMETER
        } else {
            code
        });
    }
    let mut buf = vec![0u16; needed as usize];
    let written = GetSystemWindowsDirectoryW(buf.as_mut_ptr(), needed);
    if written == 0 || (written as usize) >= buf.len() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    buf.truncate(written as usize);
    while buf.last() == Some(&(b'\\' as u16)) {
        buf.pop();
    }
    Ok(buf)
}

unsafe fn resolve_full_win32_path(raw_units: &[u16]) -> Result<Vec<u16>, u32> {
    let raw_z = push_z(raw_units.to_vec());
    let needed = GetFullPathNameW(raw_z.as_ptr(), 0, null_mut(), null_mut());
    if needed == 0 {
        let code = last_error();
        return Err(if code == 0 {
            err::ERROR_INVALID_PARAMETER
        } else {
            code
        });
    }
    let mut buf = vec![0u16; needed as usize];
    let written = GetFullPathNameW(raw_z.as_ptr(), needed, buf.as_mut_ptr(), null_mut());
    if written == 0 || (written as usize) >= buf.len() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    buf.truncate(written as usize);
    while buf.last() == Some(&(b'\\' as u16)) {
        buf.pop();
    }
    Ok(buf)
}

fn is_nt_dosdevices_prefix(units: &[u16]) -> bool {
    units.len() >= 4
        && units[0] == b'\\' as u16
        && units[1] == b'?' as u16
        && units[2] == b'?' as u16
        && units[3] == b'\\' as u16
}

fn split_nt_parent(nt_path: &[u16]) -> Result<Vec<u16>, u32> {
    match nt_path.iter().rposition(|&c| c == b'\\' as u16) {
        Some(pos) => Ok(nt_path[..pos].to_vec()),
        None => Err(ERROR_BAD_PATHNAME),
    }
}

unsafe fn build_enumeration_paths(
    windows_dir: LPCWSTR,
) -> Result<(Vec<u16>, Vec<u16>, Vec<u16>), u32> {
    if windows_dir.is_null() {
        let sys_win = query_system_windows_dir()?;
        let drive_letter = match sys_win.first().copied() {
            Some(ch)
                if ch <= 0x7F
                    && (ch as u8).is_ascii_alphabetic()
                    && sys_win.get(1) == Some(&(b':' as u16)) =>
            {
                ch
            }
            _ => b'C' as u16,
        };
        let win_prefix = utf16_units(r"\SystemRoot");
        let drive_prefix = vec![
            b'\\' as u16,
            b'?' as u16,
            b'?' as u16,
            b'\\' as u16,
            drive_letter,
            b':' as u16,
        ];
        let mut filemaps_dir = sys_win;
        filemaps_dir.extend(utf16_units(r"\WinSxS\FileMaps"));
        return Ok((filemaps_dir, win_prefix, drive_prefix));
    }

    let raw_bytes =
        read_terminated_bytes::<2>(windows_dir as usize, MAX_NAME_UNITS).map_err(|e| match e {
            err::ERROR_INSUFFICIENT_BUFFER => err::ERROR_INVALID_NAME,
            _ => e,
        })?;
    let raw_units: Vec<u16> = raw_bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();

    // Matches RtlConvertWin32FilePathToNtFilePath (servicingcommon!0x5668f..0x5670c).
    if raw_units.len() < 2 || is_nt_dosdevices_prefix(&raw_units) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    let win32_dir = resolve_full_win32_path(&raw_units)?;
    if win32_dir.len() < 2 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }

    let mut nt_win_dir =
        if win32_dir.len() >= 2 && win32_dir[0] == b'\\' as u16 && win32_dir[1] == b'\\' as u16 {
            let mut v = utf16_units(r"\??\UNC\");
            v.extend_from_slice(&win32_dir[2..]);
            v
        } else {
            let mut v = utf16_units(r"\??\");
            v.extend_from_slice(&win32_dir);
            v
        };
    while nt_win_dir.last() == Some(&(b'\\' as u16)) {
        nt_win_dir.pop();
    }

    let drive_prefix = split_nt_parent(&nt_win_dir)?;
    let mut filemaps_dir = win32_dir;
    filemaps_dir.extend(utf16_units(r"\WinSxS\FileMaps"));
    Ok((filemaps_dir, nt_win_dir, drive_prefix))
}

unsafe fn verify_filemaps_dir(filemaps_dir: &[u16]) -> Result<(), u32> {
    let dir_z = push_z(filemaps_dir.to_vec());
    let attrs = GetFileAttributesW(dir_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES {
        let code = last_error();
        return Err(if code == 0 {
            err::ERROR_PATH_NOT_FOUND
        } else {
            code
        });
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        return Err(ERROR_DIRECTORY);
    }
    Ok(())
}

/// Starts enumerating `WinSxS\FileMaps` entries under the guest Windows
/// directory (or `pwszWindowsDir` when non-null).
pub unsafe extern "win64" fn BeginFileMapEnumeration(
    dw_flags: DWORD,
    pwsz_windows_dir: LPCWSTR,
    ph_enum: *mut HANDLE,
) -> BOOL {
    if ph_enum.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ph_enum as usize, std::mem::size_of::<HANDLE>(), true).is_some() {
        return fail(err::ERROR_NOACCESS);
    }
    ph_enum.write_unaligned(null_mut());

    if (dw_flags & !1) != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let saved_err = last_error();
    let result = (|| -> Result<FileMapEnum, u32> {
        let (filemaps_dir, win_prefix, drive_prefix) = build_enumeration_paths(pwsz_windows_dir)?;
        verify_filemaps_dir(&filemaps_dir)?;
        let mut state = FileMapEnum {
            filemaps_dir,
            win_prefix,
            drive_prefix,
            find_started: false,
            find_handle: None,
            current: None,
            map_dir: Vec::new(),
            root_kind: 0,
            entry_index: 0,
        };
        state.load_next_file_map()?;
        Ok(state)
    })();

    match result {
        Ok(state) => {
            let mut store = handle_store().lock().unwrap_or_else(|e| e.into_inner());
            let mut candidate = store.next_handle;
            while candidate == 0
                || candidate == usize::MAX
                || store.entries.contains_key(&candidate)
            {
                candidate = candidate.wrapping_add(HANDLE_STEP);
                if candidate == 0 || candidate == usize::MAX {
                    candidate = HANDLE_BASE;
                }
            }
            store.next_handle = candidate.wrapping_add(HANDLE_STEP);
            store.entries.insert(candidate, Arc::new(Mutex::new(state)));
            ph_enum.write_unaligned(candidate as HANDLE);
            set_last_error(saved_err);
            TRUE
        }
        Err(code) => fail(code),
    }
}

/// Retrieves the next FileMap content record (`u64` byte length + UTF-16LE path)
/// from an active `BeginFileMapEnumeration` handle.
pub unsafe extern "win64" fn GetNextFileMapContent(
    dw_flags: DWORD,
    h_enum: HANDLE,
    cb_buffer: SIZE_T,
    pv_buffer: LPVOID,
    pcb_required: *mut SIZE_T,
) -> BOOL {
    // Retail sfc_os!0x123a..0x1252 zeroes *pcbRequired and pvBuffer before
    // checking parameters. Validate guest writability before writing.
    if !pcb_required.is_null() {
        if inaccessible(pcb_required as usize, std::mem::size_of::<SIZE_T>(), true).is_some() {
            return fail(err::ERROR_NOACCESS);
        }
        pcb_required.write_unaligned(0);
    }
    if !pv_buffer.is_null() && cb_buffer != 0 {
        if inaccessible(pv_buffer as usize, cb_buffer, true).is_some() {
            return fail(err::ERROR_NOACCESS);
        }
        std::ptr::write_bytes(pv_buffer.cast::<u8>(), 0, cb_buffer);
    }

    if dw_flags != 0
        || h_enum.is_null()
        || pcb_required.is_null()
        || (cb_buffer != 0 && pv_buffer.is_null())
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }

    let saved_err = last_error();
    // Pin this cursor without holding the handle table across guest file I/O.
    let cursor = handle_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .get(&(h_enum as usize))
        .cloned();
    let Some(cursor) = cursor else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    let mut guard = cursor.lock().unwrap_or_else(|e| e.into_inner());
    let state = &mut *guard;

    loop {
        let entry_opt = {
            let Some(cdf) = state.current.as_mut() else {
                return fail(err::ERROR_NO_MORE_FILES);
            };
            match cdf.entry_name_utf16(state.entry_index) {
                Ok(v) => v,
                Err(code) => return fail(code),
            }
        };

        let entry_utf16 = match entry_opt {
            Some(name) => name,
            None => {
                if let Err(code) = state.load_next_file_map() {
                    return fail(code);
                }
                let Some(cdf) = state.current.as_mut() else {
                    return fail(err::ERROR_NO_MORE_FILES);
                };
                match cdf.entry_name_utf16(state.entry_index) {
                    Ok(Some(name)) => name,
                    Ok(None) => return fail(err::ERROR_NO_MORE_ITEMS),
                    Err(code) => return fail(code),
                }
            }
        };

        // Retail servicingcommon!0x6a609..0x6a61e skips "." directory self-entries.
        if entry_utf16.len() == 1 && entry_utf16[0] == b'.' as u16 {
            state.entry_index = state.entry_index.saturating_add(1);
            continue;
        }

        let prefix: &[u16] = match state.root_kind {
            0 => &[],
            1 => &state.win_prefix,
            2 => &state.drive_prefix,
            _ => return fail(ERROR_INTERNAL_ERROR),
        };

        let prefix_bytes = prefix.len().checked_mul(2);
        let map_dir_bytes = state.map_dir.len().checked_mul(2);
        let entry_bytes = entry_utf16.len().checked_mul(2);
        let required_size = match (prefix_bytes, map_dir_bytes, entry_bytes) {
            (Some(p), Some(d), Some(e)) => 12usize
                .checked_add(p)
                .and_then(|n| n.checked_add(d))
                .and_then(|n| n.checked_add(e)),
            _ => None,
        };
        let Some(required_size) = required_size else {
            return fail(ERROR_ARITHMETIC_OVERFLOW);
        };

        if cb_buffer < required_size {
            pcb_required.write_unaligned(required_size);
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }

        let mut payload: Vec<u16> =
            Vec::with_capacity(prefix.len() + state.map_dir.len() + entry_utf16.len() + 2);
        if !prefix.is_empty() {
            payload.extend_from_slice(prefix);
            payload.push(b'\\' as u16);
        }
        if !state.map_dir.is_empty() {
            payload.extend_from_slice(&state.map_dir);
            payload.push(b'\\' as u16);
        }
        payload.extend_from_slice(&entry_utf16);

        let payload_bytes = (payload.len() * 2) as u64;
        let out = pv_buffer.cast::<u8>();
        copy_nonoverlapping(payload_bytes.to_le_bytes().as_ptr(), out, 8);
        let mut cursor = out.add(8);
        for unit in payload {
            let le = unit.to_le_bytes();
            copy_nonoverlapping(le.as_ptr(), cursor, 2);
            cursor = cursor.add(2);
        }

        pcb_required.write_unaligned(required_size);
        state.entry_index = state.entry_index.saturating_add(1);
        set_last_error(saved_err);
        return TRUE;
    }
}

/// Closes an active FileMap enumeration handle created by
/// `BeginFileMapEnumeration`.
pub unsafe extern "win64" fn CloseFileMapEnumeration(h_enum: HANDLE) -> BOOL {
    if h_enum.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let removed = {
        let mut store = handle_store().lock().unwrap_or_else(|e| e.into_inner());
        store.entries.remove(&(h_enum as usize))
    };
    if removed.is_some() {
        TRUE
    } else {
        fail(err::ERROR_INVALID_HANDLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{CreateDirectoryW, WriteFile};
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;

    fn build_cdf_v1(
        map_dir: Option<&str>,
        root_kind: Option<u32>,
        entries: &[&str],
        toc_flags: u8,
        table0_flags: u8,
    ) -> Vec<u8> {
        // Blobs layout:
        //   0..strings.len()  : UTF-8 string blobs
        //   table0_blob_idx   : Table 0 (entries)
        //   table1_blob_idx   : Table 1 (optional dir metadata)
        //   toc_blob_idx      : TOC
        let mut strings: Vec<&str> = Vec::new();
        let dir_str_id = map_dir.map(|d| {
            let id = strings.len() as u32;
            strings.push(d);
            id
        });
        let entry_ids: Vec<u32> = entries
            .iter()
            .map(|e| {
                let id = strings.len() as u32;
                strings.push(e);
                id
            })
            .collect();

        let mut blobs: Vec<Vec<u8>> = strings.iter().map(|s| s.as_bytes().to_vec()).collect();
        let string_blob_ids: Vec<u32> = (0..strings.len() as u32).collect();

        // Table 0
        let table0_blob_idx = blobs.len() as u32;
        let mut t0 = Vec::new();
        let t0_hdr = ((entry_ids.len() as u32) << 8) | (table0_flags as u32);
        t0.extend_from_slice(&t0_hdr.to_le_bytes());
        if (table0_flags & 0x40) == 0 {
            for i in 0..entry_ids.len() {
                t0.extend_from_slice(&((0x1234_0000u32 + i as u32).to_le_bytes()));
            }
        }
        for &sid in &entry_ids {
            if (table0_flags & 0x10) != 0 {
                t0.extend_from_slice(&(sid as u16).to_le_bytes());
            } else {
                t0.extend_from_slice(&sid.to_le_bytes());
            }
        }
        for i in 0..entry_ids.len() {
            let val = (i as u32) + 10;
            if (table0_flags & 0x20) != 0 {
                t0.extend_from_slice(&(val as u16).to_le_bytes());
            } else {
                t0.extend_from_slice(&val.to_le_bytes());
            }
        }
        blobs.push(t0);

        // Table 1 (optional)
        let mut toc_pairs: Vec<(u32, u32)> = vec![(0, table0_blob_idx)];
        if dir_str_id.is_some() || root_kind.is_some() {
            let table1_blob_idx = blobs.len() as u32;
            let mut t1 = Vec::new();
            t1.extend_from_slice(&dir_str_id.unwrap_or(u32::MAX).to_le_bytes());
            if let Some(rk) = root_kind {
                t1.extend_from_slice(&rk.to_le_bytes());
            }
            blobs.push(t1);
            toc_pairs.push((1, table1_blob_idx));
        }

        // TOC blob
        let toc_blob_idx = blobs.len() as u32;
        let mut toc = Vec::new();
        let toc_hdr = ((toc_pairs.len() as u32) << 8) | (toc_flags as u32);
        toc.extend_from_slice(&toc_hdr.to_le_bytes());
        for &(k, _) in &toc_pairs {
            if (toc_flags & 0x10) != 0 {
                toc.extend_from_slice(&(k as u16).to_le_bytes());
            } else {
                toc.extend_from_slice(&k.to_le_bytes());
            }
        }
        for &(_, v) in &toc_pairs {
            if (toc_flags & 0x20) != 0 {
                toc.extend_from_slice(&(v as u16).to_le_bytes());
            } else {
                toc.extend_from_slice(&v.to_le_bytes());
            }
        }
        blobs.push(toc);

        let blob_table_off = CDF_HEADER_SIZE;
        let string_table_off = blob_table_off + blobs.len() * 8;
        let data_off = string_table_off + string_blob_ids.len() * 4;

        let mut out = vec![0u8; data_off];
        out[0x00..0x04].copy_from_slice(&CDF_MAGIC_PCMH.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&CDF_VERSION_1.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&(blobs.len() as u32).to_le_bytes());
        out[0x18..0x1c].copy_from_slice(&(blob_table_off as u32).to_le_bytes());
        out[0x1c..0x20].copy_from_slice(&(string_blob_ids.len() as u32).to_le_bytes());
        out[0x20..0x24].copy_from_slice(&(string_table_off as u32).to_le_bytes());
        out[0x3c..0x40].copy_from_slice(&toc_blob_idx.to_le_bytes());

        for (i, blob) in blobs.iter().enumerate() {
            let off = out.len() as u32;
            let word0 = (blob.len() as u32) & 0x00FF_FFFF;
            let desc = blob_table_off + i * 8;
            out[desc..desc + 4].copy_from_slice(&word0.to_le_bytes());
            out[desc + 4..desc + 8].copy_from_slice(&off.to_le_bytes());
            out.extend_from_slice(blob);
        }
        for (i, &bid) in string_blob_ids.iter().enumerate() {
            let pos = string_table_off + i * 4;
            out[pos..pos + 4].copy_from_slice(&bid.to_le_bytes());
        }
        out
    }

    unsafe fn win_mkdir(path: &str) {
        let w = to_wide_z(path);
        assert_eq!(CreateDirectoryW(w.as_ptr(), null_mut()), TRUE);
    }

    unsafe fn win_write_file(path: &str, data: &[u8]) {
        let w = to_wide_z(path);
        let h = CreateFileW(
            w.as_ptr(),
            GENERIC_WRITE,
            0,
            null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        assert_ne!(h, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_eq!(
            WriteFile(
                h,
                data.as_ptr().cast(),
                data.len() as u32,
                &mut written,
                null_mut()
            ),
            TRUE
        );
        assert_eq!(written as usize, data.len());
        assert_eq!(CloseHandle(h), TRUE);
    }

    fn decode_content_record(buf: &[u8]) -> (usize, String) {
        assert!(buf.len() >= 8);
        let byte_len = u64::from_le_bytes(buf[0..8].try_into().unwrap()) as usize;
        assert!(8 + byte_len <= buf.len());
        assert_eq!(byte_len % 2, 0);
        let units: Vec<u16> = buf[8..8 + byte_len]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        (byte_len, String::from_utf16(&units).unwrap())
    }

    #[test]
    fn retail_validation_prezero_and_empty_missing_errors() {
        let _mount = crate::path::tests::temp_mount(r"Q:\sfc-filemap-empty");
        unsafe {
            // BeginFileMapEnumeration validation and *phEnum zeroing before flag check.
            assert_eq!(BeginFileMapEnumeration(0, null(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                BeginFileMapEnumeration(0, null(), usize::MAX as *mut HANDLE),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            let mut h_bytes = [0xAAu8; 10];
            let h_ptr = h_bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(BeginFileMapEnumeration(2, null(), h_ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(h_ptr.read_unaligned(), null_mut());
            assert_eq!([h_bytes[0], h_bytes[9]], [0xAA, 0xAA]);

            // Short and raw NT paths rejected.
            let short_w = to_wide_z("Q");
            assert_eq!(BeginFileMapEnumeration(0, short_w.as_ptr(), h_ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let nt_w = to_wide_z(r"\??\Q:\sfc-filemap-empty\Windows");
            assert_eq!(BeginFileMapEnumeration(0, nt_w.as_ptr(), h_ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // Missing WinSxS\FileMaps fails with path/file not found.
            win_mkdir(r"Q:\sfc-filemap-empty\Windows");
            let win_w = to_wide_z(r"Q:\sfc-filemap-empty\Windows");
            assert_eq!(BeginFileMapEnumeration(0, win_w.as_ptr(), h_ptr), FALSE);
            assert!(matches!(
                last_error(),
                err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND
            ));

            // Empty WinSxS\FileMaps (only a subdirectory) fails with ERROR_NO_MORE_FILES.
            win_mkdir(r"Q:\sfc-filemap-empty\Windows\WinSxS");
            win_mkdir(r"Q:\sfc-filemap-empty\Windows\WinSxS\FileMaps");
            win_mkdir(r"Q:\sfc-filemap-empty\Windows\WinSxS\FileMaps\subdir_ignored");
            assert_eq!(BeginFileMapEnumeration(0, win_w.as_ptr(), h_ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(h_ptr.read_unaligned(), null_mut());

            // Corrupt non-CDF file fails with ERROR_INVALID_PARAMETER.
            win_write_file(
                r"Q:\sfc-filemap-empty\Windows\WinSxS\FileMaps\00_bad.cdf-ms",
                b"not a valid PcmH file",
            );
            assert_eq!(BeginFileMapEnumeration(0, win_w.as_ptr(), h_ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);

            // GetNextFileMapContent pre-zeroes outputs even on invalid args.
            let mut req_bytes = [0xCCu8; 10];
            let req_ptr = req_bytes.as_mut_ptr().add(1).cast::<SIZE_T>();
            let mut buf = [0xDDu8; 24];
            assert_eq!(
                GetNextFileMapContent(
                    1,
                    0x1234 as HANDLE,
                    buf.len(),
                    buf.as_mut_ptr().cast(),
                    req_ptr
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(req_ptr.read_unaligned(), 0);
            assert_eq!(buf, [0u8; 24]);

            assert_eq!(
                GetNextFileMapContent(0, null_mut(), 0, null_mut(), req_ptr),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetNextFileMapContent(0, 0x1234 as HANDLE, 16, null_mut(), req_ptr),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetNextFileMapContent(0, 0x1234 as HANDLE, 0, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetNextFileMapContent(0, 0x1234 as HANDLE, 0, null_mut(), req_ptr),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            // CloseFileMapEnumeration validation.
            assert_eq!(CloseFileMapEnumeration(null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CloseFileMapEnumeration(0x1234 as HANDLE), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn enumerates_custom_windows_dir_across_multiple_cdf_formats_and_roots() {
        let _mount = crate::path::tests::temp_mount(r"Q:\sfc-filemap-multi");
        unsafe {
            win_mkdir(r"Q:\sfc-filemap-multi\Img");
            win_mkdir(r"Q:\sfc-filemap-multi\Img\Windows");
            win_mkdir(r"Q:\sfc-filemap-multi\Img\Windows\WinSxS");
            win_mkdir(r"Q:\sfc-filemap-multi\Img\Windows\WinSxS\FileMaps");
            win_mkdir(r"Q:\sfc-filemap-multi\Img\Windows\WinSxS\FileMaps\nested_dir");

            // File 1: root_kind=1 (win_prefix), compact u16 TOC + u16/no-hash Table 0, with "." skip.
            let f1 = build_cdf_v1(
                Some("System32"),
                Some(1),
                &[".", "alpha.dll", "beta.exe"],
                0x30,
                0x70,
            );
            // File 2: root_kind=2 (drive_prefix = parent of Windows dir), u32 TOC + hashed u32 Table 0.
            let f2 = build_cdf_v1(Some("ProgramData"), Some(2), &["gamma.dat"], 0x00, 0x00);
            // File 3: root_kind=0 (no prefix, empty leading backslash omitted), mixed u16/u32.
            let f3 = build_cdf_v1(Some("Relative"), Some(0), &["delta.bin"], 0x10, 0x60);

            win_write_file(
                r"Q:\sfc-filemap-multi\Img\Windows\WinSxS\FileMaps\01_sys.cdf-ms",
                &f1,
            );
            win_write_file(
                r"Q:\sfc-filemap-multi\Img\Windows\WinSxS\FileMaps\02_drv.cdf-ms",
                &f2,
            );
            win_write_file(
                r"Q:\sfc-filemap-multi\Img\Windows\WinSxS\FileMaps\03_rel.cdf-ms",
                &f3,
            );

            // Bit 0 flag (1) and trailing backslash are both accepted.
            let win_w = to_wide_z(r"Q:\sfc-filemap-multi\Img\Windows\\");
            let mut h: HANDLE = null_mut();
            set_last_error(0x5151);
            assert_eq!(BeginFileMapEnumeration(1, win_w.as_ptr(), &mut h), TRUE);
            assert!(!h.is_null());
            assert_eq!(last_error(), 0x5151);

            let expected = [
                r"\??\Q:\sfc-filemap-multi\Img\Windows\System32\alpha.dll",
                r"\??\Q:\sfc-filemap-multi\Img\Windows\System32\beta.exe",
                r"\??\Q:\sfc-filemap-multi\Img\ProgramData\gamma.dat",
                r"Relative\delta.bin",
            ];

            for (idx, exp) in expected.iter().enumerate() {
                // Probe size with cbBuffer = 0 (unaligned pcbRequired).
                let mut req_raw = [0x99u8; 10];
                let req_ptr = req_raw.as_mut_ptr().add(1).cast::<SIZE_T>();
                assert_eq!(GetNextFileMapContent(0, h, 0, null_mut(), req_ptr), FALSE);
                assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                let needed = req_ptr.read_unaligned();
                assert!(needed >= 8 + exp.len() * 2);

                // Retrieve into unaligned buffer of exact required size.
                let mut raw_buf = vec![0xEEu8; needed + 2];
                let buf_ptr = raw_buf.as_mut_ptr().add(1);
                set_last_error(0x6161 + idx as u32);
                assert_eq!(
                    GetNextFileMapContent(0, h, needed, buf_ptr.cast(), req_ptr),
                    TRUE
                );
                assert_eq!(last_error(), 0x6161 + idx as u32);
                assert_eq!(req_ptr.read_unaligned(), needed);
                assert_eq!([raw_buf[0], raw_buf[needed + 1]], [0xEE, 0xEE]);

                let (byte_len, text) = decode_content_record(&raw_buf[1..1 + needed]);
                assert_eq!(byte_len, exp.len() * 2);
                assert_eq!(text, *exp);
            }

            // Exhausted enumeration returns ERROR_NO_MORE_FILES.
            let mut req: SIZE_T = 77;
            assert_eq!(GetNextFileMapContent(0, h, 0, null_mut(), &mut req), FALSE);
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(req, 0);

            assert_eq!(CloseFileMapEnumeration(h), TRUE);
            assert_eq!(CloseFileMapEnumeration(h), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn null_windows_dir_uses_systemroot_and_system_drive_prefixes() {
        let _mount = crate::path::tests::temp_mount(r"C:\Windows\WinSxS\FileMaps");
        unsafe {
            let f1 = build_cdf_v1(Some("System32"), Some(1), &["kernel32.dll"], 0x30, 0x70);
            let f2 = build_cdf_v1(None, Some(2), &["bootmgr"], 0x30, 0x70);
            win_write_file(r"C:\Windows\WinSxS\FileMaps\a_win.cdf-ms", &f1);
            win_write_file(r"C:\Windows\WinSxS\FileMaps\b_drv.cdf-ms", &f2);

            let mut h: HANDLE = null_mut();
            assert_eq!(BeginFileMapEnumeration(0, null(), &mut h), TRUE);
            assert!(!h.is_null());

            let expected = [r"\SystemRoot\System32\kernel32.dll", r"\??\C:\bootmgr"];
            for exp in expected {
                let mut req: SIZE_T = 0;
                assert_eq!(GetNextFileMapContent(0, h, 0, null_mut(), &mut req), FALSE);
                assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                let mut buf = vec![0u8; req];
                assert_eq!(
                    GetNextFileMapContent(0, h, req, buf.as_mut_ptr().cast(), &mut req),
                    TRUE
                );
                let (_, text) = decode_content_record(&buf);
                assert_eq!(text, exp);
            }

            let mut req: SIZE_T = 0;
            assert_eq!(GetNextFileMapContent(0, h, 0, null_mut(), &mut req), FALSE);
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(CloseFileMapEnumeration(h), TRUE);
        }
    }

    #[test]
    fn dot_only_file_advances_and_invalid_root_kind_reports_internal_error() {
        let _mount = crate::path::tests::temp_mount(r"Q:\sfc-filemap-edge");
        unsafe {
            win_mkdir(r"Q:\sfc-filemap-edge\Windows");
            win_mkdir(r"Q:\sfc-filemap-edge\Windows\WinSxS");
            win_mkdir(r"Q:\sfc-filemap-edge\Windows\WinSxS\FileMaps");

            let dot_only = build_cdf_v1(Some("DirA"), Some(1), &["."], 0x30, 0x70);
            let bad_root = build_cdf_v1(Some("DirB"), Some(3), &["bad.dll"], 0x30, 0x70);
            win_write_file(
                r"Q:\sfc-filemap-edge\Windows\WinSxS\FileMaps\01_dot.cdf-ms",
                &dot_only,
            );
            win_write_file(
                r"Q:\sfc-filemap-edge\Windows\WinSxS\FileMaps\02_badroot.cdf-ms",
                &bad_root,
            );

            let win_w = to_wide_z(r"Q:\sfc-filemap-edge\Windows");
            let mut h: HANDLE = null_mut();
            assert_eq!(BeginFileMapEnumeration(0, win_w.as_ptr(), &mut h), TRUE);
            assert!(!h.is_null());

            // Skips "." in 01_dot.cdf-ms, advances to 02_badroot.cdf-ms, rejects root_kind=3.
            let mut req: SIZE_T = 0x55;
            assert_eq!(GetNextFileMapContent(0, h, 0, null_mut(), &mut req), FALSE);
            assert_eq!(last_error(), ERROR_INTERNAL_ERROR);
            assert_eq!(req, 0);

            // Inaccessible pointers rejected cleanly without crashing.
            assert_eq!(
                GetNextFileMapContent(0, h, 16, usize::MAX as LPVOID, &mut req),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                GetNextFileMapContent(0, h, 0, null_mut(), usize::MAX as *mut SIZE_T),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            assert_eq!(CloseFileMapEnumeration(h), TRUE);
        }
    }
}
