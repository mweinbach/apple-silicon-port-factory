//! Groups and filtered scans of the explicit process-local URL cache.
//!
//! Wine 12.0-rc2 dlls/wininet/wininet.spec and include/wininet.h supply
//! names and layouts. Wine's dlls/wininet/urlcache.c leaves the group and
//! extended enumeration operations as stubs. Semantics here follow the
//! Microsoft Learn WinINet Cache Group Constants and URL cache function
//! references, including multiple membership and flush-on-delete.
//! https://learn.microsoft.com/windows/win32/wininet/cache-group-constants
//! https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-deleteurlcachegroup

use super::{fail, key, result, Cache, HandleTable, CACHE, MAX_INDEX_BYTES};
use crate::strings;
use crate::thread::defer_lock;
use crate::types::{err, BOOL, HANDLE, LPCSTR, LPCWSTR};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ops::Bound::{Excluded, Unbounded};
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

const CACHEGROUP_FLAG_NONPURGEABLE: u32 = 1;
const CACHEGROUP_FLAG_FLUSHURL_ONDELETE: u32 = 2;
const CACHEGROUP_FLAG_GIDONLY: u32 = 4;
const CACHEGROUP_TYPE_INVALID: u32 = 1;
const CACHEGROUP_ATTRIBUTE_BASIC: u32 = 1;
const CACHEGROUP_ATTRIBUTE_FLAG: u32 = 2;
const CACHEGROUP_ATTRIBUTE_TYPE: u32 = 4;
const CACHEGROUP_ATTRIBUTE_QUOTA: u32 = 8;
const CACHEGROUP_ATTRIBUTE_GROUPNAME: u32 = 16;
const CACHEGROUP_ATTRIBUTE_STORAGE: u32 = 32;
const CACHEGROUP_ATTRIBUTE_GET_ALL: u32 = u32::MAX;
const CACHEGROUP_READWRITE_MASK: u32 = CACHEGROUP_ATTRIBUTE_TYPE
    | CACHEGROUP_ATTRIBUTE_QUOTA
    | CACHEGROUP_ATTRIBUTE_GROUPNAME
    | CACHEGROUP_ATTRIBUTE_STORAGE;
const WRITE_FIELDS: u32 = CACHEGROUP_ATTRIBUTE_FLAG | CACHEGROUP_READWRITE_MASK;
const READ_FIELDS: u32 = WRITE_FIELDS | CACHEGROUP_ATTRIBUTE_BASIC;
const GROUPNAME_MAX_LENGTH: usize = 120;
const ERROR_DISK_FULL: u32 = 112;
const INTERNET_CACHE_GROUP_ADD: u32 = 0;
const INTERNET_CACHE_GROUP_REMOVE: u32 = 1;

// Account for the largest UTF-8 representation of a UTF-16 group name in the
// index limit, so setting or clearing a name can never invalidate the budget.
const GROUP_COST: usize = size_of::<Group>() + size_of::<i64>() + GROUPNAME_MAX_LENGTH * 3;
pub(super) const MEMBER_COST: usize = size_of::<i64>();

pub(super) struct Group {
    flags: u32,
    kind: u32,
    usage: u64,
    quota: u32,
    owner: [u32; 4],
    name: String,
}

impl Group {
    pub(super) fn nonpurgeable(&self) -> bool {
        self.flags & CACHEGROUP_FLAG_NONPURGEABLE != 0
    }

    fn checked_usage(&self, before: u64, after: u64) -> Result<u64, u32> {
        let usage = self
            .usage
            .checked_sub(before)
            .and_then(|n| n.checked_add(after))
            .ok_or(ERROR_DISK_FULL)?;
        // A fresh process-local group has no explicit quota. Nonzero quotas
        // are expressed in KiB and enforced on both joins and replacements.
        if self.quota != 0 && usage > u64::from(self.quota) * 1024 {
            return Err(ERROR_DISK_FULL);
        }
        Ok(usage)
    }
}

// Validate every affected quota before changing any group. A failed commit
// must leave the old file, entry and all its memberships intact.
pub(super) fn resize(
    groups: &mut BTreeMap<i64, Group>,
    memberships: &BTreeSet<i64>,
    before: u64,
    after: u64,
) -> Result<(), u32> {
    if before == after {
        return Ok(());
    }
    for id in memberships {
        groups
            .get(id)
            .ok_or(err::ERROR_INVALID_DATA)?
            .checked_usage(before, after)?;
    }
    for id in memberships {
        if let Some(group) = groups.get_mut(id) {
            group.usage = group.usage - before + after;
        }
    }
    Ok(())
}

static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static GROUP_ENUMS: HandleTable<i64> = HandleTable::new(0x5743_0003, 4);

fn create(flags: u32, reserved: *mut c_void) -> Result<i64, u32> {
    if !reserved.is_null() || !matches!(flags, 0 | CACHEGROUP_FLAG_GIDONLY) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let id = NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    if flags == CACHEGROUP_FLAG_GIDONLY {
        return Ok(id);
    }
    let mut cache = defer_lock(&CACHE);
    if cache.bytes > MAX_INDEX_BYTES - GROUP_COST {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    cache.groups.insert(
        id,
        Group {
            flags: 0,
            kind: CACHEGROUP_TYPE_INVALID,
            usage: 0,
            quota: 0,
            owner: [0; 4],
            name: String::new(),
        },
    );
    cache.bytes += GROUP_COST;
    Ok(id)
}

pub unsafe extern "win64" fn CreateUrlCacheGroup(flags: u32, reserved: *mut c_void) -> i64 {
    create(flags, reserved).unwrap_or_else(|code| {
        crate::teb::set_last_error(code);
        0
    })
}

impl Cache {
    fn remove_group(&mut self, id: i64, flush: bool) -> Result<(), u32> {
        self.groups.remove(&id).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        self.bytes -= GROUP_COST;
        let mut purge = Vec::new();
        for (key, entry) in &mut self.entries {
            if entry.groups.contains(&id) {
                Arc::make_mut(&mut entry.groups).remove(&id);
                self.bytes -= MEMBER_COST;
                if flush && entry.groups.is_empty() {
                    purge.push(key.clone());
                }
            }
        }
        for key in purge {
            // Locked entries are marked pending and disappear on final unlock.
            match self.delete(&key) {
                Ok(()) | Err(err::ERROR_SHARING_VIOLATION) => (),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn membership(&mut self, url: &str, action: u32, id: i64) -> Result<(), u32> {
        let group = self.groups.get_mut(&id).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let entry = self.entries.get_mut(url).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let length = entry.file_size();
        match action {
            INTERNET_CACHE_GROUP_ADD => {
                if entry.pending_delete {
                    return Err(err::ERROR_SHARING_VIOLATION);
                }
                if entry.groups.contains(&id) {
                    return Err(err::ERROR_ALREADY_EXISTS);
                }
                if self.bytes > MAX_INDEX_BYTES - MEMBER_COST {
                    return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                group.usage = group.checked_usage(0, length)?;
                Arc::make_mut(&mut entry.groups).insert(id);
                self.bytes += MEMBER_COST;
            }
            INTERNET_CACHE_GROUP_REMOVE => {
                if !entry.groups.contains(&id) {
                    return Err(err::ERROR_FILE_NOT_FOUND);
                }
                group.usage = group.checked_usage(length, 0)?;
                Arc::make_mut(&mut entry.groups).remove(&id);
                self.bytes -= MEMBER_COST;
            }
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        }
        Ok(())
    }
}

pub unsafe extern "win64" fn DeleteUrlCacheGroup(
    id: i64,
    flags: u32,
    reserved: *mut c_void,
) -> BOOL {
    if !reserved.is_null() || flags & !CACHEGROUP_FLAG_FLUSHURL_ONDELETE != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result(defer_lock(&CACHE).remove_group(id, flags != 0))
}

unsafe fn set_membership(
    url: *const u8,
    action: u32,
    id: i64,
    attrs: *mut u8,
    length: u32,
    reserved: *mut c_void,
    wide: bool,
) -> BOOL {
    if !attrs.is_null()
        || length != 0
        || !reserved.is_null()
        || !matches!(
            action,
            INTERNET_CACHE_GROUP_ADD | INTERNET_CACHE_GROUP_REMOVE
        )
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result(key(url, wide).and_then(|k| defer_lock(&CACHE).membership(&k, action, id)))
}

pub unsafe extern "win64" fn SetUrlCacheEntryGroupA(
    url: LPCSTR,
    action: u32,
    id: i64,
    attrs: *mut u8,
    length: u32,
    reserved: *mut c_void,
) -> BOOL {
    set_membership(url, action, id, attrs, length, reserved, false)
}

pub unsafe extern "win64" fn SetUrlCacheEntryGroupW(
    url: LPCWSTR,
    action: u32,
    id: i64,
    attrs: *mut u8,
    length: u32,
    reserved: *mut c_void,
) -> BOOL {
    set_membership(url.cast(), action, id, attrs, length, reserved, true)
}

unsafe fn next(last: &mut i64, id: *mut i64) -> Result<(), u32> {
    let cache = defer_lock(&CACHE);
    let (&found, _) = cache
        .groups
        .range((Excluded(*last), Unbounded))
        .next()
        .ok_or(err::ERROR_NO_MORE_FILES)?;
    id.write_unaligned(found);
    *last = found;
    Ok(())
}

pub unsafe extern "win64" fn FindFirstUrlCacheGroup(
    flags: u32,
    filter: u32,
    condition: *mut c_void,
    length: u32,
    id: *mut i64,
    reserved: *mut c_void,
) -> HANDLE {
    let mut last = 0;
    let status =
        if flags != 0 || !condition.is_null() || length != 0 || id.is_null() || !reserved.is_null()
        {
            Err(err::ERROR_INVALID_PARAMETER)
        } else if filter != 0 {
            // CACHEGROUP_SEARCH_BYURL is not a supported WinINet search mode.
            Err(err::ERROR_NOT_SUPPORTED)
        } else {
            next(&mut last, id)
        };
    match status {
        Ok(()) => GROUP_ENUMS.insert(last) as HANDLE,
        Err(error) => {
            crate::teb::set_last_error(error);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn FindNextUrlCacheGroup(
    handle: HANDLE,
    id: *mut i64,
    reserved: *mut c_void,
) -> BOOL {
    if id.is_null() || !reserved.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result(
        GROUP_ENUMS
            .with_mut(handle as usize, |last| next(last, id))
            .unwrap_or(Err(err::ERROR_INVALID_HANDLE)),
    )
}

pub(super) fn close(handle: HANDLE) -> bool {
    GROUP_ENUMS.remove(handle as usize).is_some()
}

// INTERNET_CACHE_GROUP_INFOA/W use a fixed, embedded 120-character name.
// The common 36-byte prefix contains no pointers or implicit padding.
#[repr(C)]
#[derive(Default)]
struct GroupPrefix {
    size: u32,
    flags: u32,
    kind: u32,
    disk_usage: u32,
    disk_quota: u32,
    owner: [u32; 4],
}

const NAME_OFFSET: usize = size_of::<GroupPrefix>();
const fn info_size(wide: bool) -> usize {
    NAME_OFFSET + GROUPNAME_MAX_LENGTH * (if wide { 2 } else { 1 })
}

const _: () = {
    assert!(NAME_OFFSET == 36);
    assert!(info_size(false) == 156);
    assert!(info_size(true) == 276);
};

unsafe fn query(
    id: i64,
    flags: u32,
    fields: u32,
    out: *mut u8,
    size: *mut u32,
    reserved: *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    if flags != 0
        || fields == 0
        || !reserved.is_null()
        || size.is_null()
        || (fields != CACHEGROUP_ATTRIBUTE_GET_ALL && fields & !READ_FIELDS != 0)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let cache = defer_lock(&CACHE);
    let group = cache.groups.get(&id).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    let needed = info_size(wide) as u32;
    if out.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let mut prefix = GroupPrefix {
        size: needed,
        ..GroupPrefix::default()
    };
    if fields & (CACHEGROUP_ATTRIBUTE_BASIC | CACHEGROUP_ATTRIBUTE_FLAG) != 0 {
        prefix.flags = group.flags;
    }
    if fields & (CACHEGROUP_ATTRIBUTE_BASIC | CACHEGROUP_ATTRIBUTE_TYPE) != 0 {
        prefix.kind = group.kind;
    }
    if fields & (CACHEGROUP_ATTRIBUTE_BASIC | CACHEGROUP_ATTRIBUTE_QUOTA) != 0 {
        prefix.disk_usage = group.usage.div_ceil(1024).min(u64::from(u32::MAX)) as u32;
        prefix.disk_quota = group.quota;
    }
    if fields & CACHEGROUP_ATTRIBUTE_STORAGE != 0 {
        prefix.owner = group.owner;
    }
    let mut buffer = [0u8; info_size(true)];
    buffer
        .as_mut_ptr()
        .cast::<GroupPrefix>()
        .write_unaligned(prefix);
    let name = buffer.as_mut_ptr().add(NAME_OFFSET);
    if fields & CACHEGROUP_ATTRIBUTE_GROUPNAME != 0 {
        if wide {
            strings::write_wide_z(name.cast(), GROUPNAME_MAX_LENGTH, &group.name);
        } else {
            if group.name.len() >= GROUPNAME_MAX_LENGTH {
                // Never truncate UTF-8 into an ambiguous narrow name.
                return Err(err::ERROR_INSUFFICIENT_BUFFER);
            }
            strings::write_ansi_z(name, GROUPNAME_MAX_LENGTH, &group.name);
        }
    }
    std::ptr::copy_nonoverlapping(buffer.as_ptr(), out, needed as usize);
    size.write_unaligned(needed);
    Ok(())
}

pub unsafe extern "win64" fn GetUrlCacheGroupAttributeA(
    id: i64,
    flags: u32,
    fields: u32,
    out: *mut u8,
    size: *mut u32,
    reserved: *mut c_void,
) -> BOOL {
    result(query(id, flags, fields, out, size, reserved, false))
}

pub unsafe extern "win64" fn GetUrlCacheGroupAttributeW(
    id: i64,
    flags: u32,
    fields: u32,
    out: *mut u8,
    size: *mut u32,
    reserved: *mut c_void,
) -> BOOL {
    result(query(id, flags, fields, out, size, reserved, true))
}

unsafe fn read_name(name: *const u8, wide: bool) -> Result<String, u32> {
    if wide {
        let units = strings::read_wide_units_z(name.cast(), GROUPNAME_MAX_LENGTH);
        if units.len() < GROUPNAME_MAX_LENGTH {
            return String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER);
        }
    } else {
        let bytes = strings::read_ansi_bytes_z(name, GROUPNAME_MAX_LENGTH);
        if bytes.len() < GROUPNAME_MAX_LENGTH {
            return String::from_utf8(bytes).map_err(|_| err::ERROR_INVALID_PARAMETER);
        }
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

unsafe fn update(
    id: i64,
    flags: u32,
    fields: u32,
    info: *const u8,
    reserved: *mut c_void,
    wide: bool,
) -> Result<(), u32> {
    if flags != 0
        || fields == 0
        || fields & !WRITE_FIELDS != 0
        || !reserved.is_null()
        || info.is_null()
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let prefix = info.cast::<GroupPrefix>();
    let size = addr_of!((*prefix).size).read_unaligned() as usize;
    if size != info_size(wide) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut cache = defer_lock(&CACHE);
    let group = cache.groups.get_mut(&id).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    // Check all selected inputs before publishing any changes.
    let flags = if fields & CACHEGROUP_ATTRIBUTE_FLAG != 0 {
        let flags = addr_of!((*prefix).flags).read_unaligned();
        if flags & !CACHEGROUP_FLAG_NONPURGEABLE != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        flags
    } else {
        group.flags
    };
    let quota = if fields & CACHEGROUP_ATTRIBUTE_QUOTA != 0 {
        let quota = addr_of!((*prefix).disk_quota).read_unaligned();
        if quota != 0 && u64::from(quota) * 1024 < group.usage {
            return Err(ERROR_DISK_FULL);
        }
        quota
    } else {
        group.quota
    };
    if fields & CACHEGROUP_ATTRIBUTE_GROUPNAME != 0 {
        group.name = read_name(info.add(NAME_OFFSET), wide)?;
    }
    if fields & CACHEGROUP_ATTRIBUTE_TYPE != 0 {
        group.kind = addr_of!((*prefix).kind).read_unaligned();
    }
    if fields & CACHEGROUP_ATTRIBUTE_STORAGE != 0 {
        group.owner = addr_of!((*prefix).owner).read_unaligned();
    }
    group.flags = flags;
    group.quota = quota;
    Ok(())
}

pub unsafe extern "win64" fn SetUrlCacheGroupAttributeA(
    id: i64,
    flags: u32,
    fields: u32,
    info: *const u8,
    reserved: *mut c_void,
) -> BOOL {
    result(update(id, flags, fields, info, reserved, false))
}

pub unsafe extern "win64" fn SetUrlCacheGroupAttributeW(
    id: i64,
    flags: u32,
    fields: u32,
    info: *const u8,
    reserved: *mut c_void,
) -> BOOL {
    result(update(id, flags, fields, info, reserved, true))
}

#[cfg(test)]
mod tests {
    use super::super::{
        tests::{insert, FileFixture, INDEX},
        CommitUrlCacheEntryA, CreateUrlCacheEntryA, DeleteUrlCacheEntryA, FindCloseUrlCache,
        FindFirstUrlCacheEntryExA, FindFirstUrlCacheEntryExW, FindNextUrlCacheEntryA,
        FindNextUrlCacheEntryExA, FindNextUrlCacheEntryExW, GetUrlCacheEntryInfoA, Info,
        RetrieveUrlCacheEntryFileA, UnlockUrlCacheEntryFileA, COOKIE_CACHE_ENTRY,
        NORMAL_CACHE_ENTRY, URLHISTORY_CACHE_ENTRY,
    };
    use super::*;
    use crate::types::{FALSE, FILETIME, TRUE};
    use std::ptr::null;

    #[test]
    fn group_ids_and_attributes_respect_fixed_buffers_and_selected_fields() {
        let _lock = INDEX.lock().unwrap();
        let initial = defer_lock(&CACHE).bytes;
        unsafe {
            let mut ids = [0x41u8; 10];
            let id = ids.as_mut_ptr().add(1).cast::<i64>();
            let start = || FindFirstUrlCacheGroup(0, 0, null_mut(), 0, id, null_mut());
            assert!(start().is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(CreateUrlCacheGroup(3, null_mut()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let unique = CreateUrlCacheGroup(CACHEGROUP_FLAG_GIDONLY, null_mut());
            assert!(unique > 0 && start().is_null());
            let first = CreateUrlCacheGroup(0, null_mut());
            let second = CreateUrlCacheGroup(0, null_mut());
            assert!(unique < first && first < second);
            let h = start();
            assert!(!h.is_null());
            assert_eq!(id.read_unaligned(), first);
            let mut size = 0;
            assert_eq!(FindNextUrlCacheEntryA(h, null_mut(), &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(FindNextUrlCacheGroup(h, id, null_mut()), TRUE);
            assert_eq!(id.read_unaligned(), second);
            assert_eq!((ids[0], ids[9]), (0x41, 0x41));
            assert_eq!(FindNextUrlCacheGroup(h, id, null_mut()), FALSE);
            assert_eq!(FindCloseUrlCache(h), TRUE);
            assert_eq!(FindNextUrlCacheGroup(h, id, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let mut data = [0x77u8; 278];
            let out = data.as_mut_ptr().add(1);
            let mut len = [0x55u8; 6];
            let length = len.as_mut_ptr().add(1).cast::<u32>();
            length.write_unaligned(275);
            let query_w = || {
                GetUrlCacheGroupAttributeW(
                    first,
                    0,
                    CACHEGROUP_ATTRIBUTE_GET_ALL,
                    out,
                    length,
                    null_mut(),
                )
            };
            assert_eq!(query_w(), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(length.read_unaligned(), 276);
            assert_eq!(data, [0x77; 278]);
            assert_eq!(query_w(), TRUE);
            let prefix = out.cast::<GroupPrefix>();
            let mut current = prefix.read_unaligned();
            assert_eq!(
                (
                    current.size,
                    current.flags,
                    current.kind,
                    current.disk_usage
                ),
                (276, 0, 1, 0)
            );
            current.disk_quota = 8;
            current.owner = [3, 4, 5, 6];
            current.flags = CACHEGROUP_FLAG_NONPURGEABLE;
            prefix.write_unaligned(current);
            let name = out.add(NAME_OFFSET);
            strings::write_wide_z(name.cast(), GROUPNAME_MAX_LENGTH, "Grüße");
            assert_eq!(
                SetUrlCacheGroupAttributeW(first, 0, WRITE_FIELDS, out, null_mut()),
                TRUE
            );
            assert_eq!(
                GetUrlCacheGroupAttributeA(
                    first,
                    0,
                    CACHEGROUP_ATTRIBUTE_GET_ALL,
                    out,
                    length,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(length.read_unaligned(), 156);
            let current = prefix.read_unaligned();
            assert_eq!(
                (current.size, current.flags, current.disk_quota),
                (156, 1, 8)
            );
            assert_eq!(current.owner, [3, 4, 5, 6]);
            assert_eq!(strings::read_ansi_z(name, 120), "Grüße");
            name.write_bytes(0xff, 120);
            addr_of!((*prefix).disk_quota).cast_mut().write_unaligned(3);
            assert_eq!(
                SetUrlCacheGroupAttributeA(
                    first,
                    0,
                    CACHEGROUP_ATTRIBUTE_GROUPNAME | CACHEGROUP_ATTRIBUTE_QUOTA,
                    out,
                    null_mut()
                ),
                FALSE
            );
            strings::write_ansi_z(name, 120, "updated");
            assert_eq!(
                SetUrlCacheGroupAttributeA(
                    first,
                    0,
                    CACHEGROUP_ATTRIBUTE_GROUPNAME,
                    out,
                    null_mut()
                ),
                TRUE
            );
            length.write_unaligned(276);
            assert_eq!(query_w(), TRUE);
            assert_eq!(strings::read_wide_z(name.cast(), 120), "updated");
            assert_eq!(prefix.read_unaligned().disk_quota, 8);
            assert_eq!(
                (data[0], data[277], len[0], len[5]),
                (0x77, 0x77, 0x55, 0x55)
            );
            assert_eq!(DeleteUrlCacheGroup(first, 0, null_mut()), TRUE);
            assert_eq!(DeleteUrlCacheGroup(second, 0, null_mut()), TRUE);
            assert_eq!(query_w(), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
        assert_eq!(defer_lock(&CACHE).bytes, initial);
    }

    #[test]
    fn extended_cursor_filters_ungrouped_and_shared_members_and_retries_in_place() {
        let _lock = INDEX.lock().unwrap();
        let initial = defer_lock(&CACHE).bytes;
        unsafe {
            let first = c"Visited: https://groups.invalid/1".as_ptr().cast();
            let second = c"Visited: https://groups.invalid/2".as_ptr().cast();
            let other = c"Cookie: groups.invalid".as_ptr().cast();
            let wide = strings::to_wide_z("Visited: https://groups.invalid/1");
            let pattern = strings::to_wide_z("visited:");
            let one = CreateUrlCacheGroup(0, null_mut());
            let two = CreateUrlCacheGroup(0, null_mut());
            for url in [first, second, other] {
                insert(url);
            }
            let change = |url, action, id| {
                SetUrlCacheEntryGroupA(url, action, id, null_mut(), 0, null_mut())
            };
            assert_eq!(change(first, 0, one | (1i64 << 32)), FALSE);
            assert_eq!(change(first, 0, one), TRUE);
            assert_eq!(change(second, 0, one), TRUE);
            assert_eq!(
                SetUrlCacheEntryGroupW(wide.as_ptr(), 0, two, null_mut(), 0, null_mut()),
                TRUE
            );
            assert_eq!(change(second, 0, one), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
            let mut raw = [0x58u8; 1026];
            let out = raw.as_mut_ptr().add(1);
            let mut size = 1024;
            let p = std::ptr::addr_of_mut!(size);
            let list = |group, mask| {
                FindFirstUrlCacheEntryExA(
                    null(),
                    0,
                    mask,
                    group,
                    out,
                    p,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            let cursor = list(0, 0);
            assert!(!cursor.is_null());
            let ansi = || strings::read_ansi_z(out.cast::<Info>().read_unaligned().url, 128);
            assert_eq!(ansi(), "Cookie: groups.invalid");
            assert_eq!(FindCloseUrlCache(cursor), TRUE);
            p.write_unaligned(1024);
            assert!(list(one, COOKIE_CACHE_ENTRY).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            let cursor = FindFirstUrlCacheEntryExW(
                pattern.as_ptr(),
                0,
                URLHISTORY_CACHE_ENTRY,
                one,
                out,
                p,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            assert!(!cursor.is_null());
            let name = out.cast::<Info>().read_unaligned().url;
            assert_eq!(
                strings::read_wide_z(name.cast(), 128),
                "Visited: https://groups.invalid/1"
            );
            assert_eq!(FindNextUrlCacheEntryA(cursor, out, p), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            p.write_unaligned(0);
            assert_eq!(
                FindNextUrlCacheEntryExW(cursor, null_mut(), p, null_mut(), null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(size > 112 && size < 1024);
            assert_eq!(
                FindNextUrlCacheEntryExA(cursor, out, p, null_mut(), null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(ansi(), "Visited: https://groups.invalid/2");
            assert_eq!(
                FindNextUrlCacheEntryExA(cursor, out, p, null_mut(), null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(FindCloseUrlCache(cursor), TRUE);
            assert_eq!(
                DeleteUrlCacheGroup(one, CACHEGROUP_FLAG_FLUSHURL_ONDELETE, null_mut()),
                TRUE
            );
            assert_eq!(GetUrlCacheEntryInfoA(first, null_mut(), null_mut()), TRUE);
            assert_eq!(GetUrlCacheEntryInfoA(second, null_mut(), null_mut()), FALSE);
            assert_eq!(change(first, 1, two), TRUE);
            assert_eq!(
                DeleteUrlCacheGroup(two, CACHEGROUP_FLAG_FLUSHURL_ONDELETE, null_mut()),
                TRUE
            );
            assert_eq!(DeleteUrlCacheEntryA(first), TRUE);
            assert_eq!(DeleteUrlCacheEntryA(other), TRUE);
            assert_eq!((raw[0], raw[1025]), (0x58, 0x58));
        }
        assert_eq!(defer_lock(&CACHE).bytes, initial);
    }

    #[test]
    fn group_quota_is_atomic_across_replacements_and_flush_obeys_active_locks() {
        let _lock = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let initial = defer_lock(&CACHE).bytes;
        unsafe {
            let url = c"https://groups.invalid/quota".as_ptr().cast();
            let mut old = [0u8; 260];
            let mut new = [0u8; 260];
            let zero = FILETIME::default();
            let commit = |file| {
                CommitUrlCacheEntryA(
                    url,
                    file,
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null(),
                )
            };
            assert_eq!(
                CreateUrlCacheEntryA(url, 0, null(), old.as_mut_ptr(), 0),
                TRUE
            );
            assert_eq!(
                CreateUrlCacheEntryA(url, 0, null(), new.as_mut_ptr(), 0),
                TRUE
            );
            let first = fixture.path(&strings::read_ansi_z(old.as_ptr(), 260));
            let second = fixture.path(&strings::read_ansi_z(new.as_ptr(), 260));
            std::fs::write(&first, [1; 1024]).unwrap();
            std::fs::write(&second, [2; 1025]).unwrap();
            assert_eq!(commit(old.as_ptr()), TRUE);
            let group = CreateUrlCacheGroup(0, null_mut());
            let set = |n| {
                let mut info = [0u8; 156];
                info.as_mut_ptr()
                    .cast::<GroupPrefix>()
                    .write_unaligned(GroupPrefix {
                        size: 156,
                        disk_quota: n,
                        ..GroupPrefix::default()
                    });
                SetUrlCacheGroupAttributeA(
                    group,
                    0,
                    CACHEGROUP_ATTRIBUTE_QUOTA,
                    info.as_ptr(),
                    null_mut(),
                )
            };
            let get = || {
                let mut info = [0u8; 156];
                let mut size = 156;
                assert_eq!(
                    GetUrlCacheGroupAttributeA(
                        group,
                        0,
                        CACHEGROUP_ATTRIBUTE_BASIC,
                        info.as_mut_ptr(),
                        &mut size,
                        null_mut()
                    ),
                    TRUE
                );
                info.as_ptr()
                    .cast::<GroupPrefix>()
                    .read_unaligned()
                    .disk_usage
            };
            assert_eq!(set(1), TRUE);
            assert_eq!(
                SetUrlCacheEntryGroupA(url, 0, group, null_mut(), 0, null_mut()),
                TRUE
            );
            assert_eq!(get(), 1);
            assert_eq!(commit(new.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_DISK_FULL);
            assert!(first.exists() && second.exists());
            assert_eq!(get(), 1);
            assert_eq!(set(2), TRUE);
            assert_eq!(commit(new.as_ptr()), TRUE);
            assert_eq!(get(), 2);
            assert!(!first.exists() && second.exists());
            assert_eq!(set(1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_DISK_FULL);
            let mut raw = [0u8; 1024];
            let mut size = 1024;
            assert_eq!(
                RetrieveUrlCacheEntryFileA(url, raw.as_mut_ptr(), &mut size, 0),
                TRUE
            );
            assert_eq!(
                DeleteUrlCacheGroup(group, CACHEGROUP_FLAG_FLUSHURL_ONDELETE, null_mut()),
                TRUE
            );
            assert!(second.exists());
            assert_eq!(UnlockUrlCacheEntryFileA(url, 0), TRUE);
            assert!(!second.exists());
        }
        assert_eq!(defer_lock(&CACHE).bytes, initial);
    }
}
