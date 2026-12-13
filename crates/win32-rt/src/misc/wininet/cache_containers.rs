//! Process-local WinINet cache containers and header words.
//!
//! The Win64 prototypes come from Microsoft's Winineti.h, sections
//! INTERNET_CACHE_CONTAINER_INFO and CACHE_HEADER_DATA_*.
//! https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/Winineti.h
//! https://learn.microsoft.com/windows/win32/api/winineti/nf-winineti-createurlcachecontainera
//! The built-in cache prefixes follow Wine 12.0-rc2 dlls/wininet/urlcache.c
//! (Copyright 2001, 2002 CodeWeavers, Eric Kohl, Aric Stewart and 2003–2008
//! Robert Shearman, LGPL-2.1-or-later). Wine's placeholder DWORD parameters
//! for pointers would truncate a Win64 caller. GROUPID is one 64-bit argument.

use super::super::cache_files::directory;
use super::*;
use crate::types::HWND;
use crate::user32::{message::PostMessageW, window::IsWindow};

const CONTENT: [(&str, &str); 3] = [
    ("Content", ""),
    ("History", "Visited:"),
    ("Cookies", "Cookie:"),
];
const CONTAINER_VERSION: usize = 1;
const COOKIE_VERSION: usize = 2;
const TARGET: usize = 3;
const MESSAGE: usize = 4;
const FILTER: usize = 21;
const READS: usize = 9;
const WRITES: usize = 10;
const ADD: u32 = 1;
const DELETE: u32 = 2;
const UPDATE: u32 = 4;
const STICKY: u32 = 16;
const UNSTICKY: u32 = 32;

#[derive(Clone)]
struct Container {
    name: Arc<str>,
    prefix: Arc<str>,
    limit: u64,
}

impl Container {
    fn cost(&self) -> usize {
        size_of::<Self>() + self.name.len() + self.prefix.len()
    }
}

#[derive(Clone, Copy)]
struct Notice {
    hwnd: usize,
    message: u32,
    group: i64,
    events: u32,
}

pub(super) struct Registry {
    custom: Vec<Container>,
    data: [u32; 32],
    notify: Option<Notice>,
}

impl Registry {
    pub(super) const fn new() -> Self {
        let mut data = [0; 32];
        data[CONTAINER_VERSION] = 1;
        Self {
            custom: Vec::new(),
            data,
            notify: None,
        }
    }

    fn increment(&mut self, index: usize) -> u32 {
        self.data[index] = self.data[index].wrapping_add(1);
        self.data[index]
    }

    pub(super) fn read(&mut self) {
        self.increment(READS);
    }

    pub(super) fn prefix(&self, prefix: &str) -> Option<Arc<str>> {
        self.custom
            .iter()
            .find(|c| c.prefix.eq_ignore_ascii_case(prefix))
            .map(|c| c.prefix.clone())
    }

    fn snapshot(&self) -> Cursor {
        let mut entries: Vec<_> = CONTENT
            .iter()
            .map(|&(name, prefix)| Container {
                name: name.into(),
                prefix: prefix.into(),
                limit: 0,
            })
            .collect();
        entries.extend(self.custom.iter().cloned());
        Cursor { entries, next: 0 }
    }

    fn notice(&mut self, op: u32, groups: Option<&BTreeSet<i64>>) -> Option<Notice> {
        self.increment(WRITES);
        let mut notice = self.notify?;
        notice.events &= op;
        if notice.events == 0
            || notice.group != 0 && !groups.is_some_and(|g| g.contains(&notice.group))
        {
            return None;
        }
        Some(notice)
    }
}

impl Cache {
    pub(super) fn check_container(&self, key: &str, bytes: u64) -> Result<(), u32> {
        let Some(rule) = self
            .containers
            .custom
            .iter()
            .find(|c| key.starts_with(c.prefix.as_ref()))
        else {
            return Ok(());
        };
        let mut left = rule.limit.checked_sub(bytes).ok_or(112u32)?;
        for (k, e) in self
            .entries
            .iter()
            .filter(|(k, _)| k.starts_with(rule.prefix.as_ref()))
        {
            if k.as_ref() != key {
                left = left.checked_sub(e.file_size()).ok_or(112u32)?; // ERROR_DISK_FULL
            }
        }
        Ok(())
    }

    fn add_container(&mut self, value: Container) -> Result<(), u32> {
        let prefix = value.prefix.as_ref();
        if CONTENT.iter().any(|&(n, p)| {
            n.eq_ignore_ascii_case(&value.name) || !p.is_empty() && prefix.starts_with(p)
        }) || self.containers.custom.iter().any(|c| {
            c.name.eq_ignore_ascii_case(&value.name)
                || c.prefix.eq_ignore_ascii_case(prefix)
                || c.prefix.starts_with(prefix)
                || prefix.starts_with(c.prefix.as_ref())
        }) {
            return Err(err::ERROR_ALREADY_EXISTS);
        }
        if self.entries.keys().any(|k| k.starts_with(prefix))
            || self
                .reservations
                .values()
                .any(|r| r.key.starts_with(prefix))
        {
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        if self.bytes + value.cost() > MAX_INDEX_BYTES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        self.bytes += value.cost();
        self.containers.custom.push(value);
        self.containers.increment(CONTAINER_VERSION);
        Ok(())
    }

    fn remove_container(&mut self, name: &str) -> Result<(), u32> {
        if CONTENT.iter().any(|&(n, _)| n.eq_ignore_ascii_case(name)) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let index = self
            .containers
            .custom
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let prefix = self.containers.custom[index].prefix.as_ref();
        if self.entries.keys().any(|k| k.starts_with(prefix))
            || self
                .reservations
                .values()
                .any(|r| r.key.starts_with(prefix))
        {
            return Err(err::ERROR_DIR_NOT_EMPTY);
        }
        self.bytes -= self.containers.custom.remove(index).cost();
        self.containers.increment(CONTAINER_VERSION);
        Ok(())
    }
}

fn default_path(path: &str) -> Result<(), u32> {
    let current = directory(0x20)?;
    if current.eq_ignore_ascii_case(path.trim_end_matches('\\')) {
        Ok(())
    } else {
        Err(err::ERROR_NOT_SUPPORTED)
    }
}

unsafe fn create(
    name: *const u8,
    prefix: *const u8,
    path: *const u8,
    kb: u32,
    kind: u32,
    options: u32,
    buffer: *mut c_void,
    size: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if options != 0 || !buffer.is_null() || !size.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let name = guest_text(name, wide)?;
    let prefix = guest_text(prefix, wide)?;
    if name.is_empty()
        || prefix.is_empty()
        || name.len() >= 260
        || prefix.len() > 2084
        || name.chars().chain(prefix.chars()).any(char::is_control)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !matches!(kind, 0 | NORMAL_CACHE_ENTRY) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if !path.is_null() {
        default_path(&guest_text(path, wide)?)?;
    }
    let mut cache = defer_lock(&CACHE);
    let limit = if kb == 0 {
        cache.content_limit
    } else {
        1024 * u64::from(kb)
    };
    cache.add_container(Container {
        name: name.into(),
        prefix: prefix.into(),
        limit,
    })
}

pub unsafe extern "win64" fn CreateUrlCacheContainerA(
    name: LPCSTR,
    prefix: LPCSTR,
    path: LPCSTR,
    kb: u32,
    kind: u32,
    options: u32,
    buffer: *mut c_void,
    size: *mut u32,
) -> BOOL {
    result(create(
        name, prefix, path, kb, kind, options, buffer, size, false,
    ))
}

pub unsafe extern "win64" fn CreateUrlCacheContainerW(
    name: LPCWSTR,
    prefix: LPCWSTR,
    path: LPCWSTR,
    kb: u32,
    kind: u32,
    options: u32,
    buffer: *mut c_void,
    size: *mut u32,
) -> BOOL {
    result(create(
        name.cast(),
        prefix.cast(),
        path.cast(),
        kb,
        kind,
        options,
        buffer,
        size,
        true,
    ))
}

unsafe fn delete(name: *const u8, options: u32, wide: bool) -> Result<(), u32> {
    let name = guest_text(name, wide)?;
    if options != 0 || name.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    defer_lock(&CACHE).remove_container(&name)
}

pub unsafe extern "win64" fn DeleteUrlCacheContainerA(name: LPCSTR, options: u32) -> BOOL {
    result(delete(name, options, false))
}

pub unsafe extern "win64" fn DeleteUrlCacheContainerW(name: LPCWSTR, options: u32) -> BOOL {
    result(delete(name.cast(), options, true))
}

#[repr(C)]
#[derive(Default)]
struct ContainerInfo {
    version: u32,
    padding: u32,
    name: *mut u8,
    prefix: *mut u8,
    volume_label: *mut u8,
    volume_title: *mut u8,
}
const _: () = assert!(size_of::<ContainerInfo>() == 40);

struct Cursor {
    entries: Vec<Container>,
    next: usize,
}

static ENUMS: HandleTable<Cursor> = HandleTable::new(0x434e_0000_0001, 1);

impl Cursor {
    unsafe fn next(&mut self, out: *mut u8, size: *mut u32, wide: bool) -> Result<(), u32> {
        if size.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let item = self
            .entries
            .get(self.next)
            .ok_or(err::ERROR_NO_MORE_ITEMS)?;
        let text = |s: &str| -> Vec<u8> {
            if wide {
                s.encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect()
            } else {
                s.bytes().chain(Some(0)).collect()
            }
        };
        let name = text(&item.name);
        let prefix = text(&item.prefix);
        let bytes = (size_of::<ContainerInfo>() + name.len() + prefix.len()) as u32;
        let capacity = size.read_unaligned();
        size.write_unaligned(bytes);
        if out.is_null() || capacity < bytes {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let name_ptr = out.add(size_of::<ContainerInfo>());
        let prefix_ptr = name_ptr.add(name.len());
        // The process-local index has no persistent on-disk format or volume.
        out.cast::<ContainerInfo>().write_unaligned(ContainerInfo {
            name: name_ptr,
            prefix: prefix_ptr,
            ..ContainerInfo::default()
        });
        std::ptr::copy_nonoverlapping(name.as_ptr(), name_ptr, name.len());
        std::ptr::copy_nonoverlapping(prefix.as_ptr(), prefix_ptr, prefix.len());
        self.next += 1;
        Ok(())
    }
}

unsafe fn first(
    modified: *mut u32,
    out: *mut u8,
    size: *mut u32,
    options: u32,
    wide: bool,
) -> HANDLE {
    if modified.is_null() || size.is_null() || options & !1 != 0 {
        fail(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let (version, mut view) = {
        let cache = defer_lock(&CACHE);
        let version = cache.containers.data[CONTAINER_VERSION];
        if options & 1 != 0 && modified.read_unaligned() == version {
            fail(12051); // ERROR_INTERNET_NO_NEW_CONTAINERS
            return null_mut();
        }
        (version, cache.containers.snapshot())
    };
    match view.next(out, size, wide) {
        Ok(()) => {
            modified.write_unaligned(version);
            ENUMS.insert(view) as HANDLE
        }
        Err(code) => {
            fail(code);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn FindFirstUrlCacheContainerA(
    modified: *mut u32,
    out: *mut u8,
    size: *mut u32,
    options: u32,
) -> HANDLE {
    first(modified, out, size, options, false)
}

pub unsafe extern "win64" fn FindFirstUrlCacheContainerW(
    modified: *mut u32,
    out: *mut u8,
    size: *mut u32,
    options: u32,
) -> HANDLE {
    first(modified, out, size, options, true)
}

unsafe fn next(handle: HANDLE, out: *mut u8, size: *mut u32, wide: bool) -> BOOL {
    result(
        ENUMS
            .with_mut(handle as usize, |c| c.next(out, size, wide))
            .unwrap_or(Err(err::ERROR_INVALID_HANDLE)),
    )
}

pub unsafe extern "win64" fn FindNextUrlCacheContainerA(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    next(handle, out, size, false)
}

pub unsafe extern "win64" fn FindNextUrlCacheContainerW(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    next(handle, out, size, true)
}

pub(super) fn close(handle: HANDLE) -> bool {
    ENUMS.remove(handle as usize).is_some()
}

pub unsafe extern "win64" fn GetUrlCacheHeaderData(index: u32, value: *mut u32) -> BOOL {
    if index >= 32 || value.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let word = defer_lock(&CACHE).containers.data[index as usize];
    value.write_unaligned(word);
    TRUE
}

pub unsafe extern "win64" fn SetUrlCacheHeaderData(index: u32, value: u32) -> BOOL {
    if index >= 32 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut cache = defer_lock(&CACHE);
    cache.containers.data[index as usize] = value;
    // A raw header write never authorizes posting to an unchecked HWND.
    if matches!(index as usize, TARGET | MESSAGE | FILTER) {
        cache.containers.notify = None;
    }
    TRUE
}

pub unsafe extern "win64" fn IncrementUrlCacheHeaderData(index: u32, value: *mut u32) -> BOOL {
    if index >= 32 || value.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let mut cache = defer_lock(&CACHE);
    if matches!(index as usize, TARGET | MESSAGE | FILTER) {
        cache.containers.notify = None;
    }
    value.write_unaligned(cache.containers.increment(index as usize));
    TRUE
}

pub(in crate::misc::wininet) fn cookie_changed() {
    defer_lock(&CACHE).containers.increment(COOKIE_VERSION);
}

pub unsafe extern "win64" fn RegisterUrlCacheNotification(
    hwnd: HWND,
    message: u32,
    group: i64,
    events: u32,
    reserved: u32,
) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let notification = if hwnd.is_null() {
        None
    } else {
        if !(0x400..=0xffff).contains(&message) || events == 0 {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        if events & !(ADD | DELETE | UPDATE | STICKY | UNSTICKY) != 0 {
            return fail(err::ERROR_NOT_SUPPORTED);
        }
        if IsWindow(hwnd) == FALSE {
            return fail(err::ERROR_INVALID_WINDOW_HANDLE);
        }
        Some(Notice {
            hwnd: hwnd as usize,
            message,
            group,
            events,
        })
    };
    let mut cache = defer_lock(&CACHE);
    if notification.is_some() && group != 0 && !cache.groups.contains_key(&group) {
        return fail(err::ERROR_FILE_NOT_FOUND);
    }
    let reg = &mut cache.containers;
    reg.notify = notification;
    reg.data[TARGET] = notification.map_or(0, |n| n.hwnd as u32);
    reg.data[MESSAGE] = notification.map_or(0, |n| n.message);
    reg.data[FILTER] = notification.map_or(0, |n| n.events);
    TRUE
}

fn post(notice: Option<Notice>) {
    if let Some(event) = notice {
        let saved = crate::teb::last_error();
        // Only scalar notification fields escape the cache lock.
        unsafe {
            PostMessageW(
                event.hwnd as HWND,
                event.message,
                event.events as usize,
                event.group as isize,
            );
        }
        crate::teb::set_last_error(saved);
    }
}

pub(super) fn commit(key: String, entry: Entry, name: Option<String>) -> Result<(), u32> {
    let mut cache = defer_lock(&CACHE);
    let old = cache.entries.get(key.as_str());
    let groups = old.map(|e| e.groups.clone());
    let event = if old.is_some() { UPDATE } else { ADD };
    cache.commit(key, entry, name)?;
    let notice = cache.containers.notice(event, groups.as_deref());
    drop(cache);
    post(notice);
    Ok(())
}

pub(super) fn remove(key: &str) -> Result<(), u32> {
    let mut cache = defer_lock(&CACHE);
    let groups = cache.entries.get(key).map(|e| e.groups.clone());
    cache.delete(key)?;
    let notice = cache.containers.notice(DELETE, groups.as_deref());
    drop(cache);
    post(notice);
    Ok(())
}

pub(super) fn updated(groups: &BTreeSet<i64>, old: u32, new: u32) {
    let changed = if (old ^ new) & STICKY_CACHE_ENTRY == 0 {
        0
    } else if new & STICKY_CACHE_ENTRY != 0 {
        STICKY
    } else {
        UNSTICKY
    };
    let notice = defer_lock(&CACHE)
        .containers
        .notice(UPDATE | changed, Some(groups));
    post(notice);
}

fn load() -> Result<(), u32> {
    // There is no host index to import. Resolve all three virtual folders
    // and retry deferred deletions for files already owned by this process.
    for kind in [
        NORMAL_CACHE_ENTRY,
        COOKIE_CACHE_ENTRY,
        URLHISTORY_CACHE_ENTRY,
    ] {
        directory(config::folder(kind))?;
    }
    let mut cache = defer_lock(&CACHE);
    for kind in [
        NORMAL_CACHE_ENTRY,
        COOKIE_CACHE_ENTRY,
        URLHISTORY_CACHE_ENTRY,
    ] {
        cache.retry_retired(kind);
    }
    Ok(())
}

pub unsafe extern "win64" fn LoadUrlCacheContent() -> BOOL {
    result(load())
}

pub unsafe extern "win64" fn RunOnceUrlCache(
    _parent: HWND,
    _instance: HANDLE,
    cmd: LPCSTR,
    _show: i32,
) -> u32 {
    if !cmd.is_null() && cmd.read() != 0 {
        return err::ERROR_NOT_SUPPORTED;
    }
    load().err().unwrap_or(0)
}

pub unsafe extern "win64" fn UpdateUrlCacheContentPath(path: LPCSTR) -> BOOL {
    // A path migration would invalidate stamps held by open request files.
    result(
        guest_text(path, false)
            .and_then(|path| default_path(&path))
            .and_then(|_| load()),
    )
}

pub unsafe extern "win64" fn DeleteIE3Cache(
    _parent: HWND,
    _instance: HANDLE,
    cmd: LPCSTR,
    _show: i32,
) -> u32 {
    if !cmd.is_null() && cmd.read() != 0 {
        return err::ERROR_NOT_SUPPORTED;
    }
    // This runtime never creates the legacy IE3 index. In particular the
    // current content cache must not be deleted on this path.
    directory(0x20).err().unwrap_or(err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn DeleteWpadCacheForNetworks(reserved: u32) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Neither DHCP nor DNS discovery writes a WPAD record in the direct provider.
    fail(err::ERROR_NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn custom_prefix_enumerates_entries_and_refuses_deleting_nonempty_container() {
        unsafe {
            let name = "Inventory Ω";
            let wide = strings::to_wide_z(name);
            let prefix = strings::to_wide_z("InventoryTest:");
            let add = || {
                CreateUrlCacheContainerW(
                    wide.as_ptr(),
                    prefix.as_ptr(),
                    null(),
                    1,
                    1,
                    0,
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(add(), TRUE);
            assert_eq!(add(), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(
                defer_lock(&CACHE).check_container("InventoryTest:key", 1024),
                Ok(())
            );
            assert_eq!(
                defer_lock(&CACHE).check_container("InventoryTest:key", 1025),
                Err(112)
            );

            let mut raw = [0x55u8; 512];
            let out = raw.as_mut_ptr().add(1);
            let mut size = 0;
            let mut modified = 0;
            assert!(FindFirstUrlCacheContainerA(&mut modified, out, &mut size, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size, 49);
            assert_eq!(raw, [0x55; 512]);
            let h = FindFirstUrlCacheContainerA(&mut modified, out, &mut size, 0);
            assert!(!h.is_null());
            let info = out.cast::<ContainerInfo>().read_unaligned();
            assert_eq!(info.name, out.add(40));
            assert_eq!(info.prefix, out.add(48));
            assert_eq!(raw[50], 0x55);
            assert!(FindFirstUrlCacheContainerA(&mut modified, out, &mut size, 1).is_null());
            assert_eq!(crate::teb::last_error(), 12051);
            let mut found = false;
            loop {
                size = 0;
                assert_eq!(FindNextUrlCacheContainerW(h, out, &mut size), FALSE);
                if crate::teb::last_error() == err::ERROR_NO_MORE_ITEMS {
                    break;
                }
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert!(size < raw.len() as u32);
                assert_eq!(FindNextUrlCacheContainerW(h, out, &mut size), TRUE);
                let info = out.cast::<ContainerInfo>().read_unaligned();
                if guest_text(info.name, true).unwrap() == name {
                    assert_eq!(guest_text(info.prefix, true).unwrap(), "InventoryTest:");
                    found = true;
                }
            }
            assert!(found);
            assert_eq!(FindCloseUrlCache(h), TRUE);
            assert_eq!(FindNextUrlCacheContainerA(h, out, &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let key = b"InventoryTest:key\0".as_ptr();
            let zero = FILETIME::default();
            assert_eq!(
                CommitUrlCacheEntryA(key, null(), zero, zero, 1, null_mut(), 0, null(), null()),
                TRUE
            );
            size = 511;
            let entry = FindFirstUrlCacheEntryW(prefix.as_ptr(), out, &mut size);
            assert!(!entry.is_null());
            assert_eq!(FindCloseUrlCache(entry), TRUE);
            assert_eq!(DeleteUrlCacheContainerW(wide.as_ptr(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_DIR_NOT_EMPTY);
            assert_eq!(DeleteUrlCacheEntryA(key), TRUE);
            assert_eq!(DeleteUrlCacheContainerW(wide.as_ptr(), 0), TRUE);
        }
    }

    #[test]
    fn header_word_wrap_and_failed_notification_preserve_prior_state() {
        unsafe {
            let mut prior = 0;
            assert_eq!(GetUrlCacheHeaderData(30, &mut prior), TRUE);
            let mut sentinel = [0x55u8; 6];
            let odd = sentinel.as_mut_ptr().add(1).cast();
            assert_eq!(IncrementUrlCacheHeaderData(32, odd), FALSE);
            assert_eq!(sentinel, [0x55; 6]);
            assert_eq!(SetUrlCacheHeaderData(30, u32::MAX), TRUE);
            assert_eq!(IncrementUrlCacheHeaderData(30, odd), TRUE);
            assert_eq!(sentinel, [0x55, 0, 0, 0, 0, 0x55]);
            assert_eq!(SetUrlCacheHeaderData(30, prior), TRUE);
            let mut before = 0;
            let mut after = 0;
            assert_eq!(GetUrlCacheHeaderData(3, &mut before), TRUE);
            assert_eq!(
                RegisterUrlCacheNotification(1usize as HWND, 0x8001, 0, 1, 1),
                FALSE
            );
            assert_eq!(GetUrlCacheHeaderData(3, &mut after), TRUE);
            assert_eq!(before, after);
            assert_eq!(DeleteUrlCacheContainerA(b"cookies\0".as_ptr(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        }
    }
}
