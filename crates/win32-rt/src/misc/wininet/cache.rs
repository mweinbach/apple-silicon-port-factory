//! Process-local URL cache for entries explicitly committed by the guest.
//! This index does not inspect the user's browser profile, populate itself
//! from HTTP traffic or persist between processes.
//!
//! Adapted from Wine 12.0-rc2 dlls/wininet/{urlcache.c,tests/urlcache.c},
//! dlls/wininet/wininet.spec and include/wininet.h.
//! Copyright 2001, 2002 CodeWeavers (Eric Kohl and Aric Stewart),
//! 2003-2008 Robert Shearman, 2000 Ulrich Czekalla.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::cache_files::{CacheFile, OpenFile};
use super::{fail, guest_text, InternetCrackUrlW, URL_COMPONENTSW};
use crate::handles::HandleTable;
use crate::kernel32::time::{DosDateTimeToFileTime, FileTimeToDosDateTime};
use crate::misc::normaliz::{IdnToAscii, IdnToUnicode};
use crate::strings;
use crate::thread::defer_lock;
use crate::types::{
    err, now_filetime, BOOL, FALSE, FILETIME, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ops::Bound::{Excluded, Unbounded};
use std::ptr::{addr_of, null_mut};
use std::sync::{Arc, Mutex};

#[path = "cache_config.rs"]
mod config;
pub use config::{
    FreeUrlCacheSpaceA, FreeUrlCacheSpaceW, GetUrlCacheConfigInfoA, GetUrlCacheConfigInfoW,
    SetUrlCacheConfigInfoA, SetUrlCacheConfigInfoW,
};

#[path = "cache_groups.rs"]
mod groups;
pub use groups::{
    CreateUrlCacheGroup, DeleteUrlCacheGroup, FindFirstUrlCacheGroup, FindNextUrlCacheGroup,
    GetUrlCacheGroupAttributeA, GetUrlCacheGroupAttributeW, SetUrlCacheEntryGroupA,
    SetUrlCacheEntryGroupW, SetUrlCacheGroupAttributeA, SetUrlCacheGroupAttributeW,
};

#[path = "cache_containers.rs"]
pub(super) mod containers;

#[path = "cache_request.rs"]
mod request;
pub(in crate::misc) use request::{cache_snapshot, cached_response, CachedResponse, RequestFile};
pub use request::{InternetLockRequestFile, InternetUnlockRequestFile};

const NORMAL_CACHE_ENTRY: u32 = 0x1;
const STICKY_CACHE_ENTRY: u32 = 0x4;
const COOKIE_CACHE_ENTRY: u32 = 0x0010_0000;
const URLHISTORY_CACHE_ENTRY: u32 = 0x0020_0000;
const PENDING_DELETE_CACHE_ENTRY: u32 = 0x0040_0000;
const INSTALLED_CACHE_ENTRY: u32 = 0x1000_0000;
const GET_INSTALLED_ENTRY: u32 = 0x200;
const ERROR_INTERNET_INVALID_URL: u32 = 12005;
const CACHE_ENTRY_ATTRIBUTE_FC: u32 = 0x4;
const CACHE_ENTRY_HITRATE_FC: u32 = 0x10;
const CACHE_ENTRY_MODTIME_FC: u32 = 0x40;
const CACHE_ENTRY_EXPTIME_FC: u32 = 0x80;
const CACHE_ENTRY_ACCTIME_FC: u32 = 0x100;
const CACHE_ENTRY_SYNCTIME_FC: u32 = 0x200;
const CACHE_ENTRY_EXEMPT_DELTA_FC: u32 = 0x800;
const UPDATE_MASK: u32 = CACHE_ENTRY_ATTRIBUTE_FC
    | CACHE_ENTRY_HITRATE_FC
    | CACHE_ENTRY_MODTIME_FC
    | CACHE_ENTRY_EXPTIME_FC
    | CACHE_ENTRY_ACCTIME_FC
    | CACHE_ENTRY_SYNCTIME_FC
    | CACHE_ENTRY_EXEMPT_DELTA_FC;

// Win64 INTERNET_CACHE_ENTRY_INFOA/W have the same layout. FILETIME is
// aligned to 4 bytes even between pointers. Explicit padding keeps all
// bytes initialized when copying the structure into guest memory.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Info {
    size: u32,
    pad0: u32,
    url: *mut u8,
    file: *mut u8,
    kind: u32,
    uses: u32,
    hits: u32,
    size_low: u32,
    size_high: u32,
    modified: FILETIME,
    expires: FILETIME,
    accessed: FILETIME,
    synced: FILETIME,
    pad1: u32,
    header: *mut u8,
    header_size: u32,
    pad2: u32,
    extension: *mut u8,
    exempt_delta: u32,
    pad3: u32,
}

const _: () = {
    assert!(size_of::<Info>() == 112);
    assert!(offset_of!(Info, modified) == 44);
    assert!(offset_of!(Info, header) == 80);
    assert!(offset_of!(Info, extension) == 96);
    assert!(offset_of!(Info, exempt_delta) == 104);
};

#[derive(Clone)]
struct Entry {
    groups: Arc<BTreeSet<i64>>,
    file: Option<CacheFile>,
    file_uses: u32,
    stream_uses: u32,
    pending_delete: bool,
    kind: u32,
    hits: u32,
    modified: FILETIME,
    expires: FILETIME,
    accessed: FILETIME,
    synced: FILETIME,
    header: Arc<[u8]>,
    embedded_header_size: u32,
    extension: Arc<str>,
    exempt_delta: u32,
}

enum Owner {
    Guest,
    Writing,
    Finished,
}

struct Reservation {
    key: String,
    file: CacheFile,
    owner: Owner,
}

impl Reservation {
    fn storage(&self) -> usize {
        size_of::<Self>() + self.key.len() + self.file.name.len()
    }
}

// Wine's leaked-entry list retains files held by external readers after
// the corresponding URL disappears from the index. Keep only the verified
// file identity, size class and last removal error, within the same budget.
struct RetiredFile {
    file: CacheFile,
    container: u32,
    sticky: bool,
    error: u32,
}

// Delete and cancellation release their original record before charging
// the deferred file. A replacement reserves this cost separately.
const _: () = assert!(size_of::<RetiredFile>() <= size_of::<Reservation>());
const _: () = assert!(size_of::<RetiredFile>() <= size_of::<Entry>());

impl RetiredFile {
    fn cost(file: &CacheFile) -> usize {
        size_of::<Self>() + file.name.len()
    }
}

struct Cache {
    content_limit: u64,
    containers: containers::Registry,
    retired: Vec<RetiredFile>,
    groups: BTreeMap<i64, groups::Group>,
    reservations: BTreeMap<Arc<str>, Reservation>,
    entries: BTreeMap<Arc<str>, Entry>,
    bytes: usize,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    content_limit: config::DEFAULT_LIMIT,
    containers: containers::Registry::new(),
    retired: Vec::new(),
    groups: BTreeMap::new(),
    reservations: BTreeMap::new(),
    entries: BTreeMap::new(),
    bytes: 0,
});
// This is a runtime limit on guest-provided metadata, not a Windows disk quota.
const MAX_INDEX_BYTES: usize = 32 * 1024 * 1024;

impl Entry {
    fn storage(&self, key: &str) -> usize {
        size_of::<Self>()
            + self.groups.len() * groups::MEMBER_COST
            + key.len()
            + self.header.len()
            + self.extension.len()
            + self.file.as_ref().map_or(0, |f| f.name.len())
    }

    fn file_size(&self) -> u64 {
        self.file.as_ref().map_or(0, CacheFile::size)
    }

    fn uses(&self) -> u32 {
        self.file_uses + self.stream_uses
    }
}

impl Cache {
    fn retire(&mut self, file: CacheFile, container: u32, sticky: bool) {
        if let Err(error) = file.retire() {
            self.bytes += RetiredFile::cost(&file);
            self.retired.push(RetiredFile {
                file,
                container,
                sticky,
                error,
            });
        }
    }

    fn retry_retired(&mut self, kind: u32) {
        let mut freed = 0;
        self.retired.retain_mut(|pending| {
            if pending.container != kind {
                return true;
            }
            if let Err(error) = pending.file.retire() {
                pending.error = error;
                return true;
            }
            freed += RetiredFile::cost(&pending.file);
            false
        });
        self.bytes -= freed;
    }

    fn reserve(&mut self, key: String, file: CacheFile) -> Result<(), u32> {
        let reservation = Reservation {
            key,
            file,
            owner: Owner::Guest,
        };
        if self.bytes + reservation.storage() > MAX_INDEX_BYTES {
            self.retry_retired(container(&reservation.key));
        }
        let Some(total) = self
            .bytes
            .checked_add(reservation.storage())
            .filter(|&n| n <= MAX_INDEX_BYTES)
        else {
            // No name escaped to the guest. Release the new empty file.
            let _ = reservation.file.retire();
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        };
        self.reservations
            .insert(reservation.file.name.clone(), reservation);
        self.bytes = total;
        Ok(())
    }

    fn commit(&mut self, key: String, mut entry: Entry, name: Option<String>) -> Result<(), u32> {
        let mut used = self.bytes;
        let previous = self.entries.get(key.as_str());
        if let Some(old) = previous {
            if old.uses() != 0 {
                return Err(err::ERROR_SHARING_VIOLATION);
            }
            used -= old.storage(&key);
            entry.groups = old.groups.clone();
            entry.hits = old.hits.wrapping_add(1);
            entry.exempt_delta = old.exempt_delta;
        }
        if entry.kind & STICKY_CACHE_ENTRY != 0 && entry.exempt_delta == 0 {
            entry.exempt_delta = 86400;
        }
        // Do not open an arbitrary caller-supplied filename. A commit must
        // name a reservation made for this URL or its existing backing file.
        if let Some(name) = &name {
            let file = if let Some(reservation) = self.reservations.get(name.as_str()) {
                if reservation.key != key {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                used -= reservation.storage();
                match reservation.owner {
                    Owner::Guest => reservation.file.committed()?,
                    Owner::Writing => return Err(err::ERROR_SHARING_VIOLATION),
                    Owner::Finished => {
                        reservation.file.verify()?;
                        reservation.file.clone()
                    }
                }
            } else {
                previous
                    .and_then(|old| old.file.as_ref())
                    .filter(|f| f.name.as_ref() == name)
                    .ok_or(err::ERROR_INVALID_PARAMETER)?
                    .committed()?
            };
            entry.file = Some(file);
            if u64::from(entry.embedded_header_size) > entry.file_size() {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
        }
        let total = used
            .checked_add(entry.storage(&key))
            .filter(|&n| n <= MAX_INDEX_BYTES)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        if let Some(file) = previous.and_then(|old| old.file.as_ref()) {
            // A displaced file may be busy. Reserve enough index memory to
            // retry its deletion before changing any quota or membership.
            if name.as_deref() != Some(file.name.as_ref())
                && total + RetiredFile::cost(file) > MAX_INDEX_BYTES
            {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
        }
        let old_size = previous.map_or(0, Entry::file_size);
        self.check_container(&key, entry.file_size())?;
        groups::resize(&mut self.groups, &entry.groups, old_size, entry.file_size())?;
        if let Some(name) = &name {
            self.reservations.remove(name.as_str());
        }
        let kind = container(&key);
        let old = self.entries.insert(key.into(), entry);
        self.bytes = total;
        if let Some(Entry {
            file: Some(file),
            kind: flags,
            ..
        }) = old
        {
            if name.as_deref() != Some(file.name.as_ref()) {
                self.retire(file, kind, flags & STICKY_CACHE_ENTRY != 0);
            }
        }
        Ok(())
    }

    fn delete(&mut self, key: &str) -> Result<(), u32> {
        let entry = self.entries.get_mut(key).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        if entry.uses() != 0 {
            entry.pending_delete = true;
            return Err(err::ERROR_SHARING_VIOLATION);
        }
        groups::resize(&mut self.groups, &entry.groups, entry.file_size(), 0)?;
        let entry = self.entries.remove(key).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        self.bytes -= entry.storage(key);
        if let Some(file) = entry.file {
            self.retire(file, container(key), entry.kind & STICKY_CACHE_ENTRY != 0);
        }
        Ok(())
    }

    fn unlock(&mut self, key: &str, stream: bool) -> Result<(), u32> {
        let entry = self.entries.get_mut(key).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let counter = if stream {
            &mut entry.stream_uses
        } else {
            &mut entry.file_uses
        };
        *counter = counter.checked_sub(1).ok_or(err::ERROR_INVALID_HANDLE)?;
        if entry.uses() == 0 && entry.pending_delete {
            self.delete(key)?;
        }
        Ok(())
    }
}

fn container(key: &str) -> u32 {
    if key.starts_with("Visited:") {
        URLHISTORY_CACHE_ENTRY
    } else if key.starts_with("Cookie:") {
        COOKIE_CACHE_ENTRY
    } else {
        NORMAL_CACHE_ENTRY
    }
}

fn result(status: Result<(), u32>) -> BOOL {
    match status {
        Ok(()) => TRUE,
        Err(error) => fail(error),
    }
}

// Cache URLs are compared byte-for-byte. Only the HTTP(S) host goes
// through IDNA when the Unicode exports cross the UTF-8 cache boundary.
fn convert_host(url: &str, to_ascii: bool) -> Result<String, u32> {
    if !url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) {
        return Ok(url.to_owned());
    }
    let original = strings::to_wide_z(url);
    let mut parts: URL_COMPONENTSW = unsafe { std::mem::zeroed() };
    parts.dw_struct_size = size_of::<URL_COMPONENTSW>() as u32;
    parts.dw_host_name_length = 1;
    let saved_error = crate::teb::last_error();
    if unsafe { InternetCrackUrlW(original.as_ptr(), 0, 0, &mut parts) } == FALSE
        || parts.dw_host_name_length == 0
    {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    let convert = if to_ascii { IdnToAscii } else { IdnToUnicode };
    // Pointer-return mode must refer to a complete UTF-16 range inside
    // the original buffer. Rebuild the source pointer from that slice.
    let offset = (parts.lpsz_host_name as usize)
        .checked_sub(original.as_ptr() as usize)
        .filter(|n| n.is_multiple_of(size_of::<u16>()))
        .ok_or(ERROR_INTERNET_INVALID_URL)?;
    let begin = offset / size_of::<u16>();
    let end = begin
        .checked_add(parts.dw_host_name_length as usize)
        .filter(|&n| n < original.len())
        .ok_or(ERROR_INTERNET_INVALID_URL)?;
    let host = original[begin..end].as_ptr();
    let count = i32::try_from(parts.dw_host_name_length).map_err(|_| ERROR_INTERNET_INVALID_URL)?;
    let needed = unsafe { convert(0, host, count, null_mut(), 0) };
    if needed <= 0 {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    let mut output = vec![0u16; needed as usize];
    if unsafe { convert(0, host, count, output.as_mut_ptr(), needed) } != needed {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    crate::teb::set_last_error(saved_error);
    let mut converted = original[..begin].to_vec();
    converted.extend_from_slice(&output);
    converted.extend_from_slice(&original[end..original.len() - 1]);
    String::from_utf16(&converted).map_err(|_| ERROR_INTERNET_INVALID_URL)
}

unsafe fn key(url: *const u8, wide: bool) -> Result<String, u32> {
    let text = guest_text(url, wide)?;
    if wide {
        convert_host(&text, true)
    } else {
        Ok(text)
    }
}

// Wine stores expiry and last-sync in DOS date/time form and gives zero a
// separate no-expiry interpretation. The remaining FILETIMEs are exact.
fn dos_time(time: FILETIME) -> Result<FILETIME, u32> {
    if time.to_u64() == 0 {
        return Ok(time);
    }
    let (mut date, mut packed) = (0, 0);
    let mut result = FILETIME::default();
    unsafe {
        if FileTimeToDosDateTime(&time, &mut date, &mut packed) == FALSE
            || DosDateTimeToFileTime(date, packed, &mut result) == FALSE
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
    }
    Ok(result)
}

unsafe fn commit(
    url: *const u8,
    file: *const u8,
    expires: FILETIME,
    modified: FILETIME,
    kind: u32,
    header: *const u8,
    header_size: u32,
    extension: *const u8,
    original: *const u8,
    wide: bool,
) -> Result<(), u32> {
    if url.is_null()
        || (file.is_null() && kind & STICKY_CACHE_ENTRY != 0)
        || (file.is_null() && header.is_null() && header_size != 0)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !original.is_null() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let key = key(url, wide)?;
    // CommitUrlCacheEntry permits a size without a separate header
    // buffer when the application keeps the header in its file. Retain
    // the opaque count without treating file data as HTTP response headers.
    let embedded_header_size = if header.is_null() { header_size } else { 0 };
    let header: Arc<[u8]> = if header.is_null() {
        Arc::from([])
    } else if header_size as usize > strings::DEFAULT_MAX_STR_LEN {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    } else if wide {
        // Wine accepts NUL-terminated W text with a zero size. Otherwise
        // cchHeaderInfo counts the entire buffer in WCHARs, even for
        // extended attributes containing embedded NULs. Truncating here
        // could also make malformed HTTP metadata appear complete.
        let value = if header_size == 0 {
            guest_text(header, true)?
        } else {
            let units = strings::read_wide_slice(header.cast(), header_size as usize);
            String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER)?
        };
        value.into_bytes().into()
    } else {
        std::slice::from_raw_parts(header, header_size as usize).into()
    };
    let extension = if extension.is_null() {
        String::new()
    } else {
        guest_text(extension, wide)?
    };
    let accessed = FILETIME::from_u64(now_filetime());
    let name = (!file.is_null())
        .then(|| guest_text(file, wide))
        .transpose()?;
    let entry = Entry {
        groups: Arc::default(),
        file: None,
        file_uses: 0,
        stream_uses: 0,
        pending_delete: false,
        kind: kind | container(&key),
        hits: 1,
        modified,
        expires: dos_time(expires)?,
        accessed,
        synced: dos_time(accessed)?,
        header,
        embedded_header_size,
        extension: extension.into(),
        exempt_delta: 0,
    };
    containers::commit(key, entry, name)
}

// FILETIME consists of two DWORDs passed together in a single integer
// register on Win64 and AAPCS64. The ninth argument is one pointer slot.
pub unsafe extern "win64" fn CommitUrlCacheEntryA(
    url: LPCSTR,
    file: LPCSTR,
    expires: FILETIME,
    modified: FILETIME,
    kind: u32,
    header: *mut u8,
    header_size: u32,
    extension: LPCSTR,
    original: LPCSTR,
) -> BOOL {
    result(commit(
        url,
        file,
        expires,
        modified,
        kind,
        header,
        header_size,
        extension,
        original,
        false,
    ))
}

pub unsafe extern "win64" fn CommitUrlCacheEntryW(
    url: LPCWSTR,
    file: LPCWSTR,
    expires: FILETIME,
    modified: FILETIME,
    kind: u32,
    header: LPWSTR,
    header_size: u32,
    extension: LPCWSTR,
    original: LPCWSTR,
) -> BOOL {
    result(commit(
        url.cast(),
        file.cast(),
        expires,
        modified,
        kind,
        header.cast(),
        header_size,
        extension.cast(),
        original.cast(),
        true,
    ))
}

fn append(bytes: &mut Vec<u8>, data: &[u8], wide: bool, terminated: bool) -> (usize, usize) {
    let offset = bytes.len();
    if wide {
        bytes.extend(
            String::from_utf8_lossy(data)
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
    } else {
        bytes.extend_from_slice(data);
    }
    // MS Learn INTERNET_CACHE_ENTRY_INFOW specifies TCHARs. Wine's
    // UTF-8 byte count can overrun the returned wide header for Unicode.
    let width = if wide { 2 } else { 1 };
    let length = (bytes.len() - offset) / width;
    if terminated {
        bytes.resize(bytes.len() + width, 0);
    }
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    (offset, length)
}

unsafe fn copy_entry(
    key: &str,
    entry: &Entry,
    out: *mut u8,
    size: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if size.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let source = if wide {
        convert_host(key, false)?
    } else {
        key.to_owned()
    };
    let mut bytes = vec![0u8; size_of::<Info>()];
    let (url, _) = append(&mut bytes, source.as_bytes(), wide, true);
    let file = entry
        .file
        .as_ref()
        .map(|f| append(&mut bytes, f.name.as_bytes(), wide, true).0);
    let file_size = entry.file_size();
    let header = (!entry.header.is_empty()).then(|| append(&mut bytes, &entry.header, wide, false));
    let extension = (!entry.extension.is_empty())
        .then(|| append(&mut bytes, entry.extension.as_bytes(), wide, true).0);
    let needed = u32::try_from(bytes.len()).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    if out.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let info = Info {
        size: size_of::<Info>() as u32,
        url: out.add(url),
        file: file.map_or(null_mut(), |offset| out.add(offset)),
        kind: entry.kind
            | if entry.pending_delete {
                PENDING_DELETE_CACHE_ENTRY
            } else {
                0
            },
        uses: entry.uses(),
        size_low: file_size as u32,
        size_high: (file_size >> 32) as u32,
        hits: entry.hits,
        modified: entry.modified,
        expires: entry.expires,
        accessed: entry.accessed,
        synced: entry.synced,
        header: header.map_or(null_mut(), |(offset, _)| out.add(offset)),
        header_size: header.map_or(entry.embedded_header_size, |(_, length)| length as u32),
        extension: extension.map_or(null_mut(), |offset| out.add(offset)),
        exempt_delta: entry.exempt_delta,
        ..Info::default()
    };
    bytes.as_mut_ptr().cast::<Info>().write_unaligned(info);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    size.write_unaligned(needed);
    Ok(())
}

unsafe fn get_info(
    url: *const u8,
    out: *mut u8,
    size: *mut u32,
    reserved: bool,
    flags: u32,
    wide: bool,
) -> Result<(), u32> {
    if reserved || (size.is_null() && !out.is_null()) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !GET_INSTALLED_ENTRY != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let key = key(url, wide)?;
    let entry = defer_lock(&CACHE)
        .entries
        .get(key.as_str())
        .cloned()
        .ok_or(err::ERROR_FILE_NOT_FOUND)?;
    // The A export filters installed entries. The W export ignores that flag.
    if !wide && flags & GET_INSTALLED_ENTRY != 0 && entry.kind & INSTALLED_CACHE_ENTRY == 0 {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if size.is_null() {
        return Ok(());
    } // existence query
    copy_entry(&key, &entry, out, size, wide)
}

pub unsafe extern "win64" fn GetUrlCacheEntryInfoExA(
    url: LPCSTR,
    out: *mut u8,
    size: *mut u32,
    text: LPSTR,
    length: *mut u32,
    reserved: *mut c_void,
    flags: u32,
) -> BOOL {
    result(get_info(
        url,
        out,
        size,
        !text.is_null() || !length.is_null() || !reserved.is_null(),
        flags,
        false,
    ))
}

pub unsafe extern "win64" fn GetUrlCacheEntryInfoExW(
    url: LPCWSTR,
    out: *mut u8,
    size: *mut u32,
    text: LPWSTR,
    length: *mut u32,
    reserved: *mut c_void,
    flags: u32,
) -> BOOL {
    result(get_info(
        url.cast(),
        out,
        size,
        !text.is_null() || !length.is_null() || !reserved.is_null(),
        flags,
        true,
    ))
}

pub unsafe extern "win64" fn GetUrlCacheEntryInfoA(
    url: LPCSTR,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    result(get_info(url, out, size, false, 0, false))
}

pub unsafe extern "win64" fn GetUrlCacheEntryInfoW(
    url: LPCWSTR,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    result(get_info(url.cast(), out, size, false, 0, true))
}

unsafe fn update(url: *const u8, info: *const Info, fields: u32, wide: bool) -> Result<(), u32> {
    if info.is_null() || fields == 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if fields & !UPDATE_MASK != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let key = key(url, wide)?;
    let mut cache = defer_lock(&CACHE);
    let old = cache
        .entries
        .get_mut(key.as_str())
        .ok_or(err::ERROR_FILE_NOT_FOUND)?;
    // Read only the fields selected by the caller. Stage all conversions
    // before changing the live entry so an invalid date is non-mutating.
    let mut new = old.clone();
    // Wine accepts zero-initialized input records. Honor an explicit
    // dwStructSize before even forming a pointer to a selected field.
    let size = info.cast::<u32>().read_unaligned() as usize;
    macro_rules! field {
        ($member:ident) => {{
            let end = offset_of!(Info, $member) + std::mem::size_of_val(&new.$member);
            if size != 0 && size < end {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            addr_of!((*info).$member).read_unaligned()
        }};
    }
    if fields & CACHE_ENTRY_ATTRIBUTE_FC != 0 {
        new.kind = field!(kind);
    }
    if fields & CACHE_ENTRY_HITRATE_FC != 0 {
        new.hits = field!(hits);
    }
    if fields & CACHE_ENTRY_MODTIME_FC != 0 {
        new.modified = field!(modified);
    }
    if fields & CACHE_ENTRY_EXPTIME_FC != 0 {
        new.expires = dos_time(field!(expires))?;
    }
    if fields & CACHE_ENTRY_ACCTIME_FC != 0 {
        new.accessed = field!(accessed);
    }
    if fields & CACHE_ENTRY_SYNCTIME_FC != 0 {
        new.synced = dos_time(field!(synced))?;
    }
    if fields & CACHE_ENTRY_EXEMPT_DELTA_FC != 0 {
        new.exempt_delta = field!(exempt_delta);
    }
    let old_kind = old.kind;
    let new_kind = new.kind;
    let groups = new.groups.clone();
    *old = new;
    drop(cache);
    containers::updated(&groups, old_kind, new_kind);
    Ok(())
}

pub unsafe extern "win64" fn SetUrlCacheEntryInfoA(
    url: LPCSTR,
    info: *const u8,
    fields: u32,
) -> BOOL {
    result(update(url, info.cast(), fields, false))
}

pub unsafe extern "win64" fn SetUrlCacheEntryInfoW(
    url: LPCWSTR,
    info: *const u8,
    fields: u32,
) -> BOOL {
    result(update(url.cast(), info.cast(), fields, true))
}

unsafe fn expired(key: &str, modified: *mut FILETIME) -> BOOL {
    if modified.is_null() {
        return TRUE;
    }
    if let Some(entry) = defer_lock(&CACHE).entries.get(key) {
        modified.write_unaligned(entry.modified);
        let date = entry.expires.to_u64();
        return (date != 0 && date < now_filetime()) as BOOL;
    }
    modified.write_unaligned(FILETIME::default());
    TRUE
}

// Wine's test_IsUrlCacheEntryExpiredA also checks that unknown flags do not
// change this predicate. A missing entry counts as expired, date unknown.
pub unsafe extern "win64" fn IsUrlCacheEntryExpiredA(
    url: LPCSTR,
    _flags: u32,
    modified: *mut FILETIME,
) -> BOOL {
    match key(url, false) {
        Ok(k) => expired(&k, modified),
        Err(_) => TRUE,
    }
}

pub unsafe extern "win64" fn IsUrlCacheEntryExpiredW(
    url: LPCWSTR,
    _flags: u32,
    modified: *mut FILETIME,
) -> BOOL {
    match key(url.cast(), true) {
        Ok(k) => expired(&k, modified),
        Err(code) => fail(code),
    }
}

pub unsafe extern "win64" fn DeleteUrlCacheEntryA(url: LPCSTR) -> BOOL {
    result(key(url, false).and_then(|k| containers::remove(&k)))
}

pub unsafe extern "win64" fn DeleteUrlCacheEntryW(url: LPCWSTR) -> BOOL {
    result(key(url.cast(), true).and_then(|k| containers::remove(&k)))
}

// The URLMON writer owns its path while it delivers progress callbacks.
// Keep no cache locks across guest calls. Only a stamp observed through
// the checked descriptor after a write may replace the empty reservation.
pub(in crate::misc) struct CacheWriter {
    file: CacheFile,
    handle: HANDLE,
}

impl CacheWriter {
    pub(in crate::misc) fn valid(&self) -> bool {
        self.file.matches_handle(self.handle)
    }

    pub(in crate::misc) fn record(&mut self, total: u64) -> bool {
        self.file.record_write(self.handle, total)
    }
}

impl Drop for CacheWriter {
    fn drop(&mut self) {
        let mut cache = defer_lock(&CACHE);
        if let Some(reservation) = cache.reservations.get_mut(&self.file.name) {
            reservation.file = self.file.clone();
            reservation.owner = Owner::Finished;
        }
    }
}

pub(in crate::misc) fn begin_cache_write(name: &str, handle: HANDLE) -> Option<CacheWriter> {
    let mut cache = defer_lock(&CACHE);
    let reservation = cache.reservations.get_mut(name)?;
    if !matches!(reservation.owner, Owner::Guest) || !reservation.file.matches_handle(handle) {
        return None;
    }
    reservation.owner = Owner::Writing;
    Some(CacheWriter {
        file: reservation.file.clone(),
        handle,
    })
}

// An aborted operation can only remove the last verified file. A completed
// commit consumed its reservation, so this is harmless after success.
pub(in crate::misc) fn cancel_cache_reservation(name: &str) {
    let mut cache = defer_lock(&CACHE);
    if cache
        .reservations
        .get(name)
        .is_some_and(|r| matches!(r.owner, Owner::Writing))
    {
        return;
    }
    if let Some(reservation) = cache.reservations.remove(name) {
        cache.bytes -= reservation.storage();
        cache.retire(reservation.file, container(&reservation.key), false);
    }
}

unsafe fn create(
    url: *const u8,
    extension: *const u8,
    out: *mut u8,
    reserved: u32,
    wide: bool,
) -> Result<(), u32> {
    if out.is_null() || reserved != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let key = key(url, wide)?;
    let extension = if extension.is_null() {
        String::new()
    } else {
        guest_text(extension, wide)?
    };
    let csidl = config::folder(container(&key));
    let file = CacheFile::create(csidl, &extension, wide)?;
    let name = file.name.clone();
    defer_lock(&CACHE).reserve(key, file)?;
    // CacheFile::create checked the MAX_PATH limit in the destination's
    // code units before reserving the name.
    if wide {
        strings::write_wide_z(out.cast(), 260, &name);
    } else {
        strings::write_ansi_z(out, 260, &name);
    }
    Ok(())
}

// Wine treats the expected file size as a hint. Each reservation starts
// empty and CommitUrlCacheEntry records its actual 64-bit file length.
pub unsafe extern "win64" fn CreateUrlCacheEntryA(
    url: LPCSTR,
    _expected: u32,
    extension: LPCSTR,
    out: LPSTR,
    reserved: u32,
) -> BOOL {
    result(create(url, extension, out, reserved, false))
}

pub unsafe extern "win64" fn CreateUrlCacheEntryW(
    url: LPCWSTR,
    _expected: u32,
    extension: LPCWSTR,
    out: LPWSTR,
    reserved: u32,
) -> BOOL {
    result(create(
        url.cast(),
        extension.cast(),
        out.cast(),
        reserved,
        true,
    ))
}

struct Stream {
    key: String,
    file: OpenFile,
    snapshot: CacheFile,
}

static STREAMS: HandleTable<Stream> = HandleTable::new(0x5743_0002, 4);

unsafe fn retrieve(
    url: *const u8,
    out: *mut u8,
    size: *mut u32,
    reserved: u32,
    wide: bool,
    stream: Option<bool>,
) -> Result<Option<Stream>, u32> {
    if reserved != 0 || size.is_null() || (out.is_null() && size.read_unaligned() != 0) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let key = key(url, wide)?;
    let mut cache = defer_lock(&CACHE);
    let entry = cache
        .entries
        .get_mut(key.as_str())
        .ok_or(err::ERROR_FILE_NOT_FOUND)?;
    let file = entry.file.as_ref().ok_or(err::ERROR_INVALID_DATA)?;
    if entry.uses() == u32::MAX {
        return Err(err::ERROR_TOO_MANY_OPEN_FILES);
    }
    let opened = match stream {
        Some(random) => Some((file.open(random)?, file.clone())),
        None => {
            file.verify()?;
            None
        }
    };
    // Report the old counters. Probes and failed copies never acquire a lock.
    copy_entry(&key, entry, out, size, wide)?;
    entry.hits = entry.hits.wrapping_add(1);
    entry.accessed = FILETIME::from_u64(now_filetime());
    if let Some((file, snapshot)) = opened {
        entry.stream_uses += 1;
        cache.containers.read();
        Ok(Some(Stream {
            key,
            file,
            snapshot,
        }))
    } else {
        entry.file_uses += 1;
        cache.containers.read();
        Ok(None)
    }
}

pub unsafe extern "win64" fn RetrieveUrlCacheEntryFileA(
    url: LPCSTR,
    out: *mut u8,
    size: *mut u32,
    reserved: u32,
) -> BOOL {
    result(retrieve(url, out, size, reserved, false, None).map(|_| ()))
}

pub unsafe extern "win64" fn RetrieveUrlCacheEntryFileW(
    url: LPCWSTR,
    out: *mut u8,
    size: *mut u32,
    reserved: u32,
) -> BOOL {
    result(retrieve(url.cast(), out, size, reserved, true, None).map(|_| ()))
}

unsafe fn unlock_file(url: *const u8, reserved: u32, wide: bool) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result(key(url, wide).and_then(|k| defer_lock(&CACHE).unlock(&k, false)))
}

pub unsafe extern "win64" fn UnlockUrlCacheEntryFileA(url: LPCSTR, reserved: u32) -> BOOL {
    unlock_file(url, reserved, false)
}

pub unsafe extern "win64" fn UnlockUrlCacheEntryFileW(url: LPCWSTR, reserved: u32) -> BOOL {
    unlock_file(url.cast(), reserved, true)
}

unsafe fn open_stream(
    url: *const u8,
    out: *mut u8,
    size: *mut u32,
    random: BOOL,
    reserved: u32,
    wide: bool,
) -> HANDLE {
    match retrieve(url, out, size, reserved, wide, Some(random != FALSE)) {
        Ok(Some(stream)) => STREAMS.insert(stream) as HANDLE,
        Ok(None) => null_mut(),
        Err(code) => {
            crate::teb::set_last_error(code);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn RetrieveUrlCacheEntryStreamA(
    url: LPCSTR,
    out: *mut u8,
    size: *mut u32,
    random: BOOL,
    reserved: u32,
) -> HANDLE {
    open_stream(url, out, size, random, reserved, false)
}

pub unsafe extern "win64" fn RetrieveUrlCacheEntryStreamW(
    url: LPCWSTR,
    out: *mut u8,
    size: *mut u32,
    random: BOOL,
    reserved: u32,
) -> HANDLE {
    open_stream(url.cast(), out, size, random, reserved, true)
}

pub unsafe extern "win64" fn ReadUrlCacheEntryStream(
    handle: HANDLE,
    skip: u32,
    out: *mut c_void,
    size: *mut u32,
    reserved: u32,
) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    result(
        STREAMS
            .with(handle as usize, |s| {
                s.snapshot.verify_open(&s.file)?;
                s.file.read(skip, out.cast(), size)
            })
            .unwrap_or(Err(err::ERROR_INVALID_HANDLE)),
    )
}

pub unsafe extern "win64" fn UnlockUrlCacheEntryStream(handle: HANDLE, reserved: u32) -> BOOL {
    if reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Some(stream) = STREAMS.remove(handle as usize) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    drop(stream.file);
    result(defer_lock(&CACHE).unlock(&stream.key, true))
}

struct Cursor {
    extended: Option<Extended>,
    filter: Option<u32>,
    prefix: Option<Arc<str>>,
    last: Option<Arc<str>>,
}

static ENUMS: HandleTable<Cursor> = HandleTable::new(0x5743_0001, 4);

impl Cursor {
    unsafe fn new(pattern: *const u8, wide: bool, extended: Option<Extended>) -> Result<Self, u32> {
        // Wine cache_containers_enum scans all containers for NULL and
        // selects the normal one for an empty legacy search prefix. Accept
        // both Wine's capitalized prefixes and the documented lowercase
        // spellings. A search pattern never changes the stored URL key.
        let mut prefix = None;
        let filter = if pattern.is_null() {
            None
        } else {
            match guest_text(pattern, wide)?.to_ascii_lowercase().as_str() {
                "cookie:" => Some(COOKIE_CACHE_ENTRY),
                "visited:" => Some(URLHISTORY_CACHE_ENTRY),
                "" if extended.is_none() => Some(NORMAL_CACHE_ENTRY),
                other => {
                    prefix = defer_lock(&CACHE).containers.prefix(other);
                    if prefix.is_none() {
                        return Err(if extended.is_some() {
                            err::ERROR_INVALID_PARAMETER
                        } else {
                            err::ERROR_NO_MORE_ITEMS
                        });
                    }
                    None
                }
            }
        };
        Ok(Self { filter, prefix, extended, last: None })
    }

    fn matches(&self, key: &str, entry: &Entry) -> bool {
        self.filter.is_none_or(|f| container(key) == f)
            && self.prefix.as_ref().is_none_or(|p| key.starts_with(p.as_ref()))
            && self.extended.is_none_or(|e| e.matches(entry))
    }

    unsafe fn next(&mut self, out: *mut u8, size: *mut u32, wide: bool) -> Result<(), u32> {
        let (key, entry) = {
            let cache = defer_lock(&CACHE);
            let after = self.last.as_deref().map_or(Unbounded, Excluded);
            cache
                .entries
                .range::<str, _>((after, Unbounded))
                .find(|(key, entry)| self.matches(key, entry))
                .map(|(k, e)| (k.clone(), e.clone()))
                .ok_or(if self.extended.is_some() && self.last.is_none() {
                    err::ERROR_NO_MORE_FILES
                } else {
                    err::ERROR_NO_MORE_ITEMS
                })?
        };
        copy_entry(&key, &entry, out, size, wide)?;
        self.last = Some(key); // a failed size probe never advances the cursor
        Ok(())
    }
}

unsafe fn find_first(
    pattern: *const u8,
    out: *mut u8,
    size: *mut u32,
    wide: bool,
    extended: Option<Extended>,
) -> HANDLE {
    let start = || -> Result<Cursor, u32> {
        let mut cursor = Cursor::new(pattern, wide, extended)?;
        cursor.next(out, size, wide)?;
        Ok(cursor)
    };
    match start() {
        Ok(cursor) => ENUMS.insert(cursor) as HANDLE,
        Err(code) => {
            crate::teb::set_last_error(code);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn FindFirstUrlCacheEntryA(
    pattern: LPCSTR,
    out: *mut u8,
    size: *mut u32,
) -> HANDLE {
    find_first(pattern, out, size, false, None)
}

pub unsafe extern "win64" fn FindFirstUrlCacheEntryW(
    pattern: LPCWSTR,
    out: *mut u8,
    size: *mut u32,
) -> HANDLE {
    find_first(pattern.cast(), out, size, true, None)
}

unsafe fn find_next(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
    wide: bool,
    extended: bool,
) -> BOOL {
    result(
        ENUMS
            .with_mut(handle as usize, |cursor| {
                if cursor.extended.is_some() != extended {
                    return Err(err::ERROR_INVALID_HANDLE);
                }
                cursor.next(out, size, wide)
            })
            .unwrap_or(Err(err::ERROR_INVALID_HANDLE)),
    )
}

pub unsafe extern "win64" fn FindNextUrlCacheEntryA(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    find_next(handle, out, size, false, false)
}

pub unsafe extern "win64" fn FindNextUrlCacheEntryW(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    find_next(handle, out, size, true, false)
}

// FindFirstUrlCacheEntryEx applies a type/property mask and a group ID.
// Zero as a group ID selects ungrouped entries. Reserved pointers cannot
// describe attributes in the current WinINet contract.
const EDITED_CACHE_ENTRY: u32 = 0x8;
const TRACK_OFFLINE_CACHE_ENTRY: u32 = 0x10;
const TRACK_ONLINE_CACHE_ENTRY: u32 = 0x20;
const SPARSE_CACHE_ENTRY: u32 = 0x0001_0000;
const FILTER_MASK: u32 = NORMAL_CACHE_ENTRY
    | COOKIE_CACHE_ENTRY
    | URLHISTORY_CACHE_ENTRY
    | STICKY_CACHE_ENTRY
    | EDITED_CACHE_ENTRY
    | TRACK_OFFLINE_CACHE_ENTRY
    | TRACK_ONLINE_CACHE_ENTRY
    | SPARSE_CACHE_ENTRY;

#[derive(Clone, Copy)]
struct Extended {
    mask: u32,
    group: i64,
}

impl Extended {
    fn matches(&self, entry: &Entry) -> bool {
        let membership = if self.group == 0 {
            entry.groups.is_empty()
        } else {
            entry.groups.contains(&self.group)
        };
        membership && (self.mask == 0 || (entry.kind & self.mask) != 0)
    }
}

unsafe fn find_first_ex(
    pattern: *const u8,
    flags: u32,
    mask: u32,
    group: i64,
    out: *mut u8,
    size: *mut u32,
    reserved: bool,
    wide: bool,
) -> HANDLE {
    if flags != 0 || reserved || size.is_null() || mask & !FILTER_MASK != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    find_first(pattern, out, size, wide, Some(Extended { mask, group }))
}

pub unsafe extern "win64" fn FindFirstUrlCacheEntryExA(
    pattern: LPCSTR,
    flags: u32,
    mask: u32,
    group: i64,
    out: *mut u8,
    size: *mut u32,
    attrs: *mut c_void,
    length: *mut u32,
    reserved: *mut c_void,
) -> HANDLE {
    find_first_ex(
        pattern,
        flags,
        mask,
        group,
        out,
        size,
        !attrs.is_null() || !length.is_null() || !reserved.is_null(),
        false,
    )
}

pub unsafe extern "win64" fn FindFirstUrlCacheEntryExW(
    pattern: LPCWSTR,
    flags: u32,
    mask: u32,
    group: i64,
    out: *mut u8,
    size: *mut u32,
    attrs: *mut c_void,
    length: *mut u32,
    reserved: *mut c_void,
) -> HANDLE {
    find_first_ex(
        pattern.cast(),
        flags,
        mask,
        group,
        out,
        size,
        !attrs.is_null() || !length.is_null() || !reserved.is_null(),
        true,
    )
}

pub unsafe extern "win64" fn FindNextUrlCacheEntryExA(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
    attrs: *mut c_void,
    length: *mut u32,
    reserved: *mut c_void,
) -> BOOL {
    if !attrs.is_null() || !length.is_null() || !reserved.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    find_next(handle, out, size, false, true)
}

pub unsafe extern "win64" fn FindNextUrlCacheEntryExW(
    handle: HANDLE,
    out: *mut u8,
    size: *mut u32,
    attrs: *mut c_void,
    length: *mut u32,
    reserved: *mut c_void,
) -> BOOL {
    if !attrs.is_null() || !length.is_null() || !reserved.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    find_next(handle, out, size, true, true)
}

pub unsafe extern "win64" fn FindCloseUrlCache(handle: HANDLE) -> BOOL {
    if ENUMS.remove(handle as usize).is_some() || groups::close(handle) || containers::close(handle) {
        TRUE
    } else {
        fail(err::ERROR_INVALID_HANDLE)
    }
}

// Winineti.h CACHE_OPERATOR and PerformOperationOverUrlCacheA (#103).
// GROUPID occupies one 64-bit slot. Select a finite snapshot before
// entering guest code: callbacks may delete, add or enumerate entries.
pub(super) unsafe extern "win64" fn perform_cache_operation(
    pattern: LPCSTR,
    flags: u32,
    mask: u32,
    group: i64,
    reserved1: *mut c_void,
    reserved2: *mut u32,
    reserved3: *mut c_void,
    operation: usize,
    data: *mut c_void,
) -> BOOL {
    if flags != 0 || mask & !FILTER_MASK != 0 || !reserved1.is_null()
        || !reserved2.is_null() || !reserved3.is_null() || operation == 0
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let filter = match Cursor::new(pattern, false, Some(Extended { mask, group })) {
        Ok(filter) => filter,
        Err(error) => return fail(error),
    };
    let entries = {
        let cache = defer_lock(&CACHE);
        cache.entries.iter()
            .filter(|(key, entry)| filter.matches(key, entry))
            .map(|(key, entry)| (key.clone(),entry.clone()))
            .collect::<Vec<_>>()
    };
    if entries.is_empty() {
        return fail(err::ERROR_NO_MORE_FILES);
    }
    let mut bytes = Vec::<u8>::new();
    for (key,entry) in entries {
        let mut needed = 0u32;
        if let Err(status) = copy_entry(&key, &entry, null_mut(), &mut needed, false) {
            if status != err::ERROR_INSUFFICIENT_BUFFER {
                return fail(status);
            }
        }
        bytes.clear();
        if bytes.try_reserve(needed as usize).is_err() {
            return fail(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        bytes.resize(needed as usize, 0);
        if let Err(status) = copy_entry(&key,&entry,bytes.as_mut_ptr(),&mut needed,false) {
            return fail(status);
        }
        // Never rely on the callback's potentially changed length to
        // validate or size the next record.
        if crate::call_guest8(operation,bytes.as_mut_ptr() as u64,
            std::ptr::addr_of_mut!(needed) as u64,data as u64,0,0,0,0,0) as u32 == 0
        {
            return FALSE;
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    // Keep the set visible to FindFirst/FindNext stable even under a
    // parallel test runner. Each test deletes every entry it creates.
    pub(super) static INDEX: Mutex<()> = Mutex::new(());

    #[test]
    fn cache_operation_uses_group_filter_and_per_callback_owned_buffers() {
        let _guard = INDEX.lock().unwrap();
        unsafe extern "win64" fn visit(info:*const Info,len:*mut u32,data:*mut u32) -> BOOL {
            let entry = info.read_unaligned();
            if len.read_unaligned() <= entry.size || entry.url.is_null() {
                return FALSE;
            }
            data.write_unaligned(data.read_unaligned()+1);
            len.write_unaligned(u32::MAX);
            DeleteUrlCacheEntryA(entry.url)
        }
        unsafe {
            let first = b"https://cache.invalid/cache-operator-01\0".as_ptr();
            let second = b"https://cache.invalid/cache-operator-02\0".as_ptr();
            insert(first);
            insert(second);
            let group = CreateUrlCacheGroup(0, null_mut());
            assert_ne!(group,0);
            for key in [first,second] {
                assert_eq!(SetUrlCacheEntryGroupA(key, 0, group, null_mut(), 0, null_mut()), TRUE);
            }
            let mut calls = 0u32;
            let data = std::ptr::addr_of_mut!(calls).cast();
            let run = |callback, flags| perform_cache_operation(
                null(), flags, NORMAL_CACHE_ENTRY, group, null_mut(), null_mut(), null_mut(), callback, data,
            );
            let callback = visit as *const () as usize;
            assert_eq!(run(0,0),FALSE);
            assert_eq!(run(callback,1),FALSE);
            assert_eq!(crate::teb::last_error(),err::ERROR_INVALID_PARAMETER);
            assert_eq!(calls,0);
            assert_eq!(run(callback,0),TRUE);
            assert_eq!(calls,2);
            assert_eq!(run(callback,0),FALSE);
            assert_eq!(crate::teb::last_error(),err::ERROR_NO_MORE_FILES);
            assert_eq!(DeleteUrlCacheGroup(group,0,null_mut()),TRUE);
        }
    }

    pub(super) unsafe fn insert(url: LPCSTR) {
        assert_eq!(
            CommitUrlCacheEntryA(
                url,
                null(),
                FILETIME::default(),
                FILETIME::default(),
                NORMAL_CACHE_ENTRY,
                null_mut(),
                0,
                null(),
                null()
            ),
            TRUE
        );
    }

    #[test]
    fn counted_wide_headers_do_not_require_a_terminator_or_split_surrogate_pairs() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let url = strings::to_wide_z("Visited: https://wide-header.invalid/");
            let zero = FILETIME::default();
            let mut bytes = [0x44u8; 32];
            let header = bytes.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(header, 15, "X=🌏adjacent");
            let commit = |n| {
                CommitUrlCacheEntryW(
                    url.as_ptr(),
                    null(),
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    header,
                    n,
                    null(),
                    null(),
                )
            };
            assert_eq!(commit(4), TRUE);
            assert_eq!(commit(3), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(commit(u32::MAX), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            let mut data = [0x33u8; 512];
            let out = data.as_mut_ptr().add(1);
            let mut size = 510;
            assert_eq!(GetUrlCacheEntryInfoW(url.as_ptr(), out, &mut size), TRUE);
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(info.header_size, 4);
            assert_eq!(strings::read_wide_len(info.header.cast(), 4), "X=🌏");
            assert_eq!(info.header.add(8), out.add(size as usize));
            assert_eq!((data[0], data[1 + size as usize]), (0x33, 0x33));
            // Counted attributes are not necessarily strings. Their
            // contents and lengths must survive either retrieval width.
            for (i, unit) in "x\0y\0".encode_utf16().enumerate() {
                header.add(i).write_unaligned(unit);
            }
            assert_eq!(commit(4), TRUE);
            size = 510;
            assert_eq!(GetUrlCacheEntryInfoW(url.as_ptr(), out, &mut size), TRUE);
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(info.header_size, 4);
            assert_eq!(
                strings::read_wide_slice(info.header.cast(), 4),
                [120, 0, 121, 0]
            );
            size = 510;
            assert_eq!(
                GetUrlCacheEntryInfoA(
                    c"Visited: https://wide-header.invalid/".as_ptr().cast(),
                    out,
                    &mut size
                ),
                TRUE
            );
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(info.header_size, 4);
            assert_eq!(std::slice::from_raw_parts(info.header, 4), b"x\0y\0");
            assert_eq!((bytes[0], bytes[31]), (0x44, 0x44));
            assert_eq!(DeleteUrlCacheEntryW(url.as_ptr()), TRUE);
        }
    }

    #[test]
    fn embedded_header_counts_do_not_synthesize_http_metadata() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        unsafe {
            let url = c"https://inline-header.invalid/";
            let source = url.as_ptr().cast();
            let mut name = [0u8; 260];
            assert_eq!(
                CreateUrlCacheEntryA(source, 0, null(), name.as_mut_ptr(), 0),
                TRUE
            );
            let path = fixture.path(&strings::read_ansi_z(name.as_ptr(), 260));
            std::fs::write(&path, b"key=value\nbody").unwrap();
            let zero = FILETIME::default();
            let commit = |size| {
                CommitUrlCacheEntryA(
                    source,
                    name.as_ptr(),
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    size,
                    null(),
                    null(),
                )
            };
            assert_eq!(commit(100), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(commit(10), TRUE);
            let mut data = [0u8; 512];
            let mut size = data.len() as u32;
            assert_eq!(
                GetUrlCacheEntryInfoA(source, data.as_mut_ptr(), &mut size),
                TRUE
            );
            let info = data.as_ptr().cast::<Info>().read_unaligned();
            assert!(info.header.is_null());
            assert_eq!(info.header_size, 10);
            assert_eq!(info.size_low, 14);
            assert!(matches!(cached_response(url.to_str().unwrap()), Err(12152)));
            assert_eq!(DeleteUrlCacheEntryA(source), TRUE);
            assert!(!path.exists());
        }
    }

    #[test]
    fn history_metadata_packs_pointers_and_preserves_counted_bytes() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let url = c"Visited: guest@https://cache.invalid/home";
            let address = url.as_ptr().cast();
            let mut header = *b"A\0B\x81extra";
            let modified = FILETIME::from_u64(0x01da_efef_1234_5678);
            assert_eq!(
                CommitUrlCacheEntryA(
                    address,
                    null(),
                    FILETIME::default(),
                    modified,
                    NORMAL_CACHE_ENTRY,
                    header.as_mut_ptr(),
                    4,
                    c"htm".as_ptr().cast(),
                    null()
                ),
                TRUE
            );
            let mut count = [0xa5u8; 6];
            let size = count.as_mut_ptr().add(1).cast::<u32>();
            size.write_unaligned(99999);
            assert_eq!(GetUrlCacheEntryInfoA(address, null_mut(), size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let base = size_of::<Info>() + url.to_bytes_with_nul().len().next_multiple_of(4);
            let expected = base + 8;
            assert_eq!(size.read_unaligned() as usize, expected);
            let mut storage = vec![0x44u8; expected + 2];
            let out = storage.as_mut_ptr().add(1);
            size.write_unaligned(expected as u32 - 1);
            assert_eq!(GetUrlCacheEntryInfoA(address, out, size), FALSE);
            assert_eq!(size.read_unaligned() as usize, expected);
            assert!(storage.iter().all(|&b| b == 0x44));
            assert_eq!(GetUrlCacheEntryInfoA(address, out, size), TRUE);
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(info.size, 112);
            assert_eq!(info.url, out.add(112));
            assert_eq!(info.header, out.add(base));
            assert_eq!(info.extension, out.add(base + 4));
            assert!(info.file.is_null());
            assert_eq!(info.header_size, 4);
            assert_eq!(std::slice::from_raw_parts(info.header, 4), &header[..4]);
            assert_eq!(strings::read_ansi_z(info.extension, 4), "htm");
            assert_eq!(info.kind, NORMAL_CACHE_ENTRY | URLHISTORY_CACHE_ENTRY);
            assert_eq!((info.hits, info.uses, info.exempt_delta), (1, 0, 0));
            assert_eq!((info.size_low, info.size_high), (0, 0));
            assert_eq!(info.modified.to_u64(), modified.to_u64());
            assert_eq!(info.expires.to_u64(), 0);
            assert_eq!((count[0], count[5]), (0xa5, 0xa5));
            assert_eq!((storage[0], storage[expected + 1]), (0x44, 0x44));

            let mut update = info;
            update.hits = 42;
            update.exempt_delta = 19;
            out.cast::<Info>().write_unaligned(update);
            assert_eq!(
                SetUrlCacheEntryInfoA(
                    address,
                    out,
                    CACHE_ENTRY_HITRATE_FC | CACHE_ENTRY_EXEMPT_DELTA_FC
                ),
                TRUE
            );
            insert(address);
            assert_eq!(GetUrlCacheEntryInfoA(address, out, size), TRUE);
            let updated = out.cast::<Info>().read_unaligned();
            assert_eq!((updated.hits, updated.exempt_delta), (43, 19));
            assert_eq!(updated.modified.to_u64(), 0);
            assert!(updated.header.is_null() && updated.extension.is_null());
            assert_eq!(DeleteUrlCacheEntryA(address), TRUE);
            assert_eq!(DeleteUrlCacheEntryA(address), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn unicode_cache_keys_encode_only_the_host_and_installed_filter_is_ansi_only() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let ansi = c"https://xn--bcher-kva.invalid/über?q=π".as_ptr().cast();
            let text = "https://bücher.invalid/über?q=π";
            let url = strings::to_wide_z(text);
            let ext = strings::to_wide_z("rés");
            let mut header = strings::to_wide_z("X=é");
            let w = url.as_ptr();
            assert_eq!(
                CommitUrlCacheEntryW(
                    w,
                    null(),
                    FILETIME::default(),
                    FILETIME::default(),
                    NORMAL_CACHE_ENTRY,
                    header.as_mut_ptr(),
                    0,
                    ext.as_ptr(),
                    null()
                ),
                TRUE
            );
            let mut storage = [0xa5u8; 320];
            let out = storage.as_mut_ptr().add(1);
            let mut size = 318;
            assert_eq!(GetUrlCacheEntryInfoA(ansi, out, &mut size), TRUE);
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(
                strings::read_ansi_z(info.url, 100),
                strings::read_ansi_z(ansi, 100)
            );
            assert_eq!(std::slice::from_raw_parts(info.header, 4), "X=é".as_bytes());
            assert_eq!(strings::read_ansi_z(info.extension, 5), "rés");
            assert_eq!(
                GetUrlCacheEntryInfoExA(
                    ansi,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    GET_INSTALLED_ENTRY
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                GetUrlCacheEntryInfoExW(
                    w,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    GET_INSTALLED_ENTRY
                ),
                TRUE
            );

            size = 318;
            assert_eq!(GetUrlCacheEntryInfoW(w, out, &mut size), TRUE);
            let mut info_w = out.cast::<Info>().read_unaligned();
            assert_eq!(strings::read_wide_z(info_w.url.cast(), 80), text);
            assert_eq!(info.header_size, 4);
            assert_eq!(info_w.header_size, 3);
            assert_eq!(
                strings::read_wide_len(info_w.header.cast(), info_w.header_size as usize),
                "X=é"
            );
            assert_eq!(strings::read_wide_z(info_w.extension.cast(), 4), "rés");
            assert_eq!(info_w.accessed.to_u64(), info.accessed.to_u64());
            info_w.kind |= INSTALLED_CACHE_ENTRY;
            info_w.hits = 98;
            out.cast::<Info>().write_unaligned(info_w);
            assert_eq!(
                SetUrlCacheEntryInfoW(w, out, CACHE_ENTRY_ATTRIBUTE_FC),
                TRUE
            );
            size = 318;
            assert_eq!(
                GetUrlCacheEntryInfoExA(
                    ansi,
                    out,
                    &mut size,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    GET_INSTALLED_ENTRY
                ),
                TRUE
            );
            assert_eq!(out.cast::<Info>().read_unaligned().hits, 1);
            assert_eq!(DeleteUrlCacheEntryW(w), TRUE);
            assert_eq!(GetUrlCacheEntryInfoA(ansi, null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn metadata_updates_respect_an_explicit_record_boundary_and_are_atomic() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let url = c"https://metadata-prefix.invalid/".as_ptr().cast();
            let wide = strings::to_wide_z("https://metadata-prefix.invalid/");
            insert(url);
            const PREFIX: usize = offset_of!(Info, hits) + size_of::<u32>();
            let mut storage = [0xddu8; PREFIX + 2];
            let src = storage.as_mut_ptr().add(1);
            src.cast::<u32>().write_unaligned(PREFIX as u32);
            let hits = src.add(offset_of!(Info, hits)).cast::<u32>();
            hits.write_unaligned(17);
            assert_eq!(
                SetUrlCacheEntryInfoA(url, src, CACHE_ENTRY_HITRATE_FC),
                TRUE
            );

            hits.write_unaligned(33);
            let fields = CACHE_ENTRY_HITRATE_FC | CACHE_ENTRY_MODTIME_FC;
            assert_eq!(SetUrlCacheEntryInfoW(wide.as_ptr(), src, fields), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            src.cast::<u32>().write_unaligned((PREFIX - 1) as u32);
            assert_eq!(
                SetUrlCacheEntryInfoA(url, src, CACHE_ENTRY_HITRATE_FC),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((storage[0], storage[PREFIX + 1]), (0xdd, 0xdd));

            let mut dst = [0u8; 280];
            let mut size = dst.len() as u32;
            assert_eq!(
                GetUrlCacheEntryInfoA(url, dst.as_mut_ptr(), &mut size),
                TRUE
            );
            let info = dst.as_ptr().cast::<Info>().read_unaligned();
            assert_eq!((info.hits, info.modified.to_u64()), (17, 0));
            assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
        }
    }

    #[test]
    fn expiration_uses_dos_timestamps_and_preserves_last_modified_precision() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let url = c"https://expiry.invalid/".as_ptr().cast();
            let wide = strings::to_wide_z("https://expiry.invalid/");
            let mut raw = [0xa5u8; 10];
            let time = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            assert_eq!(IsUrlCacheEntryExpiredA(null(), 0, time), TRUE);
            assert_eq!(raw, [0xa5; 10]);
            assert_eq!(IsUrlCacheEntryExpiredA(url, 0, time), TRUE);
            assert_eq!(time.read_unaligned().to_u64(), 0);
            insert(url);
            assert_eq!(IsUrlCacheEntryExpiredA(url, u32::MAX, time), FALSE);
            let mut info = Info {
                expires: FILETIME::from_u64(crate::types::unix_to_filetime(946_684_801, 0)),
                modified: FILETIME::from_u64(0x01d8_9abc_def0_aabb),
                ..Info::default()
            };
            let fields = CACHE_ENTRY_EXPTIME_FC | CACHE_ENTRY_MODTIME_FC;
            assert_eq!(
                SetUrlCacheEntryInfoA(url, std::ptr::from_ref(&info).cast(), fields),
                TRUE
            );
            assert_eq!(IsUrlCacheEntryExpiredW(wide.as_ptr(), 0, time), TRUE);
            assert_eq!(time.read_unaligned().to_u64(), info.modified.to_u64());
            let mut output = [0u8; 224];
            let mut size = output.len() as u32;
            assert_eq!(
                GetUrlCacheEntryInfoA(url, output.as_mut_ptr(), &mut size),
                TRUE
            );
            let cached = output.as_ptr().cast::<Info>().read_unaligned();
            assert_eq!(
                cached.expires.to_u64(),
                crate::types::unix_to_filetime(946_684_802, 0)
            );
            // A failed conversion must not install the other requested fields.
            info.expires = FILETIME::from_u64(1);
            info.modified = FILETIME::default();
            assert_eq!(
                SetUrlCacheEntryInfoA(url, std::ptr::from_ref(&info).cast(), fields),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(IsUrlCacheEntryExpiredA(url, 0, time), TRUE);
            assert_eq!(time.read_unaligned().to_u64(), cached.modified.to_u64());
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
        }
    }

    #[test]
    fn enumeration_retries_a_short_buffer_and_rejects_closed_handles() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let a = c"Visited: a".as_ptr().cast();
            let b = c"Visited: bbbbbbbbbbbb".as_ptr().cast();
            let c = c"https://ordinary.invalid/".as_ptr().cast();
            for k in [a, b, c] {
                insert(k);
            }
            let mut size = 0;
            let mut buf = [0u8; 240];
            let out = buf.as_mut_ptr().add(1);
            let filter = c"Visited:".as_ptr().cast();
            assert!(FindFirstUrlCacheEntryA(filter, null_mut(), &mut size).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(size > 112 && size < 240);
            let h = FindFirstUrlCacheEntryA(filter, out, &mut size);
            assert!(!h.is_null());
            assert_eq!(
                strings::read_ansi_z(out.cast::<Info>().read_unaligned().url, 30),
                "Visited: a"
            );
            assert_eq!(FindNextUrlCacheEntryW(h, out, &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(size < 240);
            assert_eq!(FindNextUrlCacheEntryW(h, out, &mut size), TRUE);
            assert_eq!(
                strings::read_wide_z(out.cast::<Info>().read_unaligned().url.cast(), 30),
                "Visited: bbbbbbbbbbbb"
            );
            assert_eq!(FindNextUrlCacheEntryA(h, out, &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
            assert_eq!(FindCloseUrlCache(h), TRUE);
            assert_eq!(FindNextUrlCacheEntryW(h, out, &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(FindCloseUrlCache(h), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            size = 239;
            let lower = strings::to_wide_z("visited:");
            let lower_h = FindFirstUrlCacheEntryW(lower.as_ptr(), out, &mut size);
            assert!(!lower_h.is_null());
            assert_eq!(
                strings::read_wide_z(out.cast::<Info>().read_unaligned().url.cast(), 30),
                "Visited: a"
            );
            assert_eq!(FindCloseUrlCache(lower_h), TRUE);
            size = 239;
            let normal = strings::to_wide_z("");
            let normal_h = FindFirstUrlCacheEntryW(normal.as_ptr(), out, &mut size);
            assert!(!normal_h.is_null());
            assert_eq!(
                strings::read_wide_z(out.cast::<Info>().read_unaligned().url.cast(), 60),
                "https://ordinary.invalid/"
            );
            assert_eq!(FindCloseUrlCache(normal_h), TRUE);
            for k in [a, b, c] {
                assert_eq!(DeleteUrlCacheEntryA(k), TRUE);
            }
        }
    }

    #[test]
    fn metadata_misses_bad_reservations_and_unsupported_updates() {
        let _guard = INDEX.lock().unwrap();
        unsafe {
            let url = c"https://missing.invalid/".as_ptr().cast();
            let mut length = 1234;
            assert_eq!(
                GetUrlCacheEntryInfoA(null(), null_mut(), &mut length),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetUrlCacheEntryInfoA(url, null_mut(), &mut length), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(length, 1234);
            assert_eq!(
                GetUrlCacheEntryInfoExA(
                    url,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut length,
                    null_mut(),
                    0
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let zero = FILETIME::default();
            assert_eq!(
                CommitUrlCacheEntryA(
                    url,
                    null(),
                    zero,
                    zero,
                    STICKY_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                CommitUrlCacheEntryA(url, null(), zero, zero, 1, null_mut(), 2, null(), null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            insert(url);
            let info = Info::default();
            assert_eq!(
                SetUrlCacheEntryInfoA(url, std::ptr::from_ref(&info).cast(), 0x400),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
        }
    }

    pub(super) struct FileFixture {
        root: std::path::PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl FileFixture {
        pub(super) fn new() -> Self {
            let guest = super::super::cache_files::directory(0x20).unwrap();
            Self::mount(&guest)
        }

        fn mount(guest: &str) -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("wininet-cache-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(guest, &root),
                root,
            }
        }

        pub(super) fn path(&self, name: &str) -> std::path::PathBuf {
            let path = crate::kernel32::file::host_path(name).unwrap();
            assert_eq!(path.parent(), Some(self.root.as_path()));
            path
        }
    }

    impl Drop for FileFixture {
        fn drop(&mut self) {
            // This mount contains only files generated by this test.
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn cache_creation_uses_the_destination_width_for_max_path() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = c"https://wide-path.invalid/asset".as_ptr().cast();
        let wide_url = strings::to_wide_z("https://wide-path.invalid/asset");
        // The final component fits the filesystem, but the full path
        // exceeds 259 UTF-8 bytes and comfortably fits 259 WCHARs.
        let suffix = "語".repeat(78);
        let ext_a = std::ffi::CString::new(suffix.as_str()).unwrap();
        let ext_w = strings::to_wide_z(&suffix);
        let mut storage = [0x5au8; 522];
        unsafe {
            let out = storage.as_mut_ptr().add(1);
            assert_eq!(
                CreateUrlCacheEntryA(url, 0, ext_a.as_ptr().cast(), out, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 206);
            assert_eq!(storage, [0x5a; 522]);
            assert_eq!(std::fs::read_dir(&fixture.root).unwrap().count(), 0);
            let name = out.cast::<u16>();
            assert_eq!(
                CreateUrlCacheEntryW(wide_url.as_ptr(), 0, ext_w.as_ptr(), name, 0),
                TRUE
            );
            assert_eq!((storage[0], storage[521]), (0x5a, 0x5a));
            let file = strings::read_wide_z(name, 260);
            assert!(file.len() >= 260 && file.encode_utf16().count() < 260);
            assert!(file.ends_with(&suffix));
            let host = fixture.path(&file);
            assert!(host.is_file());
            let zero = FILETIME::default();
            assert_eq!(
                CommitUrlCacheEntryW(
                    wide_url.as_ptr(),
                    name,
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    ext_w.as_ptr(),
                    null()
                ),
                TRUE
            );
            // GetUrlCacheEntryInfoA is size-probed, with no MAX_PATH field.
            let mut size = 0;
            assert_eq!(GetUrlCacheEntryInfoA(url, null_mut(), &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let mut data = vec![0; size as usize];
            assert_eq!(
                GetUrlCacheEntryInfoA(url, data.as_mut_ptr(), &mut size),
                TRUE
            );
            let info = data.as_ptr().cast::<Info>().read_unaligned();
            assert_eq!(strings::read_ansi_z(info.file, file.len() + 1), file);
            assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
            assert!(!host.exists());
        }
    }

    #[test]
    fn cache_creation_rejects_a_symlinked_profile_subdirectory() {
        let _guard = INDEX.lock().unwrap();
        let content = super::super::cache_files::directory(0x20).unwrap();
        let (parent, child) = content.rsplit_once('\\').unwrap();
        let (profile, leaf) = parent.rsplit_once('\\').unwrap();
        let fixture = FileFixture::mount(profile);
        let redirected = fixture.root.join("redirected");
        std::fs::create_dir_all(redirected.join(child)).unwrap();
        std::os::unix::fs::symlink(&redirected, fixture.root.join(leaf)).unwrap();
        let mut name = [0xeeu8; 260];
        let url = c"https://profile.invalid/resource".as_ptr().cast();
        assert_eq!(
            unsafe { CreateUrlCacheEntryA(url, 0, null(), name.as_mut_ptr(), 0) },
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
        assert_eq!(name, [0xee; 260]);
        assert_eq!(
            std::fs::read_dir(redirected.join(child)).unwrap().count(),
            0
        );
    }

    #[test]
    fn cache_stream_reads_and_deferred_deletion_hold_the_backing_file() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        unsafe {
            let url = c"https://stream.invalid/test.txt".as_ptr().cast();
            let url_w = strings::to_wide_z("https://stream.invalid/test.txt");
            let w = url_w.as_ptr();
            let mut filename = [0xa5u8; 262];
            let name = filename.as_mut_ptr().add(1);
            let ext = c"txt".as_ptr().cast();
            let zero = FILETIME::default();
            assert_eq!(CreateUrlCacheEntryA(url, 777, ext, name, 0), TRUE);
            let guest = strings::read_ansi_z(name, 260);
            assert!(guest.ends_with(".txt"));
            assert_eq!((filename[0], filename[261]), (0xa5, 0xa5));
            let host = fixture.path(&guest);
            assert_eq!(std::fs::metadata(&host).unwrap().len(), 0);
            std::fs::write(&host, b"abcdefgh").unwrap();
            assert_eq!(
                CommitUrlCacheEntryA(
                    url,
                    name,
                    zero,
                    zero,
                    STICKY_CACHE_ENTRY,
                    null_mut(),
                    0,
                    ext,
                    null()
                ),
                TRUE
            );
            let mut size = 0;
            assert_eq!(
                RetrieveUrlCacheEntryFileA(url, null_mut(), &mut size, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let mut raw = [0x55u8; 1024];
            let out = raw.as_mut_ptr().add(1);
            assert!(size > 112 && size < 1024);
            assert_eq!(RetrieveUrlCacheEntryFileA(url, out, &mut size, 0), TRUE);
            let file = out.cast::<Info>().read_unaligned();
            assert_eq!(strings::read_ansi_z(file.file, 260), guest);
            assert_eq!(
                (file.size_low, file.size_high, file.hits, file.uses),
                (8, 0, 1, 0)
            );
            assert_eq!(file.exempt_delta, 86400);
            size = 1023;
            let stream = RetrieveUrlCacheEntryStreamW(w, out, &mut size, TRUE, 0);
            assert!(!stream.is_null());
            let info = out.cast::<Info>().read_unaligned();
            assert_eq!(strings::read_wide_z(info.file.cast(), 260), guest);
            assert_eq!((info.hits, info.uses), (2, 1));
            assert_eq!(FindCloseUrlCache(stream), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                CommitUrlCacheEntryA(
                    url,
                    null(),
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null()
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(DeleteUrlCacheEntryW(w), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(host.exists());
            assert_eq!(GetUrlCacheEntryInfoW(w, out, &mut size), TRUE);
            let info = out.cast::<Info>().read_unaligned();
            assert_ne!(info.kind & PENDING_DELETE_CACHE_ENTRY, 0);
            assert_eq!((info.hits, info.uses), (3, 2));
            assert_eq!(UnlockUrlCacheEntryFileA(url, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(UnlockUrlCacheEntryFileW(w, 0), TRUE);
            assert_eq!(UnlockUrlCacheEntryFileA(url, 0), FALSE);
            assert!(host.exists());

            let mut content = [0x44u8; 12];
            let mut count = [0x77u8; 6];
            let len = count.as_mut_ptr().add(1).cast::<u32>();
            let data = content.as_mut_ptr().add(1).cast::<c_void>();
            len.write_unaligned(3);
            assert_eq!(ReadUrlCacheEntryStream(stream, 0, data, len, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(len.read_unaligned(), 3);
            assert_eq!(ReadUrlCacheEntryStream(stream, 1, data, len, 0), TRUE);
            assert_eq!(len.read_unaligned(), 3);
            assert_eq!(&content[1..4], b"bcd");
            len.write_unaligned(10);
            assert_eq!(ReadUrlCacheEntryStream(stream, 2, data, len, 0), TRUE);
            assert_eq!(len.read_unaligned(), 2);
            assert_eq!(&content[1..3], b"gh");
            len.write_unaligned(2);
            assert_eq!(ReadUrlCacheEntryStream(stream, 0, data, len, 0), TRUE);
            assert_eq!(len.read_unaligned(), 0);
            assert_eq!((content[0], content[11]), (0x44, 0x44));
            assert_eq!((count[0], count[5]), (0x77, 0x77));
            assert_eq!(UnlockUrlCacheEntryStream(stream, 0), TRUE);
            assert!(!host.exists());
            assert_eq!(ReadUrlCacheEntryStream(stream, 0, data, len, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(UnlockUrlCacheEntryStream(stream, 0), FALSE);
            assert_eq!(GetUrlCacheEntryInfoA(url, null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn cache_files_reject_unowned_names_and_preserve_external_edits() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        unsafe {
            let url = strings::to_wide_z("https://replace.invalid/file");
            let w = url.as_ptr();
            let a = c"https://replace.invalid/file".as_ptr().cast();
            let mut raw = [0x55u8; 1024];
            let mut size = 1024;
            let mut first = [0xabu8; 522];
            let one = first.as_mut_ptr().add(1).cast::<u16>();
            let mut second = [0u16; 260];
            let bad = strings::to_wide_z("../file");
            assert_eq!(CreateUrlCacheEntryW(w, 0, bad.as_ptr(), one, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(first, [0xab; 522]);
            assert_eq!(CreateUrlCacheEntryW(w, 0, null(), one, 0), TRUE);
            assert_eq!(
                CreateUrlCacheEntryW(w, 0, null(), second.as_mut_ptr(), 0),
                TRUE
            );
            let first_path = fixture.path(&strings::read_wide_z(one, 260));
            let second_path = fixture.path(&strings::read_wide_z(second.as_ptr(), 260));
            assert_ne!(first_path, second_path);
            let zero = FILETIME::default();
            let commit = |url, name| {
                CommitUrlCacheEntryW(
                    url,
                    name,
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null(),
                )
            };
            let unrelated = strings::to_wide_z("https://unrelated.invalid/file");
            assert_eq!(commit(unrelated.as_ptr(), one), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(commit(w, strings::to_wide_z("C:\\outside").as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(commit(w, one), TRUE);
            assert_eq!(
                RetrieveUrlCacheEntryFileW(w, raw.as_mut_ptr(), &mut size, 0),
                TRUE
            );
            assert_eq!(UnlockUrlCacheEntryFileA(a, 0), TRUE);
            assert_eq!(commit(w, second.as_ptr()), TRUE);
            assert!(!first_path.exists());
            size = 1024;
            let h = RetrieveUrlCacheEntryStreamA(a, raw.as_mut_ptr(), &mut size, FALSE, 0);
            assert!(!h.is_null());
            std::fs::write(&second_path, b"preserve these changes").unwrap();
            let mut contents = [0xeeu8; 4];
            let mut wanted = 4;
            assert_eq!(
                ReadUrlCacheEntryStream(h, 0, contents.as_mut_ptr().cast(), &mut wanted, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            assert_eq!((contents, wanted), ([0xee; 4], 4));
            assert_eq!(UnlockUrlCacheEntryStream(h, 0), TRUE);
            size = 1024;
            assert_eq!(
                RetrieveUrlCacheEntryFileA(a, raw.as_mut_ptr(), &mut size, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(DeleteUrlCacheEntryA(a), TRUE);
            assert_eq!(
                std::fs::read(&second_path).unwrap(),
                b"preserve these changes"
            );
        }
    }

    #[test]
    fn abandon_reservation_drops_only_the_incomplete_file() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let initial = defer_lock(&CACHE).bytes;
        unsafe {
            let url = c"file:///C:/temporary/source.txt".as_ptr().cast();
            let mut name = [0u8; 260];
            let create = |dst| CreateUrlCacheEntryA(url, 0, null(), dst, 0);
            assert_eq!(create(name.as_mut_ptr()), TRUE);
            let guest = strings::read_ansi_z(name.as_ptr(), 260);
            let host = fixture.path(&guest);
            let wide = strings::to_wide_z(&guest);
            let open = || {
                crate::kernel32::file::CreateFileW(
                    wide.as_ptr(),
                    0x8000_0000,
                    1,
                    null_mut(),
                    3,
                    0,
                    null_mut(),
                )
            };
            let handle = open();
            let mut writer = begin_cache_write(&guest, handle).unwrap();
            assert!(writer.valid());
            assert!(begin_cache_write(&guest, handle).is_none());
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
            // A callback may call WinINet while URLMON owns the destination.
            assert_eq!(commit(name.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            cancel_cache_reservation(&guest);
            assert!(host.is_file());
            std::fs::write(&host, b"partial output").unwrap();
            assert!(!writer.valid());
            assert!(!writer.record(13));
            assert!(writer.record(14));
            assert!(writer.valid());
            drop(writer);
            assert!(crate::handles::close(handle));
            cancel_cache_reservation(&guest);
            assert!(!host.exists());
            cancel_cache_reservation(&guest);
            assert_eq!(create(name.as_mut_ptr()), TRUE);
            let guest = strings::read_ansi_z(name.as_ptr(), 260);
            let host = fixture.path(&guest);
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
            cancel_cache_reservation(&guest);
            assert!(host.exists());
            assert_eq!(DeleteUrlCacheEntryA(url), TRUE);
            assert!(!host.exists());
            assert_eq!(create(name.as_mut_ptr()), TRUE);
            let guest = strings::read_ansi_z(name.as_ptr(), 260);
            let host = fixture.path(&guest);
            std::fs::write(&host, b"changed externally").unwrap();
            let wide = strings::to_wide_z(&guest);
            let h = crate::kernel32::file::CreateFileW(
                wide.as_ptr(),
                0x8000_0000,
                1,
                null_mut(),
                3,
                0,
                null_mut(),
            );
            assert!(begin_cache_write(&guest, h).is_none());
            assert!(crate::handles::close(h));
            cancel_cache_reservation(&guest);
            assert_eq!(std::fs::read(&host).unwrap(), b"changed externally");

            // A change after the last writer checkpoint must prevent both
            // publication and cleanup, even if it left the inode unchanged.
            assert_eq!(create(name.as_mut_ptr()), TRUE);
            let guest = strings::read_ansi_z(name.as_ptr(), 260);
            let host = fixture.path(&guest);
            let wide = strings::to_wide_z(&guest);
            let h = crate::kernel32::file::CreateFileW(
                wide.as_ptr(),
                0x8000_0000,
                1,
                null_mut(),
                3,
                0,
                null_mut(),
            );
            let mut writer = begin_cache_write(&guest, h).unwrap();
            std::fs::write(&host, b"known").unwrap();
            assert!(writer.record(5));
            std::fs::write(&host, b"other contents").unwrap();
            assert!(!writer.valid());
            drop(writer);
            assert!(crate::handles::close(h));
            assert_eq!(commit(name.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            cancel_cache_reservation(&guest);
            assert_eq!(std::fs::read(&host).unwrap(), b"other contents");

            // Simulate an open failure before the URLMON descriptor check.
            assert_eq!(create(name.as_mut_ptr()), TRUE);
            let guest = strings::read_ansi_z(name.as_ptr(), 260);
            let host = fixture.path(&guest);
            std::fs::write(&host, b"other writer").unwrap();
            cancel_cache_reservation(&guest);
            assert_eq!(std::fs::read(&host).unwrap(), b"other writer");
        }
        assert_eq!(defer_lock(&CACHE).bytes, initial);
    }
}
