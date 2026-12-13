// Adapted from Wine 12.0-rc2 dlls/crypt32/{store.c,filestore.c,collectionstore.c,
// tests/store.c}, include/wincrypt.h. Copyright 2002 Mike McCormack for
// CodeWeavers, 2004-2007 Juan Lang, 2002 Travis Michielsen, 2007 Vijay Kiran
// Kamuju. SPDX-License-Identifier: LGPL-2.1-or-later
//! Public in-memory store updates and read-only file resynchronization.
//! A refresh builds all new members before publishing them. In-flight
//! callers holding old contexts retain references to their original data.
//! No path is created or reopened on refresh, and no data is committed.

use super::super::{crypt_error, sip};
use super::*;
use crate::kernel32::file;
use std::collections::HashSet;
use std::io::{Seek, SeekFrom};
use std::sync::Arc;

const RESYNC: u32 = 1;
const COMMIT: u32 = 3;
const DELETE: u32 = 0x10;
const CREATE_NEW: u32 = 0x2000;
const COMMIT_ENABLE: u32 = 0x10000;
pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
const CRYPT_E_FILE_ERROR: u32 = 0x8009_2003;
const ERROR_RETRY: u32 = 1237;

pub(super) struct FileSource {
    file: Arc<file::FileObj>,
    // An open HANDLE can point into a file containing other data. A name
    // opens the entire file, which can also hold a PKCS#7 bundle.
    offset: Option<usize>,
}

fn io_error(error: std::io::Error) -> u32 {
    error
        .raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(CRYPT_E_FILE_ERROR)
}

// The serialized stream is a header, a sequence of [id, 1, length, bytes]
// records and a zero record. Never consume arbitrary data after the last
// record, even when this store starts at a nonzero file position.
fn stream(
    start: usize,
    end: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<Vec<u8>, u32> {
    let remaining = end.checked_sub(start).ok_or(CRYPT_E_FILE_ERROR)?;
    if remaining == 0 {
        return Ok(Vec::new());
    }
    if remaining < serialize::HEADER.len() {
        return Err(CRYPT_E_FILE_ERROR);
    }
    let mut header = [0; 8];
    read(start, &mut header)?;
    if &header != serialize::HEADER {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut bytes = header.to_vec();
    let mut records = 0;
    while bytes.len() < remaining {
        records += 1;
        if records > 65_536 {
            return Err(err::ERROR_INVALID_DATA);
        }
        if remaining - bytes.len() < 12 {
            return Err(CRYPT_E_FILE_ERROR);
        }
        let mut record = [0; 12];
        read(start + bytes.len(), &mut record)?;
        let len = u32::from_le_bytes(record[8..12].try_into().unwrap()) as usize;
        let count = bytes.len() + 12 + len;
        if count > remaining || count > MAX_BYTES {
            return Err(CRYPT_E_FILE_ERROR);
        }
        if record == [0; 12] {
            bytes.extend_from_slice(&record);
            return Ok(bytes);
        }
        if record[..4] == [0; 4] || record[4..8] != 1u32.to_le_bytes() {
            return Err(err::ERROR_INVALID_DATA);
        }
        bytes
            .try_reserve(12 + len)
            .map_err(|_| err::ERROR_OUTOFMEMORY)?;
        bytes.extend_from_slice(&record);
        let payload = bytes.len();
        bytes.resize(count, 0);
        if len != 0 {
            read(start + payload, &mut bytes[payload..])?;
        }
    }
    // A stream ending exactly at EOF has no following data to consume.
    Ok(bytes)
}

impl FileSource {
    fn snapshot(&self) -> Result<Vec<u8>, u32> {
        let meta = self.file.file().metadata().map_err(io_error)?;
        if !meta.is_file() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let len = usize::try_from(meta.len()).map_err(|_| CRYPT_E_FILE_ERROR)?;
        if let Some(start) = self.offset {
            return stream(start, len, |at, output| {
                sip::read_at(&self.file, at, output)
            });
        }
        if len > MAX_BYTES {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| err::ERROR_OUTOFMEMORY)?;
        bytes.resize(len, 0);
        sip::read_at(&self.file, 0, &mut bytes)?;
        Ok(bytes)
    }

    fn from_handle(handle: HANDLE, use_cursor: bool) -> Result<Self, u32> {
        let file = sip::readable_file(handle)?;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        if file.flags & FILE_FLAG_DELETE_ON_CLOSE != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let offset = if use_cursor {
            let mut input = file.file();
            Some(input.stream_position().map_err(io_error)? as usize)
        } else {
            None
        };
        Ok(Self { file, offset })
    }
}

// The runtime's A-interface uses UTF-8. Refuse malformed file names rather
// than opening a different path after lossy character substitution.
pub(super) unsafe fn ansi(ptr: *const u8) -> Result<String, u32> {
    let mut bytes = Vec::new();
    for offset in 0..32768 {
        let addr = (ptr as usize)
            .checked_add(offset)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        if !crate::kernel32::memory::guest_io_accessible(addr, 1, false) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut b = [0u8; 1];
        crate::kernel32::memory::read_guest_io_bytes(addr as *const u8, &mut b)
            .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
        if b == [0] {
            return String::from_utf8(bytes).map_err(|_| err::ERROR_INVALID_NAME);
        }
        bytes.push(b[0]);
    }
    Err(err::ERROR_INVALID_NAME)
}

unsafe fn read_store(bytes: &[u8], flags: u32) -> Result<usize, u32> {
    let store = cert_open_store_with_flags_impl(
        CERT_STORE_PROV_MEMORY as *const u8,
        flags & CERT_STORE_ENUM_ARCHIVED_FLAG,
        std::ptr::null(),
    );
    if store.is_null() {
        return Err(crate::teb::last_error());
    }
    if !load_certs_into_store_from_bytes(store, bytes) {
        cert_close_store_impl(store);
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(store as usize)
}

unsafe fn open_inner(arg: *const c_void, flags: u32, by_name: Option<bool>) -> Result<usize, u32> {
    const NO_CRYPT_RELEASE: u32 = 0x1;
    const OPEN_EXISTING_FLAG: u32 = 0x4000;
    const SUPPORTED: u32 = NO_CRYPT_RELEASE
        | DELETE
        | CERT_STORE_ENUM_ARCHIVED_FLAG
        | CREATE_NEW
        | OPEN_EXISTING_FLAG
        | super::super::headers::READ_ONLY
        | COMMIT_ENABLE;
    let read_only = flags & super::super::headers::READ_ONLY != 0;
    if flags & !SUPPORTED != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if by_name.is_none() && (arg.is_null() || arg.cast_mut() == INVALID_HANDLE_VALUE) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if flags & DELETE != 0 || (read_only && flags & COMMIT_ENABLE != 0) {
        return Err(E_INVALIDARG as u32);
    }
    if flags & COMMIT_ENABLE != 0 || (by_name.is_some() && flags & CREATE_NEW != 0) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let source = if let Some(wide) = by_name {
        if arg.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let name = if wide {
            wintrust::guest_wide_string(arg.cast())?
        } else {
            ansi(arg.cast())?
        };
        let name = wintrust::catalog_guest_path(&name)?;
        const OPEN_EXISTING: u32 = 3;
        const GENERIC_READ: u32 = 0x8000_0000;
        let handle = file::create_file(&name, GENERIC_READ, OPEN_EXISTING, 0)?;
        let result = wintrust::catalog_file_attributes(handle)
            .and_then(|()| FileSource::from_handle(handle, false));
        crate::handles::close(handle);
        result?
    } else {
        FileSource::from_handle(arg.cast_mut(), true)?
    };
    let bytes = source.snapshot()?;
    let id = read_store(&bytes, flags)?;
    if let Some(start) = source.offset {
        let mut file = source.file.file();
        if let Err(error) = file.seek(SeekFrom::Start((start + bytes.len()) as u64)) {
            cert_close_store_impl(id as *mut c_void);
            return Err(io_error(error));
        }
    }
    let mut state = STORE_STATE.lock().unwrap();
    let Some(store) = state.stores.get_mut(&id) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    store.file = Some(Arc::new(source));
    store.accepts_links = false;
    // A read-only file can still have in-memory additions. Wine's
    // testFileStore adds to the cache and checks COMMIT is unavailable.
    // The pinned file remains read-only regardless of this cache flag.
    Ok(id)
}

pub(super) unsafe fn open(arg: *const c_void, flags: u32, by_name: Option<bool>) -> *mut c_void {
    match open_inner(arg, flags, by_name) {
        Ok(handle) => handle as *mut c_void,
        Err(error) => {
            crate::teb::set_last_error(error);
            std::ptr::null_mut()
        }
    }
}

struct Contents {
    certs: Vec<(OwnedCertContext, HashMap<u32, Vec<u8>>)>,
    lists: Vec<Arc<lists::Data>>,
}

fn public_members(state: &StoreState, store: &RegisteredStore) -> Result<(), u32> {
    if (!store.accepts_links && store.file.is_none()) || store.is_collection || store.is_ntauth {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    for key in &store.certs {
        let cert = state.certs.get(key).ok_or(err::ERROR_INVALID_HANDLE)?;
        if !links::public(cert) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    Ok(())
}

impl Contents {
    fn capture(
        state: &StoreState,
        source: usize,
        target: usize,
        replace: bool,
    ) -> Result<Self, u32> {
        let store = state.stores.get(&source).ok_or(err::ERROR_INVALID_HANDLE)?;
        public_members(state, store)?;
        let mut certs = Vec::new();
        let mut lists = Vec::new();
        let mut seen = HashSet::new();
        // I_CertUpdateStore uses REPLACE_EXISTING. The last occurrence of
        // a duplicate is authoritative. A file reload preserves duplicates.
        for key in store.certs.iter().rev() {
            let cert = state.certs.get(key).ok_or(err::ERROR_INVALID_HANDLE)?;
            if replace
                && !store.enum_archived
                && cert.properties.contains_key(&CERT_ARCHIVED_PROP_ID)
            {
                continue;
            }
            let der = cert.owned.raw_der();
            if replace && !seen.insert(der) {
                continue;
            }
            let context = wintrust::build_owned_cert_context(der, target as *mut c_void)
                .ok_or(err::ERROR_INVALID_DATA)?;
            certs.push((context, cert.properties.snapshot()));
        }
        certs.reverse();
        let mut kinds = HashSet::new();
        for key in store.lists.iter().rev() {
            let data = &state.lists.get(key).ok_or(err::ERROR_INVALID_HANDLE)?.data;
            if !replace || kinds.insert(data.identity()) {
                lists.push(data.clone());
            }
        }
        lists.reverse();
        Ok(Self { certs, lists })
    }

    fn install(self, state: &mut StoreState, target: usize) {
        let mut certs = Vec::with_capacity(self.certs.len());
        for (owned, properties) in self.certs {
            let key = insert_cert_locked(state, owned, Vec::new(), None, 0);
            let cert = state.certs.get_mut(&key).unwrap();
            cert.properties.extend_missing(properties);
            certs.push(key);
        }
        let lists = self
            .lists
            .into_iter()
            .map(|data| lists::RegisteredList::insert(state, data, target, 0))
            .collect();
        let store = state.stores.get_mut(&target).unwrap();
        for old in std::mem::replace(&mut store.certs, certs) {
            release_cert_locked(state, old);
        }
        let store = state.stores.get_mut(&target).unwrap();
        for old in std::mem::replace(&mut store.lists, lists) {
            lists::unlink(state, old);
        }
    }
}

fn destination(state: &StoreState, target: usize) -> Result<(), u32> {
    let store = state.stores.get(&target).ok_or(err::ERROR_INVALID_HANDLE)?;
    if store.read_only {
        return Err(E_ACCESSDENIED);
    }
    if !store.accepts_links || store.file.is_some() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    public_members(state, store)
}

unsafe fn update_memory(target: usize, source: usize) -> Result<(), u32> {
    let mut data = {
        let state = STORE_STATE.lock().unwrap();
        destination(&state, target)?;
        if source == target {
            return Ok(());
        }
        Contents::capture(&state, source, target, true)?
    };
    // Decoding CRLs and CTLs temporarily registers their arena. Never hold
    // the registry lock across the decoder or mutate the source.
    for list in &mut data.lists {
        *list = lists::independent_copy(list)?;
    }
    let mut state = STORE_STATE.lock().unwrap();
    destination(&state, target)?;
    data.install(&mut state, target);
    Ok(())
}

pub(in super::super) unsafe fn update(target: *mut c_void, source: *mut c_void) -> BOOL {
    match update_memory(target as usize, source as usize) {
        Ok(()) => TRUE,
        Err(error) => crypt_error(error),
    }
}

// Collection controls apply to all members in priority order. Repeated
// subcollections and cycles must not cause duplicate refreshes or recursion.
fn files(
    state: &StoreState,
    root: usize,
    control: u32,
) -> Result<Vec<(usize, Arc<FileSource>)>, u32> {
    let mut todo = vec![root];
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let store = state.stores.get(&id).ok_or(err::ERROR_INVALID_HANDLE)?;
        if store.is_collection {
            todo.extend(store.siblings.iter().rev().map(|v| v.2));
            continue;
        }
        // Wine's memory provider has no backing to commit or resync.
        if control == COMMIT || store.file.is_none() {
            return Err(err::ERROR_CALL_NOT_IMPLEMENTED);
        }
        public_members(state, store)?;
        out.push((id, store.file.as_ref().unwrap().clone()));
    }
    Ok(out)
}

unsafe fn stage(id: usize, bytes: &[u8]) -> Result<Contents, u32> {
    let temp = read_store(bytes, CERT_STORE_ENUM_ARCHIVED_FLAG)?;
    let mut state = STORE_STATE.lock().unwrap();
    let result = Contents::capture(&state, temp, id, false);
    release_store_locked(&mut state, temp);
    result
}

unsafe fn control_inner(
    root: usize,
    flags: u32,
    operation: u32,
    arg: *const c_void,
) -> Result<(), u32> {
    if !matches!(operation, RESYNC | COMMIT) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if (operation == RESYNC && flags != 0) || (operation == COMMIT && !matches!(flags, 0..=2)) {
        return Err(E_INVALIDARG as u32);
    }
    if !arg.is_null() {
        return Err(if operation == RESYNC {
            err::ERROR_NOT_SUPPORTED
        } else {
            E_INVALIDARG as u32
        });
    }
    // Failed reads and decode errors leave every current cache intact.
    // In particular, never hold the store registry while doing file I/O.
    let before = files(&STORE_STATE.lock().unwrap(), root, operation)?;
    let mut ready = Vec::new();
    for (id, source) in &before {
        ready.push(stage(*id, &source.snapshot()?)?);
    }
    let mut state = STORE_STATE.lock().unwrap();
    let current = files(&state, root, operation)?;
    if before.len() != current.len()
        || before
            .iter()
            .zip(&current)
            .any(|(a, b)| a.0 != b.0 || !Arc::ptr_eq(&a.1, &b.1))
    {
        return Err(ERROR_RETRY);
    }
    for ((id, _), data) in current.into_iter().zip(ready) {
        data.install(&mut state, id);
    }
    Ok(())
}

pub(in super::super) unsafe fn control(
    store: *mut c_void,
    flags: u32,
    operation: u32,
    arg: *const c_void,
) -> BOOL {
    match control_inner(store as usize, flags, operation, arg) {
        Ok(()) => TRUE,
        Err(error) => crypt_error(error),
    }
}

#[cfg(test)]
mod tests;
