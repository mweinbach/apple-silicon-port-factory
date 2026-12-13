//! Process-local cache configuration and explicit space reclamation.
//!
//! Adapted from Wine 12.0-rc2 dlls/wininet/{urlcache.c,tests/urlcache.c}
//! and include/winineti.h. Copyright 2001, 2002 CodeWeavers (Eric Kohl and
//! Aric Stewart), 2003-2008 Robert Shearman, 2000 Ulrich Czekalla.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! GetUrlCacheConfigInfo uses guest paths and committed sizes. The only
//! writable setting is the process-local content quota used by explicit
//! FreeUrlCacheSpace calls. There is no background scavenger, disk settings
//! persistence or directory traversal.
//! https://learn.microsoft.com/windows/win32/api/winineti/ns-winineti-internet_cache_config_infoa
//! https://learn.microsoft.com/windows/win32/api/winineti/nf-winineti-geturlcacheconfiginfow
//! https://learn.microsoft.com/windows/win32/api/winineti/nf-winineti-freeurlcachespacew

use super::super::cache_files::directory;
use super::super::response_failure;
use super::{
    container, guest_text, result, Cache, Entry, CACHE, COOKIE_CACHE_ENTRY, EDITED_CACHE_ENTRY,
    NORMAL_CACHE_ENTRY, STICKY_CACHE_ENTRY, URLHISTORY_CACHE_ENTRY,
};
use crate::strings;
use crate::thread::defer_lock;
use crate::types::{err, now_filetime, BOOL, LPCSTR, LPCWSTR, TRUE};

const CACHE_CONFIG_CONTENT_PATHS_FC: u32 = 0x100;
const CACHE_CONFIG_COOKIES_PATHS_FC: u32 = 0x200;
const CACHE_CONFIG_HISTORY_PATHS_FC: u32 = 0x400;
const CACHE_CONFIG_QUOTA_FC: u32 = 0x800;
const CACHE_CONFIG_CONTENT_USAGE_FC: u32 = 0x2000;
const CACHE_CONFIG_STICKY_CONTENT_USAGE_FC: u32 = 0x4000;
const PATH_FIELDS: u32 =
    CACHE_CONFIG_CONTENT_PATHS_FC | CACHE_CONFIG_COOKIES_PATHS_FC | CACHE_CONFIG_HISTORY_PATHS_FC;
const SIZE_FIELDS: u32 =
    CACHE_CONFIG_QUOTA_FC | CACHE_CONFIG_CONTENT_USAGE_FC | CACHE_CONFIG_STICKY_CONTENT_USAGE_FC;

// Wine cache_container_open_index's default soft limit in bytes. This
// determines the free-space target, independent of the metadata allocation
// limit and any stricter, explicitly set per-group quota.
pub(super) const DEFAULT_LIMIT: u64 = 0x07ff_5400;
const MAX_PATH: usize = 260;
const PATH_OFFSET: usize = 7 * 4;
const CONFIG_SIZE_A: u32 = (PATH_OFFSET + MAX_PATH + 3 * 4) as u32;
const CONFIG_SIZE_W: u32 = (PATH_OFFSET + 2 * MAX_PATH + 3 * 4) as u32;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
const ERROR_DISK_FULL: u32 = 112;

pub(super) fn folder(kind: u32) -> i32 {
    match kind {
        COOKIE_CACHE_ENTRY => 0x21,     // CSIDL_COOKIES
        URLHISTORY_CACHE_ENTRY => 0x22, // CSIDL_HISTORY
        _ => 0x20,                      // CSIDL_INTERNET_CACHE
    }
}

fn selected(flags: u32) -> Result<u32, u32> {
    if flags & !(PATH_FIELDS | SIZE_FIELDS) != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let kind = match flags & PATH_FIELDS {
        0 | CACHE_CONFIG_CONTENT_PATHS_FC => NORMAL_CACHE_ENTRY,
        CACHE_CONFIG_COOKIES_PATHS_FC => COOKIE_CACHE_ENTRY,
        CACHE_CONFIG_HISTORY_PATHS_FC => URLHISTORY_CACHE_ENTRY,
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    if kind != NORMAL_CACHE_ENTRY && flags & CACHE_CONFIG_STICKY_CONTENT_USAGE_FC != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(kind)
}

#[derive(Default)]
struct Usage {
    index: u64,
    ordinary: u64,
    exempt: u64,
}

impl Cache {
    fn limit(&self, kind: u32) -> u64 {
        if kind == NORMAL_CACHE_ENTRY {
            self.content_limit
        } else {
            DEFAULT_LIMIT
        }
    }

    fn usage(&self, kind: u32) -> Result<Usage, u32> {
        let mut usage = Usage::default();
        for (key, entry) in &self.entries {
            if container(key) != kind {
                continue;
            }
            usage.index += entry.storage(key) as u64;
            let bytes = if entry.kind & STICKY_CACHE_ENTRY != 0 {
                &mut usage.exempt
            } else {
                &mut usage.ordinary
            };
            *bytes = bytes
                .checked_add(entry.file_size())
                .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        }
        for pending in &self.retired {
            if pending.container != kind {
                continue;
            }
            usage.index += super::RetiredFile::cost(&pending.file) as u64;
            let bytes = if pending.sticky {
                &mut usage.exempt
            } else {
                &mut usage.ordinary
            };
            *bytes = bytes
                .checked_add(pending.file.size())
                .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        }
        for reservation in self.reservations.values() {
            if container(&reservation.key) == kind {
                usage.index += reservation.storage() as u64;
            }
        }
        Ok(usage)
    }
}

fn kib(bytes: u64) -> Result<u32, u32> {
    u32::try_from(bytes.div_ceil(1024)).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)
}

unsafe fn config(out: *mut u8, reserved: *mut u32, flags: u32, wide: bool) -> Result<(), u32> {
    if out.is_null() || !reserved.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let kind = selected(flags)?;
    // Wine tests cover zero and sizeof(info)-1 legacy callers. Zero
    // implies the ABI layout. For a positive size, require enough space
    // through CachePath and for every requested trailing usage field.
    // Never read dwContainer or partially fill an undersized record.
    let tail = PATH_OFFSET + MAX_PATH * if wide { 2 } else { 1 };
    let capacity = match out.cast::<u32>().read_unaligned() {
        0 => tail + 3 * 4,
        n => n as usize,
    };
    let required = if flags & CACHE_CONFIG_STICKY_CONTENT_USAGE_FC != 0 {
        tail + 3 * 4
    } else if flags & CACHE_CONFIG_CONTENT_USAGE_FC != 0 {
        tail + 2 * 4
    } else {
        tail
    };
    if capacity < required {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if flags & SIZE_FIELDS != 0 && out.add(4).cast::<u32>().read_unaligned() != 0 {
        // Only the default container ID is defined by the public ABI.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let dir = format!("{}\\", directory(folder(kind))?);
    let (limit, usage) = {
        let cache = defer_lock(&CACHE);
        (cache.limit(kind), cache.usage(kind)?)
    };
    // Common 7-DWORD prefix, inline MAX_PATH name, then three DWORDs.
    // Wine and Windows leave the caller's dwStructSize unchanged, including
    // on older applications that pass zero. The second argument is reserved.
    let prefix = [0, kib(limit)?, 0, TRUE as u32, 0, 1];
    let suffix = [kib(usage.index)?, kib(usage.ordinary)?, kib(usage.exempt)?];
    for (i, word) in prefix.into_iter().enumerate() {
        out.add(4 + i * 4).cast::<u32>().write_unaligned(word);
    }
    if wide {
        strings::write_wide_z(out.add(PATH_OFFSET).cast(), MAX_PATH, &dir);
    } else {
        strings::write_ansi_z(out.add(PATH_OFFSET), MAX_PATH, &dir);
    }
    for (i, word) in suffix.into_iter().enumerate() {
        if tail + (i + 1) * 4 <= capacity {
            out.add(tail + i * 4).cast::<u32>().write_unaligned(word);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn GetUrlCacheConfigInfoA(
    out: *mut u8,
    reserved: *mut u32,
    flags: u32,
) -> BOOL {
    config(out, reserved, flags, false).map_or_else(response_failure, |()| TRUE)
}

pub unsafe extern "win64" fn GetUrlCacheConfigInfoW(
    out: *mut u8,
    reserved: *mut u32,
    flags: u32,
) -> BOOL {
    config(out, reserved, flags, true).map_or_else(response_failure, |()| TRUE)
}

// Wine include/winineti.h assigns CACHE_CONFIG_QUOTA_FC to both
// accessors. The documented content container is zero and its quota is
// in KiB. Wine urlcache.c stores the limit in bytes for FreeUrlCacheSpace.
// Only read the selected fields. Never interpret a supplied path, change
// the virtual mount or delete files as a side effect of changing a limit.
unsafe fn set_config(info: *const u8, flags: u32, size: u32) -> Result<(), u32> {
    if info.is_null() || info.cast::<u32>().read_unaligned() != size || flags == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags != CACHE_CONFIG_QUOTA_FC || info.add(4).cast::<u32>().read_unaligned() != 0 {
        log::warn!("SetUrlCacheConfigInfo only supports the content quota");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let quota = info.add(8).cast::<u32>().read_unaligned();
    if quota == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    defer_lock(&CACHE).content_limit = u64::from(quota) * 1024;
    Ok(())
}

pub unsafe extern "win64" fn SetUrlCacheConfigInfoA(info: *const u8, flags: u32) -> BOOL {
    set_config(info, flags, CONFIG_SIZE_A).map_or_else(response_failure, |()| TRUE)
}

pub unsafe extern "win64" fn SetUrlCacheConfigInfoW(info: *const u8, flags: u32) -> BOOL {
    set_config(info, flags, CONFIG_SIZE_W).map_or_else(response_failure, |()| TRUE)
}

unsafe fn target(path: *const u8, wide: bool) -> Result<u32, u32> {
    if path.is_null() {
        return Ok(NORMAL_CACHE_ENTRY);
    }
    let input = guest_text(path, wide)?.replace('/', "\\");
    let input = input.trim_end_matches('\\');
    for kind in [
        NORMAL_CACHE_ENTRY,
        COOKIE_CACHE_ENTRY,
        URLHISTORY_CACHE_ENTRY,
    ] {
        if input.eq_ignore_ascii_case(&directory(folder(kind))?) {
            return Ok(kind);
        }
    }
    Err(err::ERROR_PATH_NOT_FOUND)
}

impl Entry {
    // Wine urlcache_rate_entry protects recently accessed entries, then
    // weights access age and hit count. A smaller value is purged first.
    fn rating(&self, now: u64) -> Option<u64> {
        let age = now.checked_sub(self.accessed.to_u64())? / 10_000_000;
        if age < 600 || (self.kind & STICKY_CACHE_ENTRY != 0 && age < u64::from(self.exempt_delta))
        {
            return None;
        }
        Some(400 * 86400 / (86400 + age) + u64::from(self.hits.min(100)))
    }
}

impl Cache {
    fn free_space(&mut self, kind: u32, percent: u32) -> Result<(), u32> {
        let full = percent == 100;
        let desired = self.limit(kind) * u64::from(100 - percent) / 100;
        self.retry_retired(kind);
        let usage = self.usage(kind)?;
        let mut total = usage
            .ordinary
            .checked_add(usage.exempt)
            .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
        if !full && total <= desired {
            return Ok(());
        }
        let now = now_filetime();
        let mut eligible = Vec::new();
        let mut locked = false;
        for (key, entry) in &self.entries {
            if container(key) != kind
                || entry.kind & EDITED_CACHE_ENTRY != 0
                || entry
                    .groups
                    .iter()
                    .any(|id| self.groups.get(id).is_some_and(|g| g.nonpurgeable()))
            {
                continue;
            }
            if entry.uses() != 0 {
                locked = true;
                continue;
            }
            let score = if full {
                0
            } else if let Some(score) = entry.rating(now) {
                score
            } else {
                continue;
            };
            eligible.push((score, key.clone(), entry.file_size()));
        }
        // Sort the actual guest index, rather than sampling an on-disk hash
        // table. An explicit 100% cleanup includes zero-length metadata.
        eligible.sort_unstable();
        for (_, key, bytes) in eligible {
            let pending = self.retired.len();
            self.delete(&key)?;
            if pending == self.retired.len() {
                total -= bytes;
            }
            if !full && total <= desired {
                return Ok(());
            }
        }
        if full || total > desired {
            if let Some(blocked) = self.retired.iter().find(|file| file.container == kind) {
                return Err(blocked.error);
            }
        }
        if full && locked {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        if total > desired {
            return Err(ERROR_DISK_FULL);
        }
        Ok(())
    }
}

unsafe fn free(path: *const u8, percent: u32, filter: u32, wide: bool) -> Result<(), u32> {
    if !(1..=100).contains(&percent) || filter != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let kind = target(path, wide)?;
    defer_lock(&CACHE).free_space(kind, percent)
}

pub unsafe extern "win64" fn FreeUrlCacheSpaceA(path: LPCSTR, percent: u32, filter: u32) -> BOOL {
    result(free(path, percent, filter, false))
}

pub unsafe extern "win64" fn FreeUrlCacheSpaceW(path: LPCWSTR, percent: u32, filter: u32) -> BOOL {
    result(free(path.cast(), percent, filter, true))
}

#[cfg(test)]
mod tests {
    use super::super::{
        tests::{insert, FileFixture, INDEX},
        CommitUrlCacheEntryA, CreateUrlCacheEntryA, GetUrlCacheEntryInfoA, Info,
        RetrieveUrlCacheEntryFileA, SetUrlCacheEntryInfoA, UnlockUrlCacheEntryFileA,
        CACHE_ENTRY_ACCTIME_FC,
    };
    use super::*;
    use crate::types::{FALSE, FILETIME};
    use std::ptr::{null, null_mut};

    #[test]
    fn configuration_keeps_supplied_struct_size_and_returns_exact_mapped_folders() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            for (flags, csidl) in [
                (0, 0x20),
                (CACHE_CONFIG_CONTENT_PATHS_FC, 0x20),
                (CACHE_CONFIG_COOKIES_PATHS_FC, 0x21),
                (CACHE_CONFIG_HISTORY_PATHS_FC, 0x22),
            ] {
                let expected = format!("{}\\", directory(csidl).unwrap());
                let mut data = [0x55u8; 562];
                let out = data.as_mut_ptr().add(1);
                let word = |offset| out.add(offset).cast::<u32>().read_unaligned();
                out.cast::<u32>().write_unaligned(299);
                assert_eq!(GetUrlCacheConfigInfoA(out, null_mut(), flags), TRUE);
                assert_eq!(word(0), 299);
                assert_eq!(
                    (word(4), word(8), word(16), word(24)),
                    (0, DEFAULT_LIMIT as u32 / 1024, 1, 1)
                );
                assert_eq!(strings::read_ansi_z(out.add(28), 260), expected);
                assert_eq!((data[0], data[301]), (0x55, 0x55));
                assert_eq!(&data[297..301], &[0x55; 4]);
                out.cast::<u32>().write_unaligned(0);
                assert_eq!(GetUrlCacheConfigInfoW(out, null_mut(), flags), TRUE);
                assert_eq!(word(0), 0);
                assert_eq!(strings::read_wide_z(out.add(28).cast(), 260), expected);
                assert_eq!((data[0], data[561]), (0x55, 0x55));
                data.fill(0x44);
                assert_eq!(GetUrlCacheConfigInfoW(out, null_mut(), PATH_FIELDS), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(GetUrlCacheConfigInfoA(out, &mut 0, flags), FALSE);
                assert_eq!(data, [0x44; 562]);
            }
            assert_eq!(GetUrlCacheConfigInfoA(null_mut(), null_mut(), 0), FALSE);
        }
    }

    #[test]
    fn config_never_touches_unallocated_fields_of_a_short_legacy_structure() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let rejected = |size: u32, flags, wide| {
                let mut storage = [0x9du8; 562];
                let out = storage.as_mut_ptr().add(1);
                out.cast::<u32>().write_unaligned(size);
                let before = storage;
                let read = if wide {
                    GetUrlCacheConfigInfoW
                } else {
                    GetUrlCacheConfigInfoA
                };
                assert_eq!(read(out, null_mut(), flags), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(storage, before);
            };
            rejected(4, CACHE_CONFIG_QUOTA_FC, false);
            rejected(28, CACHE_CONFIG_HISTORY_PATHS_FC, true);
            rejected(CONFIG_SIZE_A - 5, CACHE_CONFIG_CONTENT_USAGE_FC, false);
            rejected(
                CONFIG_SIZE_W - 1,
                CACHE_CONFIG_STICKY_CONTENT_USAGE_FC,
                true,
            );
            let mut storage = [0x9du8; 562];
            let out = storage.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(CONFIG_SIZE_W - 4);
            out.add(4).cast::<u32>().write_unaligned(0);
            assert_eq!(
                GetUrlCacheConfigInfoW(out, null_mut(), CACHE_CONFIG_CONTENT_USAGE_FC),
                TRUE
            );
            assert_eq!(&storage[557..], &[0x9d; 5]);
        }
    }

    #[test]
    fn guest_quota_is_shared_between_widths_and_used_only_on_explicit_cleanup() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let initial = {
            let cache = defer_lock(&CACHE);
            assert!(cache
                .entries
                .keys()
                .all(|key| container(key) != NORMAL_CACHE_ENTRY));
            assert!(cache.retired.is_empty());
            cache.content_limit
        };
        struct Restore(u64);
        impl Drop for Restore {
            fn drop(&mut self) {
                defer_lock(&CACHE).content_limit = self.0;
            }
        }
        let _restore = Restore(initial);
        unsafe {
            let url = c"https://quota.invalid/only".as_ptr().cast();
            let mut file = [0u8; MAX_PATH];
            assert_eq!(
                CreateUrlCacheEntryA(url, 2048, null(), file.as_mut_ptr(), 0),
                TRUE
            );
            let host = fixture.path(&strings::read_ansi_z(file.as_ptr(), MAX_PATH));
            std::fs::write(&host, [0x23; 2048]).unwrap();
            let zero = FILETIME::default();
            assert_eq!(
                CommitUrlCacheEntryA(
                    url,
                    file.as_ptr(),
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null()
                ),
                TRUE
            );
            let previous = Info::default();
            assert_eq!(
                SetUrlCacheEntryInfoA(
                    url,
                    std::ptr::from_ref(&previous).cast(),
                    CACHE_ENTRY_ACCTIME_FC
                ),
                TRUE
            );
            assert_eq!(FreeUrlCacheSpaceA(null(), 50, 0), TRUE);
            assert!(host.is_file());

            let mut raw = [0x5au8; CONFIG_SIZE_W as usize + 2];
            let p = raw.as_mut_ptr().add(1).cast::<u32>();
            p.write_unaligned(CONFIG_SIZE_A);
            p.add(1).write_unaligned(0);
            p.add(2).write_unaligned(2);
            let before = raw;
            assert_eq!(
                SetUrlCacheConfigInfoA(p.cast(), CACHE_CONFIG_QUOTA_FC),
                TRUE
            );
            assert_eq!(raw, before);
            assert!(host.is_file());
            p.write_unaligned(CONFIG_SIZE_W);
            assert_eq!(
                GetUrlCacheConfigInfoW(p.cast(), null_mut(), SIZE_FIELDS),
                TRUE
            );
            assert_eq!(p.add(2).read_unaligned(), 2);
            assert_eq!(p.add(138).read_unaligned(), 2);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0x5a, 0x5a));
            assert_eq!(
                GetUrlCacheConfigInfoW(p.cast(), null_mut(), CACHE_CONFIG_HISTORY_PATHS_FC),
                TRUE
            );
            assert_eq!(p.add(2).read_unaligned(), kib(DEFAULT_LIMIT).unwrap());

            // Unknown containers, mixed flags and mismatched widths cannot
            // partially update the quota or reclaim the fixture.
            p.add(1).write_unaligned(1);
            assert_eq!(
                SetUrlCacheConfigInfoW(p.cast(), CACHE_CONFIG_QUOTA_FC),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            p.add(1).write_unaligned(0);
            assert_eq!(SetUrlCacheConfigInfoW(p.cast(), SIZE_FIELDS), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                SetUrlCacheConfigInfoA(p.cast(), CACHE_CONFIG_QUOTA_FC),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetUrlCacheConfigInfoA(null(), CACHE_CONFIG_QUOTA_FC), FALSE);
            p.add(2).write_unaligned(0);
            assert_eq!(
                SetUrlCacheConfigInfoW(p.cast(), CACHE_CONFIG_QUOTA_FC),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                GetUrlCacheConfigInfoA(p.cast(), null_mut(), SIZE_FIELDS),
                TRUE
            );
            assert_eq!(p.add(2).read_unaligned(), 2);
            assert!(host.is_file());
            assert_eq!(FreeUrlCacheSpaceW(null(), 50, 0), TRUE);
            assert!(!host.exists());
            assert_eq!(
                GetUrlCacheConfigInfoA(p.cast(), null_mut(), SIZE_FIELDS),
                TRUE
            );
            assert_eq!(p.add(73).read_unaligned(), 0);

            p.add(2).write_unaligned(u32::MAX);
            assert_eq!(
                SetUrlCacheConfigInfoW(p.cast(), CACHE_CONFIG_QUOTA_FC),
                TRUE
            );
            assert_eq!(
                GetUrlCacheConfigInfoA(p.cast(), null_mut(), CACHE_CONFIG_QUOTA_FC),
                TRUE
            );
            assert_eq!(p.add(2).read_unaligned(), u32::MAX);
            assert_eq!(defer_lock(&CACHE).content_limit, u64::from(u32::MAX) * 1024);
        }
    }

    #[test]
    fn cleanup_ranks_old_files_and_respects_explicit_containers_and_locks() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let before = defer_lock(&CACHE).bytes;
        unsafe {
            let old = c"https://space.invalid/old".as_ptr().cast();
            let fresh = c"https://space.invalid/fresh".as_ptr().cast();
            let history = c"Visited: https://space.invalid/1".as_ptr().cast();
            insert(history);
            let add = |url, length, kind| {
                let mut name = [0u8; MAX_PATH];
                assert_eq!(
                    CreateUrlCacheEntryA(url, 0, null(), name.as_mut_ptr(), 0),
                    TRUE
                );
                let host = fixture.path(&strings::read_ansi_z(name.as_ptr(), MAX_PATH));
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&host)
                    .unwrap()
                    .set_len(length)
                    .unwrap();
                let zero = FILETIME::default();
                assert_eq!(
                    CommitUrlCacheEntryA(
                        url,
                        name.as_ptr(),
                        zero,
                        zero,
                        kind,
                        null_mut(),
                        0,
                        null(),
                        null()
                    ),
                    TRUE
                );
                host
            };
            let old_path = add(old, 2 * 1024 * 1024, NORMAL_CACHE_ENTRY);
            let fresh_path = add(fresh, 2048, STICKY_CACHE_ENTRY);
            let mut raw = [0u8; 1024];
            let out = raw.as_mut_ptr().add(1);
            let usage = || {
                out.add(4).cast::<u32>().write_unaligned(0);
                assert_eq!(GetUrlCacheConfigInfoA(out, null_mut(), SIZE_FIELDS), TRUE);
                (
                    out.add(292).cast::<u32>().read_unaligned(),
                    out.add(296).cast::<u32>().read_unaligned(),
                )
            };
            assert_eq!(usage(), (2048, 2));
            assert_eq!(FreeUrlCacheSpaceA(null(), 0, 0), FALSE);
            assert_eq!(FreeUrlCacheSpaceA(null(), 101, 0), FALSE);
            assert_eq!(FreeUrlCacheSpaceW(null(), 100, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                FreeUrlCacheSpaceA(c"C:\\outside".as_ptr().cast(), 100, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            assert_eq!(FreeUrlCacheSpaceA(null(), 99, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_DISK_FULL);
            assert!(old_path.exists() && fresh_path.exists());
            let previous = Info::default();
            assert_eq!(
                SetUrlCacheEntryInfoA(
                    old,
                    std::ptr::from_ref(&previous).cast(),
                    CACHE_ENTRY_ACCTIME_FC
                ),
                TRUE
            );
            assert_eq!(FreeUrlCacheSpaceA(null(), 99, 0), TRUE);
            assert!(!old_path.exists() && fresh_path.exists());
            assert_eq!(usage(), (0, 2));
            let mut len = 1023;
            assert_eq!(RetrieveUrlCacheEntryFileA(fresh, out, &mut len, 0), TRUE);
            assert_eq!(FreeUrlCacheSpaceA(null(), 100, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(fresh_path.exists());
            assert_eq!(UnlockUrlCacheEntryFileA(fresh, 0), TRUE);
            assert_eq!(FreeUrlCacheSpaceW(null(), 100, 0), TRUE);
            assert!(!fresh_path.exists());
            assert_eq!(GetUrlCacheEntryInfoA(history, null_mut(), null_mut()), TRUE);
            // Replace the size written by the previous file query with the
            // size of the configuration structure now using the buffer.
            out.cast::<u32>().write_unaligned(CONFIG_SIZE_W);
            assert_eq!(
                GetUrlCacheConfigInfoW(out, null_mut(), CACHE_CONFIG_HISTORY_PATHS_FC),
                TRUE
            );
            assert_eq!(
                FreeUrlCacheSpaceW(out.add(PATH_OFFSET).cast(), 100, 0),
                TRUE
            );
            assert_eq!(
                GetUrlCacheEntryInfoA(history, null_mut(), null_mut()),
                FALSE
            );
        }
        assert_eq!(defer_lock(&CACHE).bytes, before);
    }

    #[test]
    fn external_readers_defer_disk_cleanup_and_retries_preserve_modified_files() {
        use super::super::DeleteUrlCacheEntryA;
        use crate::kernel32::file::CreateFileW;
        use crate::types::INVALID_HANDLE_VALUE;

        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let initial = defer_lock(&CACHE).bytes;
        unsafe {
            for preserve in [false, true] {
                let url = c"https://sharing.invalid/busy".as_ptr().cast();
                let mut name = [0u8; 260];
                assert_eq!(
                    CreateUrlCacheEntryA(url, 0, null(), name.as_mut_ptr(), 0),
                    TRUE
                );
                let guest = strings::read_ansi_z(name.as_ptr(), 260);
                let host = fixture.path(&guest);
                std::fs::write(&host, b"owned").unwrap();
                let zero = FILETIME::default();
                assert_eq!(
                    CommitUrlCacheEntryA(
                        url,
                        name.as_ptr(),
                        zero,
                        zero,
                        NORMAL_CACHE_ENTRY,
                        null_mut(),
                        0,
                        null(),
                        null()
                    ),
                    TRUE
                );
                let wide = strings::to_wide_z(&guest);
                let reader =
                    CreateFileW(wide.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
                assert_ne!(reader, INVALID_HANDLE_VALUE);
                // The URL is unlinked immediately but allocation and bytes
                // remain charged until the guest releases FILE_SHARE_READ.
                assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
                assert_eq!(GetUrlCacheEntryInfoA(url, null_mut(), null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
                assert_eq!(FreeUrlCacheSpaceA(null(), 100, 0), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
                assert!(host.is_file());
                assert!(defer_lock(&CACHE).bytes > initial);
                assert!(crate::handles::close(reader));
                if preserve {
                    std::fs::write(&host, b"external edit").unwrap();
                }
                assert_eq!(FreeUrlCacheSpaceA(null(), 100, 0), TRUE);
                assert_eq!(defer_lock(&CACHE).bytes, initial);
                if preserve {
                    assert_eq!(std::fs::read(&host).unwrap(), b"external edit");
                } else {
                    assert!(!host.exists());
                }
            }
        }
    }
}
