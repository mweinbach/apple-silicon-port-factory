//! Guest-local legacy down-level (`Rx*`) LAN Manager APIs in `netapi32.dll`:
//! - `RxNetAccessAdd` (SDK `lmaccess.h` `#define NetAccessAdd RxNetAccessAdd`,
//!   MinGW `lib32/netapi32.def` `@16`)
//! - `RxNetAccessDel` (SDK `lmaccess.h` `#define NetAccessDel RxNetAccessDel`,
//!   MinGW `lib32/netapi32.def` `@8`)
//! - `RxNetAccessEnum` (SDK `lmaccess.h` `#define NetAccessEnum RxNetAccessEnum`,
//!   MinGW `lib32/netapi32.def` `@36`)
//! - `RxNetAccessGetInfo` (SDK `lmaccess.h` `#define NetAccessGetInfo RxNetAccessGetInfo`,
//!   MinGW `lib32/netapi32.def` `@16`)
//! - `RxNetAccessGetUserPerms` (SDK `lmaccess.h`
//!   `#define NetAccessGetUserPerms RxNetAccessGetUserPerms`,
//!   MinGW `lib32/netapi32.def` `@16`)
//! - `RxNetAccessSetInfo` (SDK `lmaccess.h` `#define NetAccessSetInfo RxNetAccessSetInfo`,
//!   MinGW `lib32/netapi32.def` `@20`)
//! - `RxNetServerEnum` (OpenNT `rxserver.h` / `[MS-RAP]` `NetServerEnum2`/`NetServerEnum3`,
//!   MinGW `lib32/netapi32.def` `@40`)
//!
//! Scope and limits:
//! - Strictly local to the running guest process; no RPC, RAP, SMB wire
//!   traffic, or host filesystem/ACL mutations are performed.
//! - Remote `servername` / `UncServerName` targets always fail with
//!   `NERR_INVALID_COMPUTER`; malformed server names fail with
//!   `ERROR_INVALID_NAME`.
//! - `RxNetAccess*` maintains a process-local resource ACL table whose
//!   trustee entries (`ACCESS_LIST`) are validated against live guest SAM
//!   users/groups (`NetUserGetInfo`, `NetGroupGetInfo`, `NetLocalGroupGetInfo`).
//!   `RxNetAccessGetUserPerms` resolves ancestor path inheritance and evaluates
//!   explicit user overrides or the union of live SAM global/local group
//!   memberships (`NetUserGetGroups`, `NetUserGetLocalGroups`).
//! - `RxNetAccessSetInfo` supports the SDK-defined levels `1` (`ACCESS_INFO_1`
//!   + inline `ACCESS_LIST` array) and `1002` (`ACCESS_INFO_1002` /
//!   `ACCESS_ATTR_INFOLEVEL`); levels without a public struct layout are
//!   rejected with `ERROR_INVALID_LEVEL`.
//! - `RxNetServerEnum` delegates live guest-local discovery to
//!   `I_BrowserServerEnum` (computer name, workgroup, server settings/service
//!   bits, emulated domains, transports, aliases, other domains), sorts
//!   case-insensitively, applies `FirstNameToReturn` (`>=` continuation), and
//!   honors `PrefMaxSize` (`NERR_BUF_TOO_SMALL` / `ERROR_MORE_DATA`).

use super::*;
use crate::misc::mswsock::storage::{readable, string, writable};
use crate::strings::{to_wide_z, wupper};
use std::cmp::Ordering;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

// ---------------------------------------------------------------------------
// Constants verified against MinGW-w64 / Windows SDK lmaccess.h and lmerr.h
// ---------------------------------------------------------------------------

const MAXPERMENTRIES: DWORD = 64;

const ACCESS_READ: DWORD = 0x01;
const ACCESS_WRITE: DWORD = 0x02;
const ACCESS_CREATE: DWORD = 0x04;
const ACCESS_EXEC: DWORD = 0x08;
const ACCESS_DELETE: DWORD = 0x10;
const ACCESS_ATRIB: DWORD = 0x20;
const ACCESS_PERM: DWORD = 0x40;
const ACCESS_ALL: DWORD =
    ACCESS_READ | ACCESS_WRITE | ACCESS_CREATE | ACCESS_EXEC | ACCESS_DELETE | ACCESS_ATRIB | ACCESS_PERM;
const ACCESS_GROUP: DWORD = 0x8000;

const ACCESS_AUDIT: DWORD = 0x0001;
const ACCESS_SUCCESS_MASK: DWORD = 0x00F0;
const ACCESS_FAIL_MASK: DWORD = 0x0F00;
const ACCESS_ATTR_VALID_MASK: DWORD = ACCESS_AUDIT | ACCESS_SUCCESS_MASK | ACCESS_FAIL_MASK;

const PARMNUM_BASE_INFOLEVEL: DWORD = 1000;
const ACCESS_RESOURCE_NAME_PARMNUM: DWORD = 1;
const ACCESS_ATTR_PARMNUM: DWORD = 2;
const ACCESS_COUNT_PARMNUM: DWORD = 3;
const ACCESS_ACCESS_LIST_PARMNUM: DWORD = 4;
const ACCESS_ATTR_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL + ACCESS_ATTR_PARMNUM;

const NERR_RESOURCE_NOT_FOUND: DWORD = NERR_BASE + 122; // 2222
const NERR_RESOURCE_EXISTS: DWORD = NERR_BASE + 125; // 2225
const NERR_ACF_TOO_MANY_LISTS: DWORD = NERR_BASE + 130; // 2230

const NAMETYPE_USER: DWORD = 1;
const NAMETYPE_GROUP: DWORD = 3;
const LG_INCLUDE_INDIRECT: DWORD = 1;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmaccess.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AccessInfo0 {
    pub acc0_resource_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AccessInfo1 {
    pub acc1_resource_name: LPWSTR,
    pub acc1_attr: DWORD,
    pub acc1_count: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AccessInfo1002 {
    pub acc1002_attr: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AccessList {
    pub acl_ugname: LPWSTR,
    pub acl_access: DWORD,
}

const _: () = {
    assert!(size_of::<AccessInfo0>() == 8);
    assert!(offset_of!(AccessInfo0, acc0_resource_name) == 0);

    assert!(size_of::<AccessInfo1>() == 16);
    assert!(offset_of!(AccessInfo1, acc1_resource_name) == 0);
    assert!(offset_of!(AccessInfo1, acc1_attr) == 8);
    assert!(offset_of!(AccessInfo1, acc1_count) == 12);

    assert!(size_of::<AccessInfo1002>() == 4);
    assert!(offset_of!(AccessInfo1002, acc1002_attr) == 0);

    assert!(size_of::<AccessList>() == 16);
    assert!(offset_of!(AccessList, acl_ugname) == 0);
    assert!(offset_of!(AccessList, acl_access) == 8);
};

// ---------------------------------------------------------------------------
// Process-local resource ACL store & RAII TEB error guard
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AccessEntry {
    ugname: String,
    access: DWORD,
}

#[derive(Clone, Debug)]
struct AccessRecord {
    resource: String,
    attr: DWORD,
    entries: Vec<AccessEntry>,
}

fn access_records() -> &'static Mutex<Vec<AccessRecord>> {
    static RECORDS: OnceLock<Mutex<Vec<AccessRecord>>> = OnceLock::new();
    RECORDS.get_or_init(|| Mutex::new(Vec::new()))
}

struct RestoreLastError(u32);

impl RestoreLastError {
    fn capture() -> Self {
        Self(crate::teb::last_error())
    }
}

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        crate::teb::set_last_error(self.0);
    }
}

// ---------------------------------------------------------------------------
// Path canonicalization, hierarchy, and SAM trustee helpers
// ---------------------------------------------------------------------------

unsafe fn normalize_resource_path(ptr: LPCWSTR) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = string(ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if raw.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (mut units, kind) = paths::canonicalize(ptr, null(), 0)?;
    // Reject wildcards (ITYPE_PATH_WILD bit 0x1).
    if (kind & 1) != 0 {
        return Err(ERROR_INVALID_NAME);
    }
    // Trim a trailing backslash unless the path is "\" or "X:\".
    while units.len() > 1 && units.last() == Some(&(b'\\' as u16)) {
        if units.len() == 3 && units[1] == b':' as u16 {
            break;
        }
        units.pop();
    }
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_NAME)
}

fn parent_resource(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    if path == "\\" {
        return None;
    }
    if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return None;
    }
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut slashes = rest.match_indices('\\');
        let _share_sep = slashes.next()?;
        let _sub_sep = slashes.next()?;
        let last = path.rfind('\\')?;
        return Some(&path[..last]);
    }
    let last = path.rfind('\\')?;
    if last == 0 {
        return Some("\\");
    }
    if last == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(&path[..3]);
    }
    Some(&path[..last])
}

fn fold_utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().map(wupper).collect()
}

fn matches_base_path(resource: &str, base: Option<&str>, recursive: bool) -> bool {
    let Some(base) = base else {
        return recursive || parent_resource(resource).is_none();
    };
    let res_u = fold_utf16(resource);
    let base_u = fold_utf16(base);
    if res_u == base_u {
        return true;
    }
    let slash = b'\\' as u16;
    let tail = if base_u.last() == Some(&slash) {
        if res_u.len() <= base_u.len() || res_u[..base_u.len()] != base_u[..] {
            return false;
        }
        &res_u[base_u.len()..]
    } else {
        if res_u.len() <= base_u.len() + 1
            || res_u[..base_u.len()] != base_u[..]
            || res_u[base_u.len()] != slash
        {
            return false;
        }
        &res_u[base_u.len() + 1..]
    };
    if recursive {
        true
    } else {
        !tail.contains(&slash)
    }
}

unsafe fn validate_trustee_name(ptr: LPCWSTR, kind: DWORD) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let text = string(ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if text.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units = checked_name(ptr, kind)?;
    if units.contains(&(b'*' as u16)) {
        return Err(ERROR_INVALID_NAME);
    }
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_NAME)
}

unsafe fn sam_user_exists(name: &str) -> bool {
    let _teb = RestoreLastError::capture();
    let w = to_wide_z(name);
    let mut tmp: *mut u8 = null_mut();
    let rc = NetUserGetInfo(null(), w.as_ptr(), 0, &mut tmp);
    if !tmp.is_null() {
        let _ = NetApiBufferFree(tmp.cast());
    }
    rc == NERR_SUCCESS
}

unsafe fn sam_group_exists(name: &str) -> bool {
    let _teb = RestoreLastError::capture();
    let w = to_wide_z(name);
    let mut tmp: *mut u8 = null_mut();
    let rc_g = NetGroupGetInfo(null(), w.as_ptr(), 0, &mut tmp);
    if !tmp.is_null() {
        let _ = NetApiBufferFree(tmp.cast());
    }
    if rc_g == NERR_SUCCESS {
        return true;
    }
    let mut tmp_lg: *mut u8 = null_mut();
    let rc_lg = NetLocalGroupGetInfo(null(), w.as_ptr(), 0, &mut tmp_lg);
    if !tmp_lg.is_null() {
        let _ = NetApiBufferFree(tmp_lg.cast());
    }
    rc_lg == NERR_SUCCESS
}

unsafe fn sam_user_groups(name: &str) -> Vec<String> {
    let _teb = RestoreLastError::capture();
    let w = to_wide_z(name);
    let mut out = Vec::new();

    let mut raw: *mut u8 = null_mut();
    let mut read_cnt: DWORD = 0;
    let mut total_cnt: DWORD = 0;
    if NetUserGetGroups(
        null(),
        w.as_ptr(),
        0,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut read_cnt,
        &mut total_cnt,
    ) == NERR_SUCCESS
        && !raw.is_null()
    {
        let ptrs = raw.cast::<LPWSTR>();
        for i in 0..read_cnt as usize {
            let p = ptrs.add(i).read_unaligned();
            if !p.is_null() {
                let g = read_wide_z(p, DEFAULT_MAX_STR_LEN);
                if !g.is_empty() {
                    out.push(g);
                }
            }
        }
        let _ = NetApiBufferFree(raw.cast());
    }

    let mut lraw: *mut u8 = null_mut();
    let mut lread: DWORD = 0;
    let mut ltotal: DWORD = 0;
    if NetUserGetLocalGroups(
        null(),
        w.as_ptr(),
        0,
        LG_INCLUDE_INDIRECT,
        &mut lraw,
        MAX_PREFERRED_LENGTH,
        &mut lread,
        &mut ltotal,
    ) == NERR_SUCCESS
        && !lraw.is_null()
    {
        let ptrs = lraw.cast::<LPWSTR>();
        for i in 0..lread as usize {
            let p = ptrs.add(i).read_unaligned();
            if !p.is_null() {
                let g = read_wide_z(p, DEFAULT_MAX_STR_LEN);
                if !g.is_empty()
                    && !out
                        .iter()
                        .any(|existing| accounts::compare(existing, &g).is_eq())
                {
                    out.push(g);
                }
            }
        }
        let _ = NetApiBufferFree(lraw.cast());
    }

    out
}

unsafe fn parse_access_list(
    buf: *const u8,
    count: DWORD,
    parm_err: *mut DWORD,
) -> Result<Vec<AccessEntry>, DWORD> {
    if count > MAXPERMENTRIES {
        if !parm_err.is_null() {
            parm_err.write_unaligned(ACCESS_COUNT_PARMNUM);
        }
        return Err(NERR_ACF_TOO_MANY_LISTS);
    }
    let list_base = buf.add(size_of::<AccessInfo1>()).cast::<AccessList>();
    if count > 0 && readable(list_base, count).is_err() {
        return Err(parameter_error(parm_err, ACCESS_ACCESS_LIST_PARMNUM));
    }
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let item = list_base.add(i).read_unaligned();
        if (item.acl_access & !(ACCESS_ALL | ACCESS_GROUP)) != 0 {
            return Err(parameter_error(parm_err, ACCESS_ACCESS_LIST_PARMNUM));
        }
        let is_group = (item.acl_access & ACCESS_GROUP) != 0;
        let kind = if is_group {
            NAMETYPE_GROUP
        } else {
            NAMETYPE_USER
        };
        let ugname = validate_trustee_name(item.acl_ugname, kind)
            .map_err(|_| parameter_error(parm_err, ACCESS_ACCESS_LIST_PARMNUM))?;
        if entries.iter().any(|e: &AccessEntry| {
            ((e.access & ACCESS_GROUP) != 0) == is_group
                && accounts::compare(&e.ugname, &ugname).is_eq()
        }) {
            return Err(parameter_error(parm_err, ACCESS_ACCESS_LIST_PARMNUM));
        }
        if is_group {
            if !sam_group_exists(&ugname) {
                return Err(NERR_GROUP_NOT_FOUND);
            }
        } else if !sam_user_exists(&ugname) {
            return Err(NERR_USER_NOT_FOUND);
        }
        entries.push(AccessEntry {
            ugname,
            access: item.acl_access,
        });
    }
    Ok(entries)
}

fn record_sizes(rec: &AccessRecord, level: DWORD) -> Option<(usize, usize)> {
    match level {
        0 => Some((size_of::<AccessInfo0>(), wstr_bytes(&rec.resource))),
        1 => {
            let list_bytes = rec.entries.len().checked_mul(size_of::<AccessList>())?;
            let fixed = size_of::<AccessInfo1>().checked_add(list_bytes)?;
            let mut strings = wstr_bytes(&rec.resource);
            for e in &rec.entries {
                strings = strings.checked_add(wstr_bytes(&e.ugname))?;
            }
            Some((fixed, strings))
        }
        _ => None,
    }
}

unsafe fn pack_access_records(
    records: &[AccessRecord],
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    let mut header_bytes = 0usize;
    let mut string_bytes = 0usize;
    for rec in records {
        let Some((fixed, strings)) = record_sizes(rec, level) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        header_bytes = match header_bytes.checked_add(fixed) {
            Some(v) => v,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        };
        string_bytes = match string_bytes.checked_add(strings) {
            Some(v) => v,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        };
    }
    let Some(total_bytes) = header_bytes.checked_add(string_bytes) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut packer = match NetBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let mut offset = 0usize;
    for rec in records {
        match level {
            0 => {
                let row = AccessInfo0 {
                    acc0_resource_name: packer.push_wstr(&rec.resource),
                };
                packer
                    .base()
                    .add(offset)
                    .cast::<AccessInfo0>()
                    .write_unaligned(row);
                offset += size_of::<AccessInfo0>();
            }
            1 => {
                let row = AccessInfo1 {
                    acc1_resource_name: packer.push_wstr(&rec.resource),
                    acc1_attr: rec.attr,
                    acc1_count: rec.entries.len() as DWORD,
                };
                packer
                    .base()
                    .add(offset)
                    .cast::<AccessInfo1>()
                    .write_unaligned(row);
                offset += size_of::<AccessInfo1>();
                for entry in &rec.entries {
                    let list_row = AccessList {
                        acl_ugname: packer.push_wstr(&entry.ugname),
                        acl_access: entry.access,
                    };
                    packer
                        .base()
                        .add(offset)
                        .cast::<AccessList>()
                        .write_unaligned(list_row);
                    offset += size_of::<AccessList>();
                }
            }
            _ => return ERROR_INVALID_LEVEL,
        }
    }

    packer.publish(bufptr)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — netapi32.dll (RxNetAccess*)
// ---------------------------------------------------------------------------

/// SDK `lmaccess.h` `RxNetAccessAdd@16` (`#define NetAccessAdd RxNetAccessAdd`).
pub unsafe extern "win64" fn RxNetAccessAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        if writable(parm_err, 1).is_err() {
            return ERROR_INVALID_PARAMETER;
        }
        parm_err.write_unaligned(0);
    }
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    if readable(buf.cast::<AccessInfo1>(), 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }

    let info = buf.cast::<AccessInfo1>().read_unaligned();
    let Ok(resource) = normalize_resource_path(info.acc1_resource_name) else {
        return parameter_error(parm_err, ACCESS_RESOURCE_NAME_PARMNUM);
    };
    if (info.acc1_attr & !ACCESS_ATTR_VALID_MASK) != 0 {
        return parameter_error(parm_err, ACCESS_ATTR_PARMNUM);
    }
    let entries = match parse_access_list(buf, info.acc1_count, parm_err) {
        Ok(list) => list,
        Err(code) => return code,
    };

    let mut records = access_records().lock().unwrap_or_else(|e| e.into_inner());
    if records
        .iter()
        .any(|r| accounts::compare(&r.resource, &resource).is_eq())
    {
        return NERR_RESOURCE_EXISTS;
    }
    records.push(AccessRecord {
        resource,
        attr: info.acc1_attr,
        entries,
    });
    NERR_SUCCESS
}

/// SDK `lmaccess.h` `RxNetAccessDel@8` (`#define NetAccessDel RxNetAccessDel`).
pub unsafe extern "win64" fn RxNetAccessDel(servername: LPCWSTR, resource: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let resource = match normalize_resource_path(resource) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let mut records = access_records().lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = records
        .iter()
        .position(|r| accounts::compare(&r.resource, &resource).is_eq())
    else {
        return NERR_RESOURCE_NOT_FOUND;
    };
    records.remove(idx);
    NERR_SUCCESS
}

/// SDK `lmaccess.h` `RxNetAccessGetInfo@16` (`#define NetAccessGetInfo RxNetAccessGetInfo`).
pub unsafe extern "win64" fn RxNetAccessGetInfo(
    servername: LPCWSTR,
    resource: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let resource = match normalize_resource_path(resource) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let record = {
        let records = access_records().lock().unwrap_or_else(|e| e.into_inner());
        records
            .iter()
            .find(|r| accounts::compare(&r.resource, &resource).is_eq())
            .cloned()
    };
    let Some(record) = record else {
        return NERR_RESOURCE_NOT_FOUND;
    };
    pack_access_records(&[record], level, bufptr)
}

/// SDK `lmaccess.h` `RxNetAccessSetInfo@20` (`#define NetAccessSetInfo RxNetAccessSetInfo`).
pub unsafe extern "win64" fn RxNetAccessSetInfo(
    servername: LPCWSTR,
    resource: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        if writable(parm_err, 1).is_err() {
            return ERROR_INVALID_PARAMETER;
        }
        parm_err.write_unaligned(0);
    }
    if !matches!(level, 1 | ACCESS_ATTR_INFOLEVEL) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let resource = match normalize_resource_path(resource) {
        Ok(r) => r,
        Err(code) => return code,
    };

    enum Update {
        Full {
            attr: DWORD,
            entries: Vec<AccessEntry>,
        },
        Attr(DWORD),
    }

    let update = match level {
        ACCESS_ATTR_INFOLEVEL => {
            if readable(buf.cast::<AccessInfo1002>(), 1).is_err() {
                return ERROR_INVALID_PARAMETER;
            }
            let info = buf.cast::<AccessInfo1002>().read_unaligned();
            if (info.acc1002_attr & !ACCESS_ATTR_VALID_MASK) != 0 {
                return parameter_error(parm_err, ACCESS_ATTR_PARMNUM);
            }
            Update::Attr(info.acc1002_attr)
        }
        1 => {
            if readable(buf.cast::<AccessInfo1>(), 1).is_err() {
                return ERROR_INVALID_PARAMETER;
            }
            let info = buf.cast::<AccessInfo1>().read_unaligned();
            if (info.acc1_attr & !ACCESS_ATTR_VALID_MASK) != 0 {
                return parameter_error(parm_err, ACCESS_ATTR_PARMNUM);
            }
            let entries = match parse_access_list(buf, info.acc1_count, parm_err) {
                Ok(list) => list,
                Err(code) => return code,
            };
            Update::Full {
                attr: info.acc1_attr,
                entries,
            }
        }
        _ => return ERROR_INVALID_LEVEL,
    };

    let mut records = access_records().lock().unwrap_or_else(|e| e.into_inner());
    let Some(existing) = records
        .iter_mut()
        .find(|r| accounts::compare(&r.resource, &resource).is_eq())
    else {
        return NERR_RESOURCE_NOT_FOUND;
    };
    match update {
        Update::Attr(attr) => existing.attr = attr,
        Update::Full { attr, entries } => {
            existing.attr = attr;
            existing.entries = entries;
        }
    }
    NERR_SUCCESS
}

/// SDK `lmaccess.h` `RxNetAccessEnum@36` (`#define NetAccessEnum RxNetAccessEnum`).
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RxNetAccessEnum(
    servername: LPCWSTR,
    base_path: LPCWSTR,
    recursive: DWORD,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);

    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }

    let base_filter = if base_path.is_null() {
        None
    } else {
        let Ok(raw) = string(base_path.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if raw.is_empty() {
            None
        } else {
            match normalize_resource_path(base_path) {
                Ok(p) => Some(p),
                Err(code) => return code,
            }
        }
    };

    let mut matched: Vec<AccessRecord> = {
        let records = access_records().lock().unwrap_or_else(|e| e.into_inner());
        records
            .iter()
            .filter(|r| matches_base_path(&r.resource, base_filter.as_deref(), recursive != 0))
            .cloned()
            .collect()
    };
    matched.sort_by(|a, b| accounts::compare(&a.resource, &b.resource));

    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };
    if start >= matched.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }

    let remaining = &matched[start..];
    let limit = if prefmaxlen == MAX_PREFERRED_LENGTH {
        usize::MAX
    } else {
        prefmaxlen as usize
    };

    let mut count = 0usize;
    let mut used = 0usize;
    for rec in remaining {
        let Some((fixed, strings)) = record_sizes(rec, level) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(cost) = fixed.checked_add(strings) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = used.checked_add(cost) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if next > limit {
            break;
        }
        used = next;
        count += 1;
    }

    if count == 0 {
        totalentries.write_unaligned(remaining.len() as DWORD);
        return NERR_BUF_TOO_SMALL;
    }

    let status = pack_access_records(&remaining[..count], level, bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining.len() as DWORD);
    if start + count < matched.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

/// SDK `lmaccess.h` `RxNetAccessGetUserPerms@16`
/// (`#define NetAccessGetUserPerms RxNetAccessGetUserPerms`).
pub unsafe extern "win64" fn RxNetAccessGetUserPerms(
    servername: LPCWSTR,
    ugname: LPCWSTR,
    resource: LPCWSTR,
    perms: *mut DWORD,
) -> DWORD {
    if writable(perms, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    perms.write_unaligned(0);

    if let Err(code) = local_request(servername) {
        return code;
    }
    let ugname = match validate_trustee_name(ugname, NAMETYPE_USER) {
        Ok(name) => name,
        Err(code) => return code,
    };
    let resource = match normalize_resource_path(resource) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let (is_user, user_groups) = if sam_user_exists(&ugname) {
        (true, sam_user_groups(&ugname))
    } else if sam_group_exists(&ugname) {
        (false, Vec::new())
    } else {
        return NERR_USER_NOT_FOUND;
    };

    // Walk from the queried resource up its ancestor chain for inherited ACLs.
    let resolved = {
        let records = access_records().lock().unwrap_or_else(|e| e.into_inner());
        let mut cur: Option<&str> = Some(resource.as_str());
        let mut found = None;
        while let Some(path) = cur {
            if let Some(rec) = records
                .iter()
                .find(|r| accounts::compare(&r.resource, path).is_eq())
            {
                found = Some(rec.clone());
                break;
            }
            cur = parent_resource(path);
        }
        found
    };
    let Some(record) = resolved else {
        return NERR_RESOURCE_NOT_FOUND;
    };

    let effective = if is_user {
        if let Some(explicit) = record.entries.iter().find(|e| {
            (e.access & ACCESS_GROUP) == 0 && accounts::compare(&e.ugname, &ugname).is_eq()
        }) {
            explicit.access & ACCESS_ALL
        } else {
            let mut combined: DWORD = 0;
            for entry in &record.entries {
                if (entry.access & ACCESS_GROUP) != 0
                    && user_groups
                        .iter()
                        .any(|g| accounts::compare(g, &entry.ugname).is_eq())
                {
                    combined |= entry.access & ACCESS_ALL;
                }
            }
            combined
        }
    } else {
        record
            .entries
            .iter()
            .find(|e| (e.access & ACCESS_GROUP) != 0 && accounts::compare(&e.ugname, &ugname).is_eq())
            .map_or(0, |e| e.access & ACCESS_ALL)
    };

    perms.write_unaligned(effective);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 API — netapi32.dll (RxNetServerEnum)
// ---------------------------------------------------------------------------

struct ServerRow {
    platform_id: DWORD,
    name: String,
    version_major: DWORD,
    version_minor: DWORD,
    sv_type: DWORD,
    comment: String,
}

/// OpenNT `rxserver.h` `RxNetServerEnum@40` / `[MS-RAP]` `NetServerEnum2`/`NetServerEnum3`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn RxNetServerEnum(
    unc_server_name: LPCWSTR,
    transport_name: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entries_read: *mut DWORD,
    total_entries: *mut DWORD,
    server_type: DWORD,
    domain: LPCWSTR,
    first_name_to_return: LPCWSTR,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entries_read, 1).is_err()
        || writable(total_entries, 1).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entries_read.write_unaligned(0);
    total_entries.write_unaligned(0);

    if !matches!(level, 100 | 101) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(unc_server_name) {
        return code;
    }

    let first_name = if first_name_to_return.is_null() {
        String::new()
    } else {
        let Ok(s) = string(first_name_to_return.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if s.encode_utf16().count() > 260 || s.chars().any(|c| c < ' ') {
            return ERROR_INVALID_PARAMETER;
        }
        s
    };

    let mut raw: *mut u8 = null_mut();
    let mut raw_read: DWORD = 0;
    let mut raw_total: DWORD = 0;
    let rc = I_BrowserServerEnum(
        unc_server_name,
        transport_name,
        null(),
        level,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut raw_read,
        &mut raw_total,
        server_type,
        domain,
        null_mut(),
    );
    if rc != NERR_SUCCESS {
        if !raw.is_null() {
            let _ = NetApiBufferFree(raw.cast());
        }
        return rc;
    }

    let mut rows = Vec::with_capacity(raw_read as usize);
    if !raw.is_null() {
        match level {
            100 => {
                let base = raw.cast::<ServerInfo100>();
                for i in 0..raw_read as usize {
                    let row = base.add(i).read_unaligned();
                    let name = if row.sv100_name.is_null() {
                        String::new()
                    } else {
                        read_wide_z(row.sv100_name, 260)
                    };
                    rows.push(ServerRow {
                        platform_id: row.sv100_platform_id,
                        name,
                        version_major: WIN_VER_MAJOR,
                        version_minor: WIN_VER_MINOR,
                        sv_type: 0,
                        comment: String::new(),
                    });
                }
            }
            101 => {
                let base = raw.cast::<ServerInfo101>();
                for i in 0..raw_read as usize {
                    let row = base.add(i).read_unaligned();
                    let name = if row.sv101_name.is_null() {
                        String::new()
                    } else {
                        read_wide_z(row.sv101_name, 260)
                    };
                    let comment = if row.sv101_comment.is_null() {
                        String::new()
                    } else {
                        read_wide_z(row.sv101_comment, 260)
                    };
                    rows.push(ServerRow {
                        platform_id: row.sv101_platform_id,
                        name,
                        version_major: row.sv101_version_major,
                        version_minor: row.sv101_version_minor,
                        sv_type: row.sv101_type,
                        comment,
                    });
                }
            }
            _ => unreachable!(),
        }
        let _ = NetApiBufferFree(raw.cast());
    }

    rows.sort_by(|a, b| accounts::compare(&a.name, &b.name));
    if !first_name.is_empty() {
        rows.retain(|r| accounts::compare(&r.name, &first_name) != Ordering::Less);
    }

    if rows.is_empty() {
        return NERR_SUCCESS;
    }

    let fixed_size = match level {
        100 => size_of::<ServerInfo100>(),
        101 => size_of::<ServerInfo101>(),
        _ => return ERROR_INVALID_LEVEL,
    };
    let limit = if prefmaxlen == MAX_PREFERRED_LENGTH {
        usize::MAX
    } else {
        prefmaxlen as usize
    };

    let mut count = 0usize;
    let mut used_bytes = 0usize;
    for row in &rows {
        let entry_bytes = match level {
            100 => fixed_size.checked_add(wstr_bytes(&row.name)),
            101 => fixed_size
                .checked_add(wstr_bytes(&row.name))
                .and_then(|v| v.checked_add(wstr_bytes(&row.comment))),
            _ => None,
        };
        let Some(cost) = entry_bytes else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = used_bytes.checked_add(cost) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if next > limit {
            break;
        }
        used_bytes = next;
        count += 1;
    }

    if count == 0 {
        total_entries.write_unaligned(rows.len() as DWORD);
        return NERR_BUF_TOO_SMALL;
    }

    let Some(header_bytes) = fixed_size.checked_mul(count) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut packer = match NetBufPacker::alloc(used_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };

    for (i, row) in rows[..count].iter().enumerate() {
        match level {
            100 => {
                let out_row = ServerInfo100 {
                    sv100_platform_id: row.platform_id,
                    sv100_name: packer.push_wstr(&row.name),
                };
                packer
                    .base()
                    .add(i * size_of::<ServerInfo100>())
                    .cast::<ServerInfo100>()
                    .write_unaligned(out_row);
            }
            101 => {
                let out_row = ServerInfo101 {
                    sv101_platform_id: row.platform_id,
                    sv101_name: packer.push_wstr(&row.name),
                    sv101_version_major: row.version_major,
                    sv101_version_minor: row.version_minor,
                    sv101_type: row.sv_type,
                    sv101_comment: packer.push_wstr(&row.comment),
                };
                packer
                    .base()
                    .add(i * size_of::<ServerInfo101>())
                    .cast::<ServerInfo101>()
                    .write_unaligned(out_row);
            }
            _ => return ERROR_INVALID_LEVEL,
        }
    }

    let status = packer.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entries_read.write_unaligned(count as DWORD);
    total_entries.write_unaligned(rows.len() as DWORD);
    if count < rows.len() {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::netapi32::aliases::{NetServerAliasAdd, NetServerAliasDel, ServerAliasInfo0};

    fn build_access_buf(
        resource_ptr: LPWSTR,
        attr: DWORD,
        entries: &[(LPWSTR, DWORD)],
    ) -> Vec<u8> {
        let total = size_of::<AccessInfo1>() + entries.len() * size_of::<AccessList>();
        let mut buf = vec![0u8; total];
        unsafe {
            buf.as_mut_ptr().cast::<AccessInfo1>().write_unaligned(AccessInfo1 {
                acc1_resource_name: resource_ptr,
                acc1_attr: attr,
                acc1_count: entries.len() as DWORD,
            });
            let list_base = buf.as_mut_ptr().add(size_of::<AccessInfo1>()).cast::<AccessList>();
            for (i, &(ugname, access)) in entries.iter().enumerate() {
                list_base.add(i).write_unaligned(AccessList {
                    acl_ugname: ugname,
                    acl_access: access,
                });
            }
        }
        buf
    }

    #[test]
    fn rx_net_access_crud_enum_and_sam_perms() {
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let bad_server = to_wide_z(r"\badserver");
            let mut root_res = to_wide_z(r"C:\RxLocalRoot");
            let mut child_res = to_wide_z(r"C:\RxLocalRoot\Child");
            let mut grand_res = to_wide_z(r"C:\RxLocalRoot\Child\Grand");
            let mut sibling_res = to_wide_z(r"C:\RxLocalRoot2");
            let mut wild_res = to_wide_z(r"C:\RxLocalRoot\*");
            let deep_query = to_wide_z(r"C:\RxLocalRoot\Sub\Missing\file.dat");

            // Create live SAM user + global group + local group for real permission evaluation.
            let mut user_w = to_wide_z("rxlocal_user");
            let mut grp_w = to_wide_z("rxlocal_grp");
            let mut lgrp_w = to_wide_z("rxlocal_lgrp");
            let mut bogus_w = to_wide_z("rxlocal_nonexistent");

            let ui1 = UserInfo1 {
                usri1_name: user_w.as_mut_ptr(),
                usri1_password: null_mut(),
                usri1_password_age: 0,
                usri1_priv: 1,
                usri1_home_dir: null_mut(),
                usri1_comment: null_mut(),
                usri1_flags: 0,
                usri1_script_path: null_mut(),
            };
            assert_eq!(NetUserAdd(null(), 1, (&raw const ui1).cast(), null_mut()), NERR_SUCCESS);

            let gi0_ptr = grp_w.as_mut_ptr();
            assert_eq!(
                NetGroupAdd(null(), 0, (&raw const gi0_ptr).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetGroupAddUser(null(), grp_w.as_ptr(), user_w.as_ptr()),
                NERR_SUCCESS
            );

            let lgi0 = LocalGroupInfo0 {
                lgrpi0_name: lgrp_w.as_mut_ptr(),
            };
            assert_eq!(
                NetLocalGroupAdd(null(), 0, (&raw const lgi0).cast(), null_mut()),
                NERR_SUCCESS
            );
            let lgm3 = LocalGroupMembersInfo3 {
                lgrmi3_domainandname: user_w.as_mut_ptr(),
            };
            assert_eq!(
                NetLocalGroupAddMembers(null(), lgrp_w.as_ptr(), 3, (&raw const lgm3).cast(), 1),
                NERR_SUCCESS
            );

            // Negative checks for RxNetAccessAdd
            let mut parm = 99u32;
            let good_buf = build_access_buf(
                root_res.as_mut_ptr(),
                ACCESS_AUDIT,
                &[
                    (grp_w.as_mut_ptr(), ACCESS_READ | ACCESS_EXEC | ACCESS_GROUP),
                    (lgrp_w.as_mut_ptr(), ACCESS_WRITE | ACCESS_GROUP),
                ],
            );
            assert_eq!(
                RxNetAccessAdd(null(), 0, good_buf.as_ptr(), &mut parm),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                RxNetAccessAdd(remote.as_ptr(), 1, good_buf.as_ptr(), &mut parm),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                RxNetAccessAdd(bad_server.as_ptr(), 1, good_buf.as_ptr(), &mut parm),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                RxNetAccessAdd(null(), 1, null(), &mut parm),
                ERROR_INVALID_PARAMETER
            );

            let wild_buf = build_access_buf(wild_res.as_mut_ptr(), 0, &[]);
            assert_eq!(
                RxNetAccessAdd(null(), 1, wild_buf.as_ptr(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, ACCESS_RESOURCE_NAME_PARMNUM);

            let bad_attr_buf = build_access_buf(root_res.as_mut_ptr(), 0x8000, &[]);
            assert_eq!(
                RxNetAccessAdd(null(), 1, bad_attr_buf.as_ptr(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, ACCESS_ATTR_PARMNUM);

            let bad_perm_buf = build_access_buf(
                root_res.as_mut_ptr(),
                0,
                &[(user_w.as_mut_ptr(), 0x1000)],
            );
            assert_eq!(
                RxNetAccessAdd(null(), 1, bad_perm_buf.as_ptr(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, ACCESS_ACCESS_LIST_PARMNUM);

            let unknown_user_buf = build_access_buf(
                root_res.as_mut_ptr(),
                0,
                &[(bogus_w.as_mut_ptr(), ACCESS_READ)],
            );
            assert_eq!(
                RxNetAccessAdd(null(), 1, unknown_user_buf.as_ptr(), &mut parm),
                NERR_USER_NOT_FOUND
            );

            let unknown_group_buf = build_access_buf(
                root_res.as_mut_ptr(),
                0,
                &[(bogus_w.as_mut_ptr(), ACCESS_READ | ACCESS_GROUP)],
            );
            assert_eq!(
                RxNetAccessAdd(null(), 1, unknown_group_buf.as_ptr(), &mut parm),
                NERR_GROUP_NOT_FOUND
            );

            let mut too_many = vec![0u8; size_of::<AccessInfo1>()];
            too_many.as_mut_ptr().cast::<AccessInfo1>().write_unaligned(AccessInfo1 {
                acc1_resource_name: root_res.as_mut_ptr(),
                acc1_attr: 0,
                acc1_count: MAXPERMENTRIES + 1,
            });
            assert_eq!(
                RxNetAccessAdd(null(), 1, too_many.as_ptr(), &mut parm),
                NERR_ACF_TOO_MANY_LISTS
            );
            assert_eq!(parm, ACCESS_COUNT_PARMNUM);

            // Positive Add + duplicate rejection
            assert_eq!(
                RxNetAccessAdd(null(), 1, good_buf.as_ptr(), &mut parm),
                NERR_SUCCESS
            );
            assert_eq!(
                RxNetAccessAdd(null(), 1, good_buf.as_ptr(), &mut parm),
                NERR_RESOURCE_EXISTS
            );

            // Add child, grandchild, and sibling for Recursive=0 vs Recursive=1 tests
            let child_buf = build_access_buf(child_res.as_mut_ptr(), 0, &[]);
            let grand_buf = build_access_buf(grand_res.as_mut_ptr(), 0, &[]);
            let sibling_buf = build_access_buf(sibling_res.as_mut_ptr(), 0, &[]);
            assert_eq!(RxNetAccessAdd(null(), 1, child_buf.as_ptr(), null_mut()), NERR_SUCCESS);
            assert_eq!(RxNetAccessAdd(null(), 1, grand_buf.as_ptr(), null_mut()), NERR_SUCCESS);
            assert_eq!(RxNetAccessAdd(null(), 1, sibling_buf.as_ptr(), null_mut()), NERR_SUCCESS);

            // GetInfo level 0 and level 1 (including case-insensitive + trailing slash lookup)
            let lookup_alt = to_wide_z(r"c:\rxlocalroot\");
            let mut out: *mut u8 = null_mut();
            assert_eq!(RxNetAccessGetInfo(null(), lookup_alt.as_ptr(), 2, &mut out), ERROR_INVALID_LEVEL);
            assert_eq!(RxNetAccessGetInfo(remote.as_ptr(), lookup_alt.as_ptr(), 1, &mut out), NERR_INVALID_COMPUTER);
            assert_eq!(RxNetAccessGetInfo(null(), lookup_alt.as_ptr(), 0, &mut out), NERR_SUCCESS);
            assert!(!out.is_null());
            let info0 = out.cast::<AccessInfo0>().read_unaligned();
            assert_eq!(read_wide_z(info0.acc0_resource_name, 260), r"C:\RxLocalRoot");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(RxNetAccessGetInfo(null(), lookup_alt.as_ptr(), 1, &mut out), NERR_SUCCESS);
            let info1 = out.cast::<AccessInfo1>().read_unaligned();
            assert_eq!(info1.acc1_attr, ACCESS_AUDIT);
            assert_eq!(info1.acc1_count, 2);
            let list_base = out.add(size_of::<AccessInfo1>()).cast::<AccessList>();
            let e0 = list_base.add(0).read_unaligned();
            let e1 = list_base.add(1).read_unaligned();
            assert_eq!(read_wide_z(e0.acl_ugname, 260), "rxlocal_grp");
            assert_eq!(e0.acl_access, ACCESS_READ | ACCESS_EXEC | ACCESS_GROUP);
            assert_eq!(read_wide_z(e1.acl_ugname, 260), "rxlocal_lgrp");
            assert_eq!(e1.acl_access, ACCESS_WRITE | ACCESS_GROUP);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // GetUserPerms: live SAM union of global + local groups + ancestor inheritance
            let mut perms_raw = [0xAAu8; 6];
            let perms_ptr = perms_raw.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(
                RxNetAccessGetUserPerms(null(), user_w.as_ptr(), deep_query.as_ptr(), perms_ptr),
                NERR_SUCCESS
            );
            assert_eq!(perms_raw[0], 0xAA);
            assert_eq!(perms_raw[5], 0xAA);
            assert_eq!(
                perms_ptr.read_unaligned(),
                ACCESS_READ | ACCESS_EXEC | ACCESS_WRITE
            );

            // Query group perms directly
            let mut gperms = 0u32;
            assert_eq!(
                RxNetAccessGetUserPerms(null(), grp_w.as_ptr(), root_res.as_ptr(), &mut gperms),
                NERR_SUCCESS
            );
            assert_eq!(gperms, ACCESS_READ | ACCESS_EXEC);

            // Remove user from global group -> live SAM change reflected immediately
            assert_eq!(NetGroupDelUser(null(), grp_w.as_ptr(), user_w.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                RxNetAccessGetUserPerms(null(), user_w.as_ptr(), deep_query.as_ptr(), perms_ptr),
                NERR_SUCCESS
            );
            assert_eq!(perms_ptr.read_unaligned(), ACCESS_WRITE);

            // SetInfo level 1002 updates attributes only; level 1 adds explicit user override
            let info1002 = AccessInfo1002 {
                acc1002_attr: ACCESS_AUDIT | 0x10,
            };
            assert_eq!(
                RxNetAccessSetInfo(null(), root_res.as_ptr(), ACCESS_ATTR_INFOLEVEL, (&raw const info1002).cast(), null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                RxNetAccessSetInfo(null(), root_res.as_ptr(), 1004, (&raw const info1002).cast(), null_mut()),
                ERROR_INVALID_LEVEL
            );

            let override_buf = build_access_buf(
                null_mut(),
                ACCESS_AUDIT | 0x20,
                &[
                    (lgrp_w.as_mut_ptr(), ACCESS_WRITE | ACCESS_GROUP),
                    (user_w.as_mut_ptr(), ACCESS_READ),
                ],
            );
            assert_eq!(
                RxNetAccessSetInfo(null(), root_res.as_ptr(), 1, override_buf.as_ptr(), &mut parm),
                NERR_SUCCESS
            );
            assert_eq!(
                RxNetAccessGetUserPerms(null(), user_w.as_ptr(), deep_query.as_ptr(), perms_ptr),
                NERR_SUCCESS
            );
            // Explicit user entry overrides group permissions
            assert_eq!(perms_ptr.read_unaligned(), ACCESS_READ);

            // Negative GetUserPerms checks
            let missing_res = to_wide_z(r"D:\NoSuchBranch\file");
            assert_eq!(
                RxNetAccessGetUserPerms(null(), bogus_w.as_ptr(), root_res.as_ptr(), &mut gperms),
                NERR_USER_NOT_FOUND
            );
            assert_eq!(
                RxNetAccessGetUserPerms(null(), user_w.as_ptr(), missing_res.as_ptr(), &mut gperms),
                NERR_RESOURCE_NOT_FOUND
            );

            // Enum: Recursive=0 vs Recursive=1 and component boundary (sibling C:\RxLocalRoot2 excluded)
            let mut read_cnt = 0u32;
            let mut total_cnt = 0u32;
            let mut resume = 0u32;
            assert_eq!(
                RxNetAccessEnum(
                    null(),
                    root_res.as_ptr(),
                    0,
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    &mut resume,
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_cnt, total_cnt, resume), (2, 2, 0));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Enum: Recursive=1 level 1 walks variable-length ACCESS_INFO_1 + ACCESS_LIST records
            assert_eq!(
                RxNetAccessEnum(
                    null(),
                    root_res.as_ptr(),
                    1,
                    1,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    &mut resume,
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_cnt, total_cnt, resume), (3, 3, 0));
            let mut cursor = out;
            let mut seen = Vec::new();
            for _ in 0..read_cnt {
                let hdr = cursor.cast::<AccessInfo1>().read_unaligned();
                seen.push((read_wide_z(hdr.acc1_resource_name, 260), hdr.acc1_count));
                cursor = cursor.add(
                    size_of::<AccessInfo1>() + (hdr.acc1_count as usize) * size_of::<AccessList>(),
                );
            }
            assert_eq!(
                seen,
                vec![
                    (r"C:\RxLocalRoot".to_string(), 2),
                    (r"C:\RxLocalRoot\Child".to_string(), 0),
                    (r"C:\RxLocalRoot\Child\Grand".to_string(), 0),
                ]
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Recursive=1 level 1 with tight prefmaxlen -> NERR_BUF_TOO_SMALL then paged ERROR_MORE_DATA
            assert_eq!(
                RxNetAccessEnum(
                    null(),
                    root_res.as_ptr(),
                    1,
                    1,
                    &mut out,
                    8,
                    &mut read_cnt,
                    &mut total_cnt,
                    &mut resume,
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(out.is_null() && read_cnt == 0 && total_cnt == 3);

            assert_eq!(
                RxNetAccessEnum(
                    null(),
                    root_res.as_ptr(),
                    1,
                    0,
                    &mut out,
                    48,
                    &mut read_cnt,
                    &mut total_cnt,
                    &mut resume,
                ),
                ERROR_MORE_DATA
            );
            assert!(read_cnt >= 1 && read_cnt < 3 && total_cnt == 3 && resume == read_cnt);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                RxNetAccessEnum(
                    null(),
                    root_res.as_ptr(),
                    1,
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    &mut resume,
                ),
                NERR_SUCCESS
            );
            assert_eq!(resume, 0);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Cleanup all ACL records & SAM accounts
            for res in [&root_res, &child_res, &grand_res, &sibling_res] {
                assert_eq!(RxNetAccessDel(null(), res.as_ptr()), NERR_SUCCESS);
            }
            assert_eq!(RxNetAccessDel(null(), root_res.as_ptr()), NERR_RESOURCE_NOT_FOUND);
            assert_eq!(
                RxNetAccessGetInfo(null(), root_res.as_ptr(), 0, &mut out),
                NERR_RESOURCE_NOT_FOUND
            );

            let _ = NetLocalGroupDel(null(), lgrp_w.as_ptr());
            let _ = NetGroupDel(null(), grp_w.as_ptr());
            let _ = NetUserDel(null(), user_w.as_ptr());
        }
    }

    #[test]
    fn rx_net_server_enum_live_metadata_and_first_name_paging() {
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let mut out: *mut u8 = null_mut();
            let mut read_cnt = 0u32;
            let mut total_cnt = 0u32;

            // Negative checks
            assert_eq!(
                RxNetServerEnum(null(), null(), 100, null_mut(), MAX_PREFERRED_LENGTH, &mut read_cnt, &mut total_cnt, u32::MAX, null(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RxNetServerEnum(null(), null(), 102, &mut out, MAX_PREFERRED_LENGTH, &mut read_cnt, &mut total_cnt, u32::MAX, null(), null()),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                RxNetServerEnum(remote.as_ptr(), null(), 100, &mut out, MAX_PREFERRED_LENGTH, &mut read_cnt, &mut total_cnt, u32::MAX, null(), null()),
                NERR_INVALID_COMPUTER
            );
            let bad_xport = to_wide_z(r"\Device\NoSuchRxTransport");
            assert_eq!(
                RxNetServerEnum(null(), bad_xport.as_ptr(), 100, &mut out, MAX_PREFERRED_LENGTH, &mut read_cnt, &mut total_cnt, u32::MAX, null(), null()),
                NERR_NET_NAME_NOT_FOUND
            );

            // Seed two live guest server aliases so ordering & FirstNameToReturn are deterministic
            let mut alias_a = to_wide_z("RXSRVALIAS_A");
            let mut alias_z = to_wide_z("RXSRVALIAS_Z");
            let a0 = ServerAliasInfo0 {
                srvai0_alias: alias_a.as_mut_ptr(),
                srvai0_target: null_mut(),
                srvai0_default: 0,
                srvai0_reserved: 0,
            };
            let z0 = ServerAliasInfo0 {
                srvai0_alias: alias_z.as_mut_ptr(),
                srvai0_target: null_mut(),
                srvai0_default: 0,
                srvai0_reserved: 0,
            };
            assert_eq!(NetServerAliasAdd(null(), 0, (&raw const a0).cast()), NERR_SUCCESS);
            assert_eq!(NetServerAliasAdd(null(), 0, (&raw const z0).cast()), NERR_SUCCESS);

            // Full level 101 enumeration
            assert_eq!(
                RxNetServerEnum(
                    null(),
                    null(),
                    101,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    u32::MAX,
                    null(),
                    null(),
                ),
                NERR_SUCCESS
            );
            assert!(read_cnt >= 2 && read_cnt == total_cnt);
            let base = out.cast::<ServerInfo101>();
            let names: Vec<String> = (0..read_cnt as usize)
                .map(|i| read_wide_z(base.add(i).read_unaligned().sv101_name, 260))
                .collect();
            assert!(names.iter().any(|n| n.eq_ignore_ascii_case("RXSRVALIAS_A")));
            assert!(names.iter().any(|n| n.eq_ignore_ascii_case("RXSRVALIAS_Z")));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // FirstNameToReturn >= "RXSRVALIAS_M" excludes RXSRVALIAS_A and keeps RXSRVALIAS_Z
            let start_m = to_wide_z("RXSRVALIAS_M");
            assert_eq!(
                RxNetServerEnum(
                    null(),
                    null(),
                    100,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total_cnt,
                    u32::MAX,
                    null(),
                    start_m.as_ptr(),
                ),
                NERR_SUCCESS
            );
            assert!(read_cnt >= 1 && read_cnt == total_cnt);
            let base0 = out.cast::<ServerInfo100>();
            let tail: Vec<String> = (0..read_cnt as usize)
                .map(|i| read_wide_z(base0.add(i).read_unaligned().sv100_name, 260))
                .collect();
            assert!(!tail.iter().any(|n| n.eq_ignore_ascii_case("RXSRVALIAS_A")));
            assert!(tail.iter().any(|n| n.eq_ignore_ascii_case("RXSRVALIAS_Z")));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // PrefMaxSize too small -> NERR_BUF_TOO_SMALL, then partial page -> ERROR_MORE_DATA
            assert_eq!(
                RxNetServerEnum(
                    null(),
                    null(),
                    100,
                    &mut out,
                    4,
                    &mut read_cnt,
                    &mut total_cnt,
                    u32::MAX,
                    null(),
                    null(),
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(out.is_null() && read_cnt == 0 && total_cnt >= 2);

            let mut odd_buf = [0x5Au8; size_of::<*mut u8>() + 2];
            let mut odd_read = [0xA5u8; size_of::<DWORD>() + 2];
            let mut odd_total = [0x3Cu8; size_of::<DWORD>() + 2];
            let rc_partial = RxNetServerEnum(
                null(),
                null(),
                100,
                odd_buf.as_mut_ptr().add(1).cast(),
                48,
                odd_read.as_mut_ptr().add(1).cast(),
                odd_total.as_mut_ptr().add(1).cast(),
                u32::MAX,
                null(),
                alias_a.as_ptr(),
            );
            assert_eq!(rc_partial, ERROR_MORE_DATA);
            assert_eq!((odd_buf[0], odd_buf[size_of::<*mut u8>() + 1]), (0x5A, 0x5A));
            assert_eq!((odd_read[0], odd_read[size_of::<DWORD>() + 1]), (0xA5, 0xA5));
            assert_eq!((odd_total[0], odd_total[size_of::<DWORD>() + 1]), (0x3C, 0x3C));
            let partial_ptr = odd_buf.as_ptr().add(1).cast::<*mut u8>().read_unaligned();
            let partial_read = odd_read.as_ptr().add(1).cast::<DWORD>().read_unaligned();
            let partial_total = odd_total.as_ptr().add(1).cast::<DWORD>().read_unaligned();
            assert!(!partial_ptr.is_null() && partial_read == 1 && partial_total >= 2);
            assert_eq!(NetApiBufferFree(partial_ptr.cast()), NERR_SUCCESS);

            // Cleanup aliases
            assert_eq!(NetServerAliasDel(null(), 0, (&raw const a0).cast()), NERR_SUCCESS);
            assert_eq!(NetServerAliasDel(null(), 0, (&raw const z0).cast()), NERR_SUCCESS);
        }
    }
}
