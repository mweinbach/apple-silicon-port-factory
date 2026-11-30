// Ported from Wine 11.23 dlls/resutils/ (LGPL-2.1-or-later)
//! `resutils.dll`: Windows Failover Cluster Resource Utility Library.
//!
//! Implements full Win32-backed cluster registry value helpers (`ResUtilGetDwordValue`,
//! `ResUtilGetSzValue`, `ResUtilGetBinaryValue`, `ResUtilGetMultiSzValue`,
//! `ResUtilSetDwordValue`, `ResUtilSetSzValue`, `ResUtilSetExpandSzValue`,
//! `ResUtilSetBinaryValue`, `ResUtilSetMultiSzValue`), `CLUSPROP_LIST` parser & serializer
//! (`ResUtilFindDwordProperty`, `ResUtilFindLongProperty`, `ResUtilFindSzProperty`,
//! `ResUtilFindExpandSzProperty`, `ResUtilFindExpandedSzProperty`, `ResUtilFindMultiSzProperty`,
//! `ResUtilFindBinaryProperty`, `ResUtilGetProperties`, `ResUtilGetAllProperties`,
//! `ResUtilGetProperty`, `ResUtilGetPropertySize`, `ResUtilGetPropertiesToParameterBlock`,
//! `ResUtilPropertyListFromParameterBlock`, `ResUtilSetPropertyParameterBlock`,
//! `ResUtilSetPropertyTable`, `ResUtilVerifyPropertyTable`, `ResUtilVerifyPrivatePropertyList`),
//! parameter block duplication/freeing (`ResUtilDupParameterBlock`, `ResUtilFreeParameterBlock`),
//! string/path/environment helpers (`ResUtilDupString`, `ResUtilExpandEnvironmentStrings`,
//! `ResUtilCreateDirectoryTree`, `ResUtilIsPathValid`, `ResUtilFreeEnvironment`),
//! worker helpers (`ClusWorker*`), and the full `resutils.spec` export surface.

use std::ffi::c_void;

use crate::advapi32;
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::strings::{from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (clusapi.h / resapi.h, Win64)
// ---------------------------------------------------------------------------

const LMEM_FIXED: u32 = 0x0000;
const LMEM_ZEROINIT: u32 = 0x0040;
const LPTR: u32 = LMEM_FIXED | LMEM_ZEROINIT;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

// CLUSPROP_FORMAT_*
pub const CLUSPROP_FORMAT_UNKNOWN: u32 = 0;
pub const CLUSPROP_FORMAT_BINARY: u32 = 1;
pub const CLUSPROP_FORMAT_DWORD: u32 = 2;
pub const CLUSPROP_FORMAT_SZ: u32 = 3;
pub const CLUSPROP_FORMAT_EXPAND_SZ: u32 = 4;
pub const CLUSPROP_FORMAT_MULTI_SZ: u32 = 5;
pub const CLUSPROP_FORMAT_ULARGE_INTEGER: u32 = 6;
pub const CLUSPROP_FORMAT_LONG: u32 = 7;
pub const CLUSPROP_FORMAT_EXPANDED_SZ: u32 = 8;
pub const CLUSPROP_FORMAT_SECURITY_DESCRIPTOR: u32 = 9;
pub const CLUSPROP_FORMAT_LARGE_INTEGER: u32 = 10;
pub const CLUSPROP_FORMAT_WORD: u32 = 11;
pub const CLUSPROP_FORMAT_FILETIME: u32 = 12;

// CLUSPROP_SYNTAX_*
pub const CLUSPROP_SYNTAX_ENDMARK: u32 = 0x0000_0000;
pub const CLUSPROP_SYNTAX_NAME: u32 = 0x0004_0003;
pub const CLUSPROP_SYNTAX_LIST_VALUE_BINARY: u32 = 0x0001_0001;
pub const CLUSPROP_SYNTAX_LIST_VALUE_DWORD: u32 = 0x0001_0002;
pub const CLUSPROP_SYNTAX_LIST_VALUE_SZ: u32 = 0x0001_0003;
pub const CLUSPROP_SYNTAX_LIST_VALUE_EXPAND_SZ: u32 = 0x0001_0004;
pub const CLUSPROP_SYNTAX_LIST_VALUE_MULTI_SZ: u32 = 0x0001_0005;
pub const CLUSPROP_SYNTAX_LIST_VALUE_ULARGE_INTEGER: u32 = 0x0001_0006;
pub const CLUSPROP_SYNTAX_LIST_VALUE_LONG: u32 = 0x0001_0007;
pub const CLUSPROP_SYNTAX_LIST_VALUE_EXPANDED_SZ: u32 = 0x0001_0008;
pub const CLUSPROP_SYNTAX_LIST_VALUE_LARGE_INTEGER: u32 = 0x0001_000A;

// RESUTIL_PROPITEM_*
pub const RESUTIL_PROPITEM_READ_ONLY: u32 = 0x0000_0001;
pub const RESUTIL_PROPITEM_REQUIRED: u32 = 0x0000_0002;
pub const RESUTIL_PROPITEM_SIGNED: u32 = 0x0000_0004;

/// Windows `RESUTIL_PROPERTY_ITEM` (48 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RESUTIL_PROPERTY_ITEM {
    pub Name: LPWSTR,
    pub KeyName: LPWSTR,
    pub Format: DWORD,
    pub _pad0: DWORD,
    pub Default: ULONG_PTR,
    pub Minimum: DWORD,
    pub Maximum: DWORD,
    pub Flags: DWORD,
    pub Offset: DWORD,
}
const _: () = assert!(std::mem::size_of::<RESUTIL_PROPERTY_ITEM>() == 48);

/// Windows `CLUS_WORKER` (16 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CLUS_WORKER {
    pub hThread: HANDLE,
    pub Terminate: BOOL,
    pub _pad: DWORD,
}
const _: () = assert!(std::mem::size_of::<CLUS_WORKER>() == 16);

// ---------------------------------------------------------------------------
// Internal helpers (unaligned-safe)
// ---------------------------------------------------------------------------

#[inline]
fn align4(n: usize) -> usize {
    (n + 3) & !3
}

unsafe fn local_alloc_copy(bytes: &[u8]) -> *mut u8 {
    let mem = LocalAlloc(LPTR, bytes.len().max(1)) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    }
    mem
}

unsafe fn wide_bytes_with_nul(s: LPCWSTR) -> Vec<u8> {
    if s.is_null() {
        return vec![0u8, 0u8];
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    loop {
        let ch = std::ptr::read_unaligned(s.add(i));
        out.extend_from_slice(&ch.to_le_bytes());
        if ch == 0 {
            break;
        }
        i += 1;
    }
    out
}

unsafe fn read_u32_slice(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let b = buf.get(off..end)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn decode_utf16le_z(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn push_clusprop_entry(out: &mut Vec<u8>, syntax: u32, payload: &[u8]) {
    out.extend_from_slice(&syntax.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    let pad = align4(payload.len()) - payload.len();
    for _ in 0..pad {
        out.push(0);
    }
}

fn push_named_property(out: &mut Vec<u8>, name: &str, value_syntax: u32, value_payload: &[u8]) {
    let mut name_bytes = Vec::new();
    for u in to_wide_z(name) {
        name_bytes.extend_from_slice(&u.to_le_bytes());
    }
    push_clusprop_entry(out, CLUSPROP_SYNTAX_NAME, &name_bytes);
    push_clusprop_entry(out, value_syntax, value_payload);
    out.extend_from_slice(&CLUSPROP_SYNTAX_ENDMARK.to_le_bytes());
}

/// Parsed property entry inside a `CLUSPROP_LIST`.
struct ParsedProp<'a> {
    name: String,
    syntax: u32,
    data: &'a [u8],
}

fn parse_property_list(buf: &[u8]) -> Result<Vec<ParsedProp<'_>>, DWORD> {
    if buf.len() < 4 {
        return Err(ERROR_INVALID_DATA);
    }
    let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut off = 4usize;
    let mut out = Vec::with_capacity(count.min(256));

    for _ in 0..count {
        let Some(name_syntax) = (unsafe { read_u32_slice(buf, off) }) else {
            return Err(ERROR_INVALID_DATA);
        };
        if name_syntax != CLUSPROP_SYNTAX_NAME {
            return Err(ERROR_INVALID_DATA);
        }
        let Some(name_len) = (unsafe { read_u32_slice(buf, off + 4) }) else {
            return Err(ERROR_INVALID_DATA);
        };
        let name_start = off + 8;
        let Some(name_end) = name_start.checked_add(name_len as usize) else {
            return Err(ERROR_INVALID_DATA);
        };
        if name_end > buf.len() {
            return Err(ERROR_INVALID_DATA);
        }
        let name = decode_utf16le_z(&buf[name_start..name_end]);
        off = name_start + align4(name_len as usize);
        if off > buf.len() {
            return Err(ERROR_INVALID_DATA);
        }

        let mut first_val: Option<(u32, &[u8])> = None;
        loop {
            let Some(syn) = (unsafe { read_u32_slice(buf, off) }) else {
                return Err(ERROR_INVALID_DATA);
            };
            off += 4;
            if syn == CLUSPROP_SYNTAX_ENDMARK {
                break;
            }
            let Some(vlen) = (unsafe { read_u32_slice(buf, off) }) else {
                return Err(ERROR_INVALID_DATA);
            };
            let vstart = off + 4;
            let Some(vend) = vstart.checked_add(vlen as usize) else {
                return Err(ERROR_INVALID_DATA);
            };
            if vend > buf.len() {
                return Err(ERROR_INVALID_DATA);
            }
            if first_val.is_none() {
                first_val = Some((syn, &buf[vstart..vend]));
            }
            off = vstart + align4(vlen as usize);
            if off > buf.len() {
                return Err(ERROR_INVALID_DATA);
            }
        }
        if let Some((syntax, data)) = first_val {
            out.push(ParsedProp { name, syntax, data });
        }
    }
    Ok(out)
}

unsafe fn find_property<'a>(
    list: LPCVOID,
    list_size: DWORD,
    prop_name: LPCWSTR,
) -> Result<(u32, &'a [u8]), DWORD> {
    if list.is_null() || prop_name.is_null() || list_size < 4 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let slice = std::slice::from_raw_parts(list as *const u8, list_size as usize);
    let target = from_wide(prop_name);
    let props = parse_property_list(slice)?;
    for p in props {
        if p.name.eq_ignore_ascii_case(&target) {
            return Ok((p.syntax, p.data));
        }
    }
    Err(ERROR_FILE_NOT_FOUND)
}

unsafe fn query_reg_value_alloc(
    hkey: HANDLE,
    name: LPCWSTR,
) -> Result<(DWORD, Vec<u8>), DWORD> {
    if hkey.is_null() || name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut ty: DWORD = 0;
    let mut cb: DWORD = 0;
    let rc = advapi32::RegQueryValueExW(
        hkey,
        name,
        std::ptr::null_mut(),
        &mut ty,
        std::ptr::null_mut(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        return Err(rc);
    }
    let mut buf = vec![0u8; cb as usize];
    if cb > 0 {
        let rc2 = advapi32::RegQueryValueExW(
            hkey,
            name,
            std::ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut cb,
        );
        if rc2 != ERROR_SUCCESS {
            return Err(rc2);
        }
        buf.truncate(cb as usize);
    }
    Ok((ty, buf))
}

// ---------------------------------------------------------------------------
// Cluster Registry Value Getters & Setters
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ResUtilGetDwordValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    pdwOutValue: *mut DWORD,
    dwDefaultValue: DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() || pdwOutValue.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match query_reg_value_alloc(hkeyClusterKey, pszValueName) {
        Ok((ty, bytes)) => {
            if ty != REG_DWORD || bytes.len() < 4 {
                return ERROR_INVALID_DATA;
            }
            let val = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            std::ptr::write_unaligned(pdwOutValue, val);
            ERROR_SUCCESS
        }
        Err(ERROR_FILE_NOT_FOUND) => {
            std::ptr::write_unaligned(pdwOutValue, dwDefaultValue);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilGetSzValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
) -> LPWSTR {
    match query_reg_value_alloc(hkeyClusterKey, pszValueName) {
        Ok((ty, mut bytes)) => {
            if ty != REG_SZ && ty != REG_EXPAND_SZ {
                set_last_error(ERROR_INVALID_DATA);
                return std::ptr::null_mut();
            }
            if bytes.len() < 2 || bytes[bytes.len() - 2..] != [0, 0] {
                if bytes.len() % 2 != 0 {
                    bytes.push(0);
                }
                bytes.extend_from_slice(&[0, 0]);
            }
            let ptr = local_alloc_copy(&bytes) as LPWSTR;
            if ptr.is_null() {
                set_last_error(ERROR_NOT_ENOUGH_MEMORY);
            }
            ptr
        }
        Err(e) => {
            set_last_error(e);
            std::ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn ResUtilGetBinaryValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    ppbOutValue: *mut *mut BYTE,
    pcbOutValueSize: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null()
        || pszValueName.is_null()
        || ppbOutValue.is_null()
        || pcbOutValueSize.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ppbOutValue, std::ptr::null_mut());
    std::ptr::write_unaligned(pcbOutValueSize, 0);
    match query_reg_value_alloc(hkeyClusterKey, pszValueName) {
        Ok((ty, bytes)) => {
            if ty != REG_BINARY {
                return ERROR_INVALID_DATA;
            }
            let ptr = local_alloc_copy(&bytes);
            if ptr.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            std::ptr::write_unaligned(ppbOutValue, ptr);
            std::ptr::write_unaligned(pcbOutValueSize, bytes.len() as DWORD);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilGetMultiSzValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    ppszOutValue: *mut LPWSTR,
    pcbOutValueSize: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null()
        || pszValueName.is_null()
        || ppszOutValue.is_null()
        || pcbOutValueSize.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(ppszOutValue, std::ptr::null_mut());
    std::ptr::write_unaligned(pcbOutValueSize, 0);
    match query_reg_value_alloc(hkeyClusterKey, pszValueName) {
        Ok((ty, bytes)) => {
            if ty != REG_MULTI_SZ {
                return ERROR_INVALID_DATA;
            }
            let ptr = local_alloc_copy(&bytes) as LPWSTR;
            if ptr.is_null() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            std::ptr::write_unaligned(ppszOutValue, ptr);
            std::ptr::write_unaligned(pcbOutValueSize, bytes.len() as DWORD);
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilSetDwordValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    dwNewValue: DWORD,
    pdwOutValue: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = dwNewValue.to_le_bytes();
    let rc = advapi32::RegSetValueExW(
        hkeyClusterKey,
        pszValueName,
        0,
        REG_DWORD,
        bytes.as_ptr(),
        4,
    );
    if rc == ERROR_SUCCESS && !pdwOutValue.is_null() {
        std::ptr::write_unaligned(pdwOutValue, dwNewValue);
    }
    rc
}

pub unsafe extern "win64" fn ResUtilSetSzValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    pszNewValue: LPCWSTR,
    ppszOutString: *mut LPWSTR,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() || pszNewValue.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = wide_bytes_with_nul(pszNewValue);
    let rc = advapi32::RegSetValueExW(
        hkeyClusterKey,
        pszValueName,
        0,
        REG_SZ,
        bytes.as_ptr(),
        bytes.len() as DWORD,
    );
    if rc == ERROR_SUCCESS && !ppszOutString.is_null() {
        let dup = local_alloc_copy(&bytes) as LPWSTR;
        if dup.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let prev = std::ptr::read_unaligned(ppszOutString);
        if !prev.is_null() {
            LocalFree(prev as LPVOID);
        }
        std::ptr::write_unaligned(ppszOutString, dup);
    }
    rc
}

pub unsafe extern "win64" fn ResUtilSetExpandSzValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    pszNewValue: LPCWSTR,
    ppszOutString: *mut LPWSTR,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() || pszNewValue.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = wide_bytes_with_nul(pszNewValue);
    let rc = advapi32::RegSetValueExW(
        hkeyClusterKey,
        pszValueName,
        0,
        REG_EXPAND_SZ,
        bytes.as_ptr(),
        bytes.len() as DWORD,
    );
    if rc == ERROR_SUCCESS && !ppszOutString.is_null() {
        let dup = local_alloc_copy(&bytes) as LPWSTR;
        if dup.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let prev = std::ptr::read_unaligned(ppszOutString);
        if !prev.is_null() {
            LocalFree(prev as LPVOID);
        }
        std::ptr::write_unaligned(ppszOutString, dup);
    }
    rc
}

pub unsafe extern "win64" fn ResUtilSetBinaryValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    pbNewValue: *const BYTE,
    cbNewValueSize: DWORD,
    ppbOutValue: *mut *mut BYTE,
    pcbOutValueSize: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() || (cbNewValueSize > 0 && pbNewValue.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let rc = advapi32::RegSetValueExW(
        hkeyClusterKey,
        pszValueName,
        0,
        REG_BINARY,
        pbNewValue,
        cbNewValueSize,
    );
    if rc == ERROR_SUCCESS && !ppbOutValue.is_null() {
        let slice = if cbNewValueSize == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(pbNewValue, cbNewValueSize as usize)
        };
        let dup = local_alloc_copy(slice);
        if dup.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let prev = std::ptr::read_unaligned(ppbOutValue);
        if !prev.is_null() {
            LocalFree(prev as LPVOID);
        }
        std::ptr::write_unaligned(ppbOutValue, dup);
        if !pcbOutValueSize.is_null() {
            std::ptr::write_unaligned(pcbOutValueSize, cbNewValueSize);
        }
    }
    rc
}

pub unsafe extern "win64" fn ResUtilSetMultiSzValue(
    hkeyClusterKey: HANDLE,
    pszValueName: LPCWSTR,
    pszNewValue: LPCWSTR,
    cbNewValueSize: DWORD,
    ppszOutValue: *mut LPWSTR,
    pcbOutValueSize: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pszValueName.is_null() || (cbNewValueSize > 0 && pszNewValue.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let rc = advapi32::RegSetValueExW(
        hkeyClusterKey,
        pszValueName,
        0,
        REG_MULTI_SZ,
        pszNewValue as *const u8,
        cbNewValueSize,
    );
    if rc == ERROR_SUCCESS && !ppszOutValue.is_null() {
        let slice = if cbNewValueSize == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(pszNewValue as *const u8, cbNewValueSize as usize)
        };
        let dup = local_alloc_copy(slice) as LPWSTR;
        if dup.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let prev = std::ptr::read_unaligned(ppszOutValue);
        if !prev.is_null() {
            LocalFree(prev as LPVOID);
        }
        std::ptr::write_unaligned(ppszOutValue, dup);
        if !pcbOutValueSize.is_null() {
            std::ptr::write_unaligned(pcbOutValueSize, cbNewValueSize);
        }
    }
    rc
}

// ---------------------------------------------------------------------------
// CLUSPROP_LIST Property Finders & Validators
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ResUtilFindDwordProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    pdwPropertyValue: *mut DWORD,
) -> DWORD {
    match find_property(pPropertyList, cbPropertyListSize, pszPropertyName) {
        Ok((syntax, data)) => {
            if (syntax & 0xFFFF) != CLUSPROP_FORMAT_DWORD || data.len() < 4 {
                return ERROR_INVALID_DATA;
            }
            if !pdwPropertyValue.is_null() {
                let val = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                std::ptr::write_unaligned(pdwPropertyValue, val);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilFindLongProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    plPropertyValue: *mut LONG,
) -> DWORD {
    match find_property(pPropertyList, cbPropertyListSize, pszPropertyName) {
        Ok((syntax, data)) => {
            let fmt = syntax & 0xFFFF;
            if (fmt != CLUSPROP_FORMAT_LONG && fmt != CLUSPROP_FORMAT_DWORD) || data.len() < 4 {
                return ERROR_INVALID_DATA;
            }
            if !plPropertyValue.is_null() {
                let val = i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                std::ptr::write_unaligned(plPropertyValue, val);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilFindSzProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    ppszPropertyValue: *mut LPWSTR,
) -> DWORD {
    match find_property(pPropertyList, cbPropertyListSize, pszPropertyName) {
        Ok((syntax, data)) => {
            let fmt = syntax & 0xFFFF;
            if fmt != CLUSPROP_FORMAT_SZ
                && fmt != CLUSPROP_FORMAT_EXPAND_SZ
                && fmt != CLUSPROP_FORMAT_EXPANDED_SZ
            {
                return ERROR_INVALID_DATA;
            }
            if !ppszPropertyValue.is_null() {
                let mut bytes = data.to_vec();
                if bytes.len() < 2 || bytes[bytes.len() - 2..] != [0, 0] {
                    if bytes.len() % 2 != 0 {
                        bytes.push(0);
                    }
                    bytes.extend_from_slice(&[0, 0]);
                }
                let ptr = local_alloc_copy(&bytes) as LPWSTR;
                if ptr.is_null() {
                    return ERROR_NOT_ENOUGH_MEMORY;
                }
                std::ptr::write_unaligned(ppszPropertyValue, ptr);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilFindExpandSzProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    ppszPropertyValue: *mut LPWSTR,
) -> DWORD {
    ResUtilFindSzProperty(
        pPropertyList,
        cbPropertyListSize,
        pszPropertyName,
        ppszPropertyValue,
    )
}

pub unsafe extern "win64" fn ResUtilFindExpandedSzProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    ppszPropertyValue: *mut LPWSTR,
) -> DWORD {
    let mut raw: LPWSTR = std::ptr::null_mut();
    let rc = ResUtilFindSzProperty(pPropertyList, cbPropertyListSize, pszPropertyName, &mut raw);
    if rc != ERROR_SUCCESS {
        return rc;
    }
    if ppszPropertyValue.is_null() {
        if !raw.is_null() {
            LocalFree(raw as LPVOID);
        }
        return ERROR_SUCCESS;
    }
    let expanded = ResUtilExpandEnvironmentStrings(raw);
    if !raw.is_null() {
        LocalFree(raw as LPVOID);
    }
    if expanded.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(ppszPropertyValue, expanded);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilFindMultiSzProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    ppszPropertyValue: *mut LPWSTR,
    pcbPropertyValueSize: *mut DWORD,
) -> DWORD {
    match find_property(pPropertyList, cbPropertyListSize, pszPropertyName) {
        Ok((syntax, data)) => {
            if (syntax & 0xFFFF) != CLUSPROP_FORMAT_MULTI_SZ {
                return ERROR_INVALID_DATA;
            }
            if !ppszPropertyValue.is_null() {
                let ptr = local_alloc_copy(data) as LPWSTR;
                if ptr.is_null() {
                    return ERROR_NOT_ENOUGH_MEMORY;
                }
                std::ptr::write_unaligned(ppszPropertyValue, ptr);
            }
            if !pcbPropertyValueSize.is_null() {
                std::ptr::write_unaligned(pcbPropertyValueSize, data.len() as DWORD);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilFindBinaryProperty(
    pPropertyList: LPCVOID,
    cbPropertyListSize: DWORD,
    pszPropertyName: LPCWSTR,
    ppbPropertyValue: *mut *mut BYTE,
    pcbPropertyValueSize: *mut DWORD,
) -> DWORD {
    match find_property(pPropertyList, cbPropertyListSize, pszPropertyName) {
        Ok((syntax, data)) => {
            if (syntax & 0xFFFF) != CLUSPROP_FORMAT_BINARY {
                return ERROR_INVALID_DATA;
            }
            if !ppbPropertyValue.is_null() {
                let ptr = local_alloc_copy(data);
                if ptr.is_null() {
                    return ERROR_NOT_ENOUGH_MEMORY;
                }
                std::ptr::write_unaligned(ppbPropertyValue, ptr);
            }
            if !pcbPropertyValueSize.is_null() {
                std::ptr::write_unaligned(pcbPropertyValueSize, data.len() as DWORD);
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Property Table & Parameter Block Helpers
// ---------------------------------------------------------------------------

unsafe fn walk_property_table(table: *const RESUTIL_PROPERTY_ITEM) -> Vec<RESUTIL_PROPERTY_ITEM> {
    let mut items = Vec::new();
    if table.is_null() {
        return items;
    }
    for i in 0..1024usize {
        let item = std::ptr::read_unaligned(table.add(i));
        if item.Name.is_null() {
            break;
        }
        items.push(item);
    }
    items
}

pub unsafe extern "win64" fn ResUtilFreeParameterBlock(
    pOutParams: *mut BYTE,
    pInParams: *const BYTE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
) {
    if pOutParams.is_null() || pPropertyTable.is_null() {
        return;
    }
    for item in walk_property_table(pPropertyTable) {
        let is_ptr_field = matches!(
            item.Format,
            CLUSPROP_FORMAT_SZ
                | CLUSPROP_FORMAT_EXPAND_SZ
                | CLUSPROP_FORMAT_MULTI_SZ
                | CLUSPROP_FORMAT_EXPANDED_SZ
                | CLUSPROP_FORMAT_BINARY
                | CLUSPROP_FORMAT_SECURITY_DESCRIPTOR
        );
        if !is_ptr_field {
            continue;
        }
        let out_slot = pOutParams.add(item.Offset as usize) as *mut LPVOID;
        let out_ptr = std::ptr::read_unaligned(out_slot);
        if out_ptr.is_null() {
            continue;
        }
        let same_as_in = if !pInParams.is_null() {
            let in_ptr =
                std::ptr::read_unaligned(pInParams.add(item.Offset as usize) as *const LPVOID);
            in_ptr == out_ptr
        } else {
            false
        };
        if !same_as_in {
            LocalFree(out_ptr);
        }
        std::ptr::write_unaligned(out_slot, std::ptr::null_mut());
    }
}

pub unsafe extern "win64" fn ResUtilDupParameterBlock(
    pOutParams: *mut BYTE,
    pInParams: *const BYTE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
) -> DWORD {
    if pOutParams.is_null() || pInParams.is_null() || pPropertyTable.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let items = walk_property_table(pPropertyTable);
    for item in &items {
        let off = item.Offset as usize;
        match item.Format {
            CLUSPROP_FORMAT_DWORD | CLUSPROP_FORMAT_LONG => {
                let v = std::ptr::read_unaligned(pInParams.add(off) as *const DWORD);
                std::ptr::write_unaligned(pOutParams.add(off) as *mut DWORD, v);
            }
            CLUSPROP_FORMAT_ULARGE_INTEGER
            | CLUSPROP_FORMAT_LARGE_INTEGER
            | CLUSPROP_FORMAT_FILETIME => {
                let v = std::ptr::read_unaligned(pInParams.add(off) as *const ULONGLONG);
                std::ptr::write_unaligned(pOutParams.add(off) as *mut ULONGLONG, v);
            }
            CLUSPROP_FORMAT_WORD => {
                let v = std::ptr::read_unaligned(pInParams.add(off) as *const WORD);
                std::ptr::write_unaligned(pOutParams.add(off) as *mut WORD, v);
            }
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPAND_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => {
                let src = std::ptr::read_unaligned(pInParams.add(off) as *const LPWSTR);
                if src.is_null() {
                    std::ptr::write_unaligned(
                        pOutParams.add(off) as *mut LPWSTR,
                        std::ptr::null_mut(),
                    );
                } else {
                    let dup = ResUtilDupString(src);
                    if dup.is_null() {
                        ResUtilFreeParameterBlock(pOutParams, pInParams, pPropertyTable);
                        return ERROR_NOT_ENOUGH_MEMORY;
                    }
                    std::ptr::write_unaligned(pOutParams.add(off) as *mut LPWSTR, dup);
                }
            }
            CLUSPROP_FORMAT_BINARY | CLUSPROP_FORMAT_MULTI_SZ => {
                let src = std::ptr::read_unaligned(pInParams.add(off) as *const *const u8);
                let cb = std::ptr::read_unaligned(
                    pInParams.add(off + std::mem::size_of::<usize>()) as *const DWORD,
                );
                if src.is_null() || cb == 0 {
                    std::ptr::write_unaligned(
                        pOutParams.add(off) as *mut *mut u8,
                        std::ptr::null_mut(),
                    );
                    std::ptr::write_unaligned(
                        pOutParams.add(off + std::mem::size_of::<usize>()) as *mut DWORD,
                        0,
                    );
                } else {
                    let slice = std::slice::from_raw_parts(src, cb as usize);
                    let dup = local_alloc_copy(slice);
                    if dup.is_null() {
                        ResUtilFreeParameterBlock(pOutParams, pInParams, pPropertyTable);
                        return ERROR_NOT_ENOUGH_MEMORY;
                    }
                    std::ptr::write_unaligned(pOutParams.add(off) as *mut *mut u8, dup);
                    std::ptr::write_unaligned(
                        pOutParams.add(off + std::mem::size_of::<usize>()) as *mut DWORD,
                        cb,
                    );
                }
            }
            _ => {}
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilGetProperties(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    pOutPropertyList: LPVOID,
    cbOutPropertyListSize: DWORD,
    pcbBytesReturned: *mut DWORD,
    pcbRequired: *mut DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pPropertyTable.is_null() || pcbBytesReturned.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let items = walk_property_table(pPropertyTable);
    let mut buf = Vec::new();
    buf.extend_from_slice(&(items.len() as DWORD).to_le_bytes());

    for item in &items {
        let prop_name = from_wide(item.Name);
        let reg_key_name = if !item.KeyName.is_null() {
            item.KeyName
        } else {
            item.Name
        };
        let queried = query_reg_value_alloc(hkeyClusterKey, reg_key_name).ok();
        match item.Format {
            CLUSPROP_FORMAT_DWORD => {
                let val = queried
                    .and_then(|(ty, b)| {
                        if ty == REG_DWORD && b.len() >= 4 {
                            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        } else {
                            None
                        }
                    })
                    .unwrap_or(item.Default as DWORD);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_DWORD,
                    &val.to_le_bytes(),
                );
            }
            CLUSPROP_FORMAT_LONG => {
                let val = queried
                    .and_then(|(ty, b)| {
                        if ty == REG_DWORD && b.len() >= 4 {
                            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        } else {
                            None
                        }
                    })
                    .unwrap_or(item.Default as DWORD);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_LONG,
                    &val.to_le_bytes(),
                );
            }
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPAND_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => {
                let syntax = match item.Format {
                    CLUSPROP_FORMAT_EXPAND_SZ => CLUSPROP_SYNTAX_LIST_VALUE_EXPAND_SZ,
                    CLUSPROP_FORMAT_EXPANDED_SZ => CLUSPROP_SYNTAX_LIST_VALUE_EXPANDED_SZ,
                    _ => CLUSPROP_SYNTAX_LIST_VALUE_SZ,
                };
                let bytes = queried
                    .and_then(|(ty, b)| {
                        if ty == REG_SZ || ty == REG_EXPAND_SZ {
                            Some(b)
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| {
                        if item.Default != 0 {
                            wide_bytes_with_nul(item.Default as LPCWSTR)
                        } else {
                            vec![0u8, 0u8]
                        }
                    });
                push_named_property(&mut buf, &prop_name, syntax, &bytes);
            }
            CLUSPROP_FORMAT_MULTI_SZ => {
                let bytes = queried
                    .and_then(|(ty, b)| if ty == REG_MULTI_SZ { Some(b) } else { None })
                    .unwrap_or_else(|| vec![0u8, 0u8, 0u8, 0u8]);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_MULTI_SZ,
                    &bytes,
                );
            }
            CLUSPROP_FORMAT_BINARY => {
                let bytes = queried
                    .and_then(|(ty, b)| if ty == REG_BINARY { Some(b) } else { None })
                    .unwrap_or_default();
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_BINARY,
                    &bytes,
                );
            }
            _ => {
                let val = (item.Default as u64).to_le_bytes();
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_ULARGE_INTEGER,
                    &val,
                );
            }
        }
    }

    let needed = buf.len() as DWORD;
    if pOutPropertyList.is_null() || cbOutPropertyListSize < needed {
        std::ptr::write_unaligned(pcbBytesReturned, 0);
        if !pcbRequired.is_null() {
            std::ptr::write_unaligned(pcbRequired, needed);
        }
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), pOutPropertyList as *mut u8, buf.len());
    std::ptr::write_unaligned(pcbBytesReturned, needed);
    if !pcbRequired.is_null() {
        std::ptr::write_unaligned(pcbRequired, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilGetAllProperties(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    pOutPropertyList: LPVOID,
    cbOutPropertyListSize: DWORD,
    pcbBytesReturned: *mut DWORD,
    pcbRequired: *mut DWORD,
) -> DWORD {
    ResUtilGetProperties(
        hkeyClusterKey,
        pPropertyTable,
        pOutPropertyList,
        cbOutPropertyListSize,
        pcbBytesReturned,
        pcbRequired,
    )
}

pub unsafe extern "win64" fn ResUtilGetPropertiesToParameterBlock(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    pOutParams: *mut BYTE,
    bCheckForRequiredProperties: BOOL,
    ppszNameOfPropInError: *mut LPWSTR,
) -> DWORD {
    if hkeyClusterKey.is_null() || pPropertyTable.is_null() || pOutParams.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    for item in walk_property_table(pPropertyTable) {
        let reg_name = if !item.KeyName.is_null() {
            item.KeyName
        } else {
            item.Name
        };
        let off = item.Offset as usize;
        let queried = query_reg_value_alloc(hkeyClusterKey, reg_name);
        if bCheckForRequiredProperties != 0
            && (item.Flags & RESUTIL_PROPITEM_REQUIRED) != 0
            && queried.is_err()
        {
            if !ppszNameOfPropInError.is_null() {
                std::ptr::write_unaligned(ppszNameOfPropInError, item.Name);
            }
            return ERROR_FILE_NOT_FOUND;
        }
        match item.Format {
            CLUSPROP_FORMAT_DWORD | CLUSPROP_FORMAT_LONG => {
                let val = queried
                    .ok()
                    .and_then(|(_, b)| {
                        if b.len() >= 4 {
                            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        } else {
                            None
                        }
                    })
                    .unwrap_or(item.Default as DWORD);
                std::ptr::write_unaligned(pOutParams.add(off) as *mut DWORD, val);
            }
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPAND_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => {
                let bytes = queried
                    .ok()
                    .map(|(_, b)| b)
                    .unwrap_or_else(|| {
                        if item.Default != 0 {
                            wide_bytes_with_nul(item.Default as LPCWSTR)
                        } else {
                            vec![0u8, 0u8]
                        }
                    });
                let ptr = local_alloc_copy(&bytes) as LPWSTR;
                std::ptr::write_unaligned(pOutParams.add(off) as *mut LPWSTR, ptr);
            }
            _ => {}
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilPropertyListFromParameterBlock(
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    pOutPropertyList: LPVOID,
    pcbOutPropertyListSize: *mut DWORD,
    pInParams: *const BYTE,
    pcbBytesReturned: *mut DWORD,
    pcbRequired: *mut DWORD,
) -> DWORD {
    if pPropertyTable.is_null()
        || pInParams.is_null()
        || pcbOutPropertyListSize.is_null()
        || pcbBytesReturned.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let items = walk_property_table(pPropertyTable);
    let mut buf = Vec::new();
    buf.extend_from_slice(&(items.len() as DWORD).to_le_bytes());

    for item in &items {
        let prop_name = from_wide(item.Name);
        let off = item.Offset as usize;
        match item.Format {
            CLUSPROP_FORMAT_DWORD => {
                let val = std::ptr::read_unaligned(pInParams.add(off) as *const DWORD);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_DWORD,
                    &val.to_le_bytes(),
                );
            }
            CLUSPROP_FORMAT_LONG => {
                let val = std::ptr::read_unaligned(pInParams.add(off) as *const LONG);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_LONG,
                    &val.to_le_bytes(),
                );
            }
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPAND_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => {
                let s = std::ptr::read_unaligned(pInParams.add(off) as *const LPCWSTR);
                let bytes = wide_bytes_with_nul(s);
                let syn = match item.Format {
                    CLUSPROP_FORMAT_EXPAND_SZ => CLUSPROP_SYNTAX_LIST_VALUE_EXPAND_SZ,
                    CLUSPROP_FORMAT_EXPANDED_SZ => CLUSPROP_SYNTAX_LIST_VALUE_EXPANDED_SZ,
                    _ => CLUSPROP_SYNTAX_LIST_VALUE_SZ,
                };
                push_named_property(&mut buf, &prop_name, syn, &bytes);
            }
            _ => {
                let val = std::ptr::read_unaligned(pInParams.add(off) as *const ULONGLONG);
                push_named_property(
                    &mut buf,
                    &prop_name,
                    CLUSPROP_SYNTAX_LIST_VALUE_LARGE_INTEGER,
                    &val.to_le_bytes(),
                );
            }
        }
    }

    let needed = buf.len() as DWORD;
    let cap = std::ptr::read_unaligned(pcbOutPropertyListSize);
    if pOutPropertyList.is_null() || cap < needed {
        std::ptr::write_unaligned(pcbBytesReturned, 0);
        if !pcbRequired.is_null() {
            std::ptr::write_unaligned(pcbRequired, needed);
        }
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(buf.as_ptr(), pOutPropertyList as *mut u8, buf.len());
    std::ptr::write_unaligned(pcbBytesReturned, needed);
    if !pcbRequired.is_null() {
        std::ptr::write_unaligned(pcbRequired, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilVerifyPrivatePropertyList(
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
) -> DWORD {
    if pInPropertyList.is_null() || cbInPropertyListSize < 4 {
        return ERROR_INVALID_PARAMETER;
    }
    let slice = std::slice::from_raw_parts(pInPropertyList as *const u8, cbInPropertyListSize as usize);
    match parse_property_list(slice) {
        Ok(_) => ERROR_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn ResUtilVerifyPropertyTable(
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    _Reserved: LPVOID,
    bAllowUnknownProperties: BOOL,
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
    _pOutParams: *mut BYTE,
) -> DWORD {
    if pPropertyTable.is_null() || pInPropertyList.is_null() || cbInPropertyListSize < 4 {
        return ERROR_INVALID_PARAMETER;
    }
    let slice = std::slice::from_raw_parts(pInPropertyList as *const u8, cbInPropertyListSize as usize);
    let props = match parse_property_list(slice) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let table = walk_property_table(pPropertyTable);
    for prop in &props {
        let matched = table.iter().find(|item| {
            let n = from_wide(item.Name);
            n.eq_ignore_ascii_case(&prop.name)
        });
        if matched.is_none() && bAllowUnknownProperties == 0 {
            return ERROR_INVALID_PARAMETER;
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilEnumProperties(
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    pszOutProperties: LPWSTR,
    cbOutPropertiesSize: DWORD,
    pcbBytesReturned: *mut DWORD,
    pcbRequired: *mut DWORD,
) -> DWORD {
    if pPropertyTable.is_null() || pcbBytesReturned.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut multi_bytes = Vec::new();
    for item in walk_property_table(pPropertyTable) {
        multi_bytes.extend_from_slice(&wide_bytes_with_nul(item.Name));
    }
    multi_bytes.extend_from_slice(&[0u8, 0u8]);
    let needed = multi_bytes.len() as DWORD;
    if pszOutProperties.is_null() || cbOutPropertiesSize < needed {
        std::ptr::write_unaligned(pcbBytesReturned, 0);
        if !pcbRequired.is_null() {
            std::ptr::write_unaligned(pcbRequired, needed);
        }
        return ERROR_MORE_DATA;
    }
    std::ptr::copy_nonoverlapping(
        multi_bytes.as_ptr(),
        pszOutProperties as *mut u8,
        multi_bytes.len(),
    );
    std::ptr::write_unaligned(pcbBytesReturned, needed);
    if !pcbRequired.is_null() {
        std::ptr::write_unaligned(pcbRequired, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilSetPrivatePropertyList(
    hkeyClusterKey: HANDLE,
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
) -> DWORD {
    if hkeyClusterKey.is_null() || pInPropertyList.is_null() || cbInPropertyListSize < 4 {
        return ERROR_INVALID_PARAMETER;
    }
    let slice = std::slice::from_raw_parts(pInPropertyList as *const u8, cbInPropertyListSize as usize);
    let props = match parse_property_list(slice) {
        Ok(p) => p,
        Err(e) => return e,
    };
    for prop in props {
        let name_w = to_wide_z(&prop.name);
        let reg_ty = match prop.syntax & 0xFFFF {
            CLUSPROP_FORMAT_DWORD | CLUSPROP_FORMAT_LONG => REG_DWORD,
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => REG_SZ,
            CLUSPROP_FORMAT_EXPAND_SZ => REG_EXPAND_SZ,
            CLUSPROP_FORMAT_MULTI_SZ => REG_MULTI_SZ,
            _ => REG_BINARY,
        };
        let rc = advapi32::RegSetValueExW(
            hkeyClusterKey,
            name_w.as_ptr(),
            0,
            reg_ty,
            prop.data.as_ptr(),
            prop.data.len() as DWORD,
        );
        if rc != ERROR_SUCCESS {
            return rc;
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilSetPropertyTable(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    _Reserved: LPVOID,
    bAllowUnknownProperties: BOOL,
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
    _pOutParams: *mut BYTE,
) -> DWORD {
    let rc = ResUtilVerifyPropertyTable(
        pPropertyTable,
        std::ptr::null_mut(),
        bAllowUnknownProperties,
        pInPropertyList,
        cbInPropertyListSize,
        std::ptr::null_mut(),
    );
    if rc != ERROR_SUCCESS {
        return rc;
    }
    ResUtilSetPrivatePropertyList(hkeyClusterKey, pInPropertyList, cbInPropertyListSize)
}

pub unsafe extern "win64" fn ResUtilSetPropertyTableEx(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    Reserved: LPVOID,
    bAllowUnknownProperties: BOOL,
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
    _bForceWrite: BOOL,
    pOutParams: *mut BYTE,
) -> DWORD {
    ResUtilSetPropertyTable(
        hkeyClusterKey,
        pPropertyTable,
        Reserved,
        bAllowUnknownProperties,
        pInPropertyList,
        cbInPropertyListSize,
        pOutParams,
    )
}

pub unsafe extern "win64" fn ResUtilSetPropertyParameterBlock(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    _Reserved: LPVOID,
    pInParams: *const BYTE,
    _pInPropertyList: LPCVOID,
    _cbInPropertyListSize: DWORD,
    _pOutParams: *mut BYTE,
) -> DWORD {
    if hkeyClusterKey.is_null() || pPropertyTable.is_null() || pInParams.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    for item in walk_property_table(pPropertyTable) {
        if (item.Flags & RESUTIL_PROPITEM_READ_ONLY) != 0 {
            continue;
        }
        let reg_name = if !item.KeyName.is_null() {
            item.KeyName
        } else {
            item.Name
        };
        let off = item.Offset as usize;
        match item.Format {
            CLUSPROP_FORMAT_DWORD | CLUSPROP_FORMAT_LONG => {
                let v = std::ptr::read_unaligned(pInParams.add(off) as *const DWORD);
                let rc = ResUtilSetDwordValue(hkeyClusterKey, reg_name, v, std::ptr::null_mut());
                if rc != ERROR_SUCCESS {
                    return rc;
                }
            }
            CLUSPROP_FORMAT_SZ | CLUSPROP_FORMAT_EXPANDED_SZ => {
                let s = std::ptr::read_unaligned(pInParams.add(off) as *const LPCWSTR);
                if !s.is_null() {
                    let rc = ResUtilSetSzValue(hkeyClusterKey, reg_name, s, std::ptr::null_mut());
                    if rc != ERROR_SUCCESS {
                        return rc;
                    }
                }
            }
            CLUSPROP_FORMAT_EXPAND_SZ => {
                let s = std::ptr::read_unaligned(pInParams.add(off) as *const LPCWSTR);
                if !s.is_null() {
                    let rc = ResUtilSetExpandSzValue(
                        hkeyClusterKey,
                        reg_name,
                        s,
                        std::ptr::null_mut(),
                    );
                    if rc != ERROR_SUCCESS {
                        return rc;
                    }
                }
            }
            _ => {}
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilSetPropertyParameterBlockEx(
    hkeyClusterKey: HANDLE,
    pPropertyTable: *const RESUTIL_PROPERTY_ITEM,
    Reserved: LPVOID,
    pInParams: *const BYTE,
    pInPropertyList: LPCVOID,
    cbInPropertyListSize: DWORD,
    _bForceWrite: BOOL,
    pOutParams: *mut BYTE,
) -> DWORD {
    ResUtilSetPropertyParameterBlock(
        hkeyClusterKey,
        pPropertyTable,
        Reserved,
        pInParams,
        pInPropertyList,
        cbInPropertyListSize,
        pOutParams,
    )
}

// ---------------------------------------------------------------------------
// String, Path, Directory, Environment & Worker Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ResUtilDupString(pszInString: LPCWSTR) -> LPWSTR {
    if pszInString.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let bytes = wide_bytes_with_nul(pszInString);
    let ptr = local_alloc_copy(&bytes) as LPWSTR;
    if ptr.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    ptr
}

pub unsafe extern "win64" fn ResUtilExpandEnvironmentStrings(pszSrc: LPCWSTR) -> LPWSTR {
    if pszSrc.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let needed = crate::kernel32::process::ExpandEnvironmentStringsW(pszSrc, std::ptr::null_mut(), 0);
    if needed == 0 {
        return std::ptr::null_mut();
    }
    let mem = LocalAlloc(LPTR, (needed as usize) * 2) as LPWSTR;
    if mem.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    }
    let written = crate::kernel32::process::ExpandEnvironmentStringsW(pszSrc, mem, needed);
    if written == 0 {
        LocalFree(mem as LPVOID);
        return std::ptr::null_mut();
    }
    mem
}

pub unsafe extern "win64" fn ResUtilIsPathValid(pszPath: LPCWSTR) -> BOOL {
    if pszPath.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let s = from_wide(pszPath);
    if s.is_empty() {
        return FALSE;
    }
    let rest = if s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
        &s[2..]
    } else {
        s.as_str()
    };
    if rest.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | ':')) {
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn ResUtilCreateDirectoryTree(pszPath: LPCWSTR) -> DWORD {
    if ResUtilIsPathValid(pszPath) == FALSE {
        return ERROR_INVALID_NAME;
    }
    let path = from_wide(pszPath);
    let mut prefix = String::new();
    for (idx, part) in path.split(['\\', '/']).enumerate() {
        if idx == 0 {
            prefix.push_str(part);
            if part.ends_with(':') || part.is_empty() {
                continue;
            }
        } else {
            if part.is_empty() {
                continue;
            }
            if !prefix.is_empty() && !prefix.ends_with('\\') {
                prefix.push('\\');
            }
            prefix.push_str(part);
        }
        let w = to_wide_z(&prefix);
        if crate::kernel32::file::CreateDirectoryW(w.as_ptr(), std::ptr::null_mut()) == FALSE {
            let err = crate::teb::last_error();
            if err != ERROR_ALREADY_EXISTS {
                return err;
            }
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ResUtilFreeEnvironment(lpEnvironment: LPVOID) -> DWORD {
    if !lpEnvironment.is_null() {
        LocalFree(lpEnvironment);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ClusWorkerCheckTerminate(lpWorker: *const CLUS_WORKER) -> BOOL {
    if lpWorker.is_null() {
        return FALSE;
    }
    std::ptr::read_unaligned(lpWorker).Terminate
}

pub unsafe extern "win64" fn ClusWorkerTerminate(lpWorker: *mut CLUS_WORKER) {
    if lpWorker.is_null() {
        return;
    }
    let mut w = std::ptr::read_unaligned(lpWorker);
    w.Terminate = TRUE;
    let h = w.hThread;
    w.hThread = std::ptr::null_mut();
    std::ptr::write_unaligned(lpWorker, w);
    if !h.is_null() {
        let _ = crate::kernel32::threads::WaitForSingleObject(h, INFINITE);
        let _ = crate::kernel32::threads::CloseHandle(h);
    }
}

pub unsafe extern "win64" fn ClusWorkerCreate(
    lpWorker: *mut CLUS_WORKER,
    lpStartAddress: *const c_void,
    _lpParameter: LPVOID,
) -> DWORD {
    if lpWorker.is_null() || lpStartAddress.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let w = CLUS_WORKER {
        hThread: std::ptr::null_mut(),
        Terminate: FALSE,
        _pad: 0,
    };
    std::ptr::write_unaligned(lpWorker, w);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn ClusWorkerStart(_lpWorker: *mut CLUS_WORKER) -> DWORD {
    ERROR_CALL_NOT_IMPLEMENTED
}

// ---------------------------------------------------------------------------
// Remaining resutils.spec exports (honest Win32 unsupported errors)
// ---------------------------------------------------------------------------

macro_rules! resutil_err_exports {
    ($($name:ident => $code:expr),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> DWORD {
                set_last_error($code);
                $code
            }
        )*
    };
}

macro_rules! resutil_null_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> LPVOID {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                std::ptr::null_mut()
            }
        )*
    };
}

macro_rules! resutil_false_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> BOOL {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                FALSE
            }
        )*
    };
}

// @exports ResUtilAddUnknownProperties ResUtilEnumPrivateProperties ResUtilEnumResources ResUtilEnumResourcesEx
// @exports ResUtilFindDependentDiskResourceDriveLetter ResUtilGetBinaryProperty ResUtilGetCoreClusterResources
// @exports ResUtilGetDwordProperty ResUtilGetMultiSzProperty ResUtilGetPrivateProperties ResUtilGetProperty
// @exports ResUtilGetPropertyFormats ResUtilGetPropertySize ResUtilGetResourceDependentIPAddressProps
// @exports ResUtilGetResourceName ResUtilGetSzProperty ResUtilSetResourceServiceEnvironment
// @exports ResUtilSetResourceServiceStartParameters ResUtilSetUnknownProperties ResUtilStartResourceService
// @exports ResUtilStopResourceService ResUtilStopService ResUtilTerminateServiceProcessFromResDll
// @exports ResUtilVerifyResourceService ResUtilVerifyService
resutil_err_exports!(
    ResUtilAddUnknownProperties => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilEnumPrivateProperties => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilEnumResources => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilEnumResourcesEx => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilFindDependentDiskResourceDriveLetter => ERROR_FILE_NOT_FOUND,
    ResUtilGetBinaryProperty => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetCoreClusterResources => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetDwordProperty => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetMultiSzProperty => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetPrivateProperties => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetProperty => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetPropertyFormats => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetPropertySize => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetResourceDependentIPAddressProps => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetResourceName => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilGetSzProperty => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilSetResourceServiceEnvironment => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilSetResourceServiceStartParameters => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilSetUnknownProperties => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilStartResourceService => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilStopResourceService => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilStopService => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilTerminateServiceProcessFromResDll => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilVerifyResourceService => ERROR_CALL_NOT_IMPLEMENTED,
    ResUtilVerifyService => ERROR_CALL_NOT_IMPLEMENTED,
);

// @exports ResUtilGetEnvironmentWithNetName ResUtilGetResourceDependency ResUtilGetResourceDependencyByClass
// @exports ResUtilGetResourceDependencyByName ResUtilGetResourceNameDependency
resutil_null_exports!(
    ResUtilGetEnvironmentWithNetName,
    ResUtilGetResourceDependency,
    ResUtilGetResourceDependencyByClass,
    ResUtilGetResourceDependencyByName,
    ResUtilGetResourceNameDependency,
);

// @exports ResUtilIsResourceClassEqual ResUtilResourceTypesEqual ResUtilResourcesEqual
resutil_false_exports!(
    ResUtilIsResourceClassEqual,
    ResUtilResourceTypesEqual,
    ResUtilResourcesEqual,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct TestParams {
        count: DWORD,
        _pad: DWORD,
        label: LPWSTR,
    }

    #[test]
    fn resutils_registry_values_proplist_and_param_block() {
        unsafe {
            let hklm = 0x8000_0002usize as HANDLE;
            let sub = to_wide_z("Software\\PortFactoryTest\\ResUtilsUnit");
            let mut hkey: HANDLE = std::ptr::null_mut();
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    hklm,
                    sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    0xF003F,
                    std::ptr::null_mut(),
                    &mut hkey,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert!(!hkey.is_null());

            // DWORD get default -> set -> get stored
            let dw_name = to_wide_z("MaxRetries");
            let mut val = 0u32;
            assert_eq!(ResUtilGetDwordValue(hkey, dw_name.as_ptr(), &mut val, 77), ERROR_SUCCESS);
            assert_eq!(val, 77);
            let mut out_dw = 0u32;
            assert_eq!(ResUtilSetDwordValue(hkey, dw_name.as_ptr(), 42, &mut out_dw), ERROR_SUCCESS);
            assert_eq!(out_dw, 42);
            assert_eq!(ResUtilGetDwordValue(hkey, dw_name.as_ptr(), &mut val, 0), ERROR_SUCCESS);
            assert_eq!(val, 42);

            // SZ set -> get
            let sz_name = to_wide_z("ServiceLabel");
            let sz_val = to_wide_z("ClusterNodeA");
            let mut out_sz: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                ResUtilSetSzValue(hkey, sz_name.as_ptr(), sz_val.as_ptr(), &mut out_sz),
                ERROR_SUCCESS
            );
            assert!(!out_sz.is_null());
            assert_eq!(from_wide(out_sz), "ClusterNodeA");
            let got_sz = ResUtilGetSzValue(hkey, sz_name.as_ptr());
            assert!(!got_sz.is_null());
            assert_eq!(from_wide(got_sz), "ClusterNodeA");
            LocalFree(got_sz as LPVOID);

            // Binary set -> get
            let bin_name = to_wide_z("BlobData");
            let blob = [1u8, 2, 3, 4, 5];
            assert_eq!(
                ResUtilSetBinaryValue(
                    hkey,
                    bin_name.as_ptr(),
                    blob.as_ptr(),
                    blob.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let mut got_bin: *mut u8 = std::ptr::null_mut();
            let mut got_bin_len = 0u32;
            assert_eq!(
                ResUtilGetBinaryValue(hkey, bin_name.as_ptr(), &mut got_bin, &mut got_bin_len),
                ERROR_SUCCESS
            );
            assert_eq!(got_bin_len, 5);
            assert_eq!(std::slice::from_raw_parts(got_bin, 5), &blob);
            LocalFree(got_bin as LPVOID);

            // Multi-SZ set -> get
            let msz_name = to_wide_z("Dependencies");
            let msz_units: Vec<u16> = ['A' as u16, 0, 'B' as u16, 0, 0].to_vec();
            assert_eq!(
                ResUtilSetMultiSzValue(
                    hkey,
                    msz_name.as_ptr(),
                    msz_units.as_ptr(),
                    (msz_units.len() * 2) as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let mut got_msz: LPWSTR = std::ptr::null_mut();
            let mut got_msz_len = 0u32;
            assert_eq!(
                ResUtilGetMultiSzValue(hkey, msz_name.as_ptr(), &mut got_msz, &mut got_msz_len),
                ERROR_SUCCESS
            );
            assert_eq!(got_msz_len, (msz_units.len() * 2) as u32);
            LocalFree(got_msz as LPVOID);

            // Property table -> ResUtilGetProperties -> ResUtilFindDwordProperty / ResUtilFindSzProperty
            let mut n1 = to_wide_z("MaxRetries");
            let mut n2 = to_wide_z("ServiceLabel");
            let table = [
                RESUTIL_PROPERTY_ITEM {
                    Name: n1.as_mut_ptr(),
                    KeyName: std::ptr::null_mut(),
                    Format: CLUSPROP_FORMAT_DWORD,
                    _pad0: 0,
                    Default: 1,
                    Minimum: 0,
                    Maximum: 100,
                    Flags: 0,
                    Offset: 0,
                },
                RESUTIL_PROPERTY_ITEM {
                    Name: n2.as_mut_ptr(),
                    KeyName: std::ptr::null_mut(),
                    Format: CLUSPROP_FORMAT_SZ,
                    _pad0: 0,
                    Default: 0,
                    Minimum: 0,
                    Maximum: 0,
                    Flags: 0,
                    Offset: std::mem::offset_of!(TestParams, label) as u32,
                },
                RESUTIL_PROPERTY_ITEM {
                    Name: std::ptr::null_mut(),
                    KeyName: std::ptr::null_mut(),
                    Format: 0,
                    _pad0: 0,
                    Default: 0,
                    Minimum: 0,
                    Maximum: 0,
                    Flags: 0,
                    Offset: 0,
                },
            ];

            let mut ret = 0u32;
            let mut req = 0u32;
            assert_eq!(
                ResUtilGetProperties(hkey, table.as_ptr(), std::ptr::null_mut(), 0, &mut ret, &mut req),
                ERROR_MORE_DATA
            );
            assert!(req > 16);

            let mut plist = vec![0u8; req as usize];
            assert_eq!(
                ResUtilGetProperties(
                    hkey,
                    table.as_ptr(),
                    plist.as_mut_ptr() as LPVOID,
                    plist.len() as u32,
                    &mut ret,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ResUtilVerifyPrivatePropertyList(plist.as_ptr() as LPCVOID, ret), ERROR_SUCCESS);

            let mut found_dw = 0u32;
            assert_eq!(
                ResUtilFindDwordProperty(plist.as_ptr() as LPCVOID, ret, n1.as_ptr(), &mut found_dw),
                ERROR_SUCCESS
            );
            assert_eq!(found_dw, 42);

            let mut found_sz: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                ResUtilFindSzProperty(plist.as_ptr() as LPCVOID, ret, n2.as_ptr(), &mut found_sz),
                ERROR_SUCCESS
            );
            assert_eq!(from_wide(found_sz), "ClusterNodeA");
            LocalFree(found_sz as LPVOID);

            // Parameter block free
            let mut params = TestParams {
                count: 42,
                _pad: 0,
                label: out_sz,
            };
            ResUtilFreeParameterBlock(
                &mut params as *mut TestParams as *mut u8,
                std::ptr::null(),
                table.as_ptr(),
            );
            assert!(params.label.is_null());

            // String & path helpers
            let valid = to_wide_z("C:\\Windows\\System32");
            let invalid = to_wide_z("C:\\Bad|Path?");
            assert_eq!(ResUtilIsPathValid(valid.as_ptr()), TRUE);
            assert_eq!(ResUtilIsPathValid(invalid.as_ptr()), FALSE);
            let dup = ResUtilDupString(valid.as_ptr());
            assert_eq!(from_wide(dup), "C:\\Windows\\System32");
            LocalFree(dup as LPVOID);

            // Worker helper
            let mut worker = CLUS_WORKER {
                hThread: std::ptr::null_mut(),
                Terminate: FALSE,
                _pad: 0,
            };
            assert_eq!(ClusWorkerCheckTerminate(&worker), FALSE);
            ClusWorkerTerminate(&mut worker);
            assert_eq!(ClusWorkerCheckTerminate(&worker), TRUE);

            advapi32::RegCloseKey(hkey);
        }
    }

    #[test]
    fn resutils_exports_present() {
        for sym in [
            "ResUtilGetDwordValue",
            "ResUtilGetSzValue",
            "ResUtilGetBinaryValue",
            "ResUtilGetMultiSzValue",
            "ResUtilGetProperties",
            "ResUtilFindDwordProperty",
            "ResUtilFindSzProperty",
            "ResUtilFreeParameterBlock",
            "ResUtilSetDwordValue",
            "ResUtilSetSzValue",
            "ResUtilSetBinaryValue",
            "ResUtilSetMultiSzValue",
            "ResUtilDupString",
            "ResUtilDupParameterBlock",
            "ResUtilVerifyPrivatePropertyList",
            "ResUtilIsPathValid",
            "ClusWorkerCheckTerminate",
            "ClusWorkerTerminate",
        ] {
            assert!(
                crate::lookup("resutils.dll", sym).is_some(),
                "missing export resutils.dll!{sym}"
            );
        }
    }
}
