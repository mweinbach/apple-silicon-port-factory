//! Explicit FROM_CACHE HTTP requests. Only a complete, fresh guest-committed
//! cache file can be leased. This code never creates requests, fetches data,
//! interprets missing headers as a successful HTTP status or opens a path
//! supplied by the requesting application.
//!
//! The sharing and lock contract follows Wine 12.0-rc2
//! dlls/wininet/{internet.c,http.c,tests/http.c,wininet.spec}, in particular
//! HTTPREQ_LockRequestFile and InternetLockRequestFile_test.
//! Copyright 1999 Corel Corporation, 2002 CodeWeavers Inc., Jaco Greeff and
//! TransGaming Technologies Inc., 2004 Mike McCormack, 2005 Aric Stewart,
//! 2006 Robert Shearman and 2011 Jacek Caban. LGPL-2.1-or-later.

use super::{
    convert_host, CacheFile, Entry, OpenFile, CACHE, EDITED_CACHE_ENTRY, INSTALLED_CACHE_ENTRY,
    NORMAL_CACHE_ENTRY, STICKY_CACHE_ENTRY, TRACK_OFFLINE_CACHE_ENTRY, TRACK_ONLINE_CACHE_ENTRY,
};
use crate::misc::winhttp::request_cache_file;
use crate::misc::wininet::fail;
use crate::thread::defer_lock;
use crate::types::{err, now_filetime, BOOL, FILETIME, HANDLE, TRUE};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const ERROR_HTTP_INVALID_SERVER_RESPONSE: u32 = 12152;
// Bound memory used to materialize a response for the existing HTTP reader.
const MAX_BODY: usize = 64 * 1024 * 1024;
const COMPLETE_FLAGS: u32 = NORMAL_CACHE_ENTRY
    | STICKY_CACHE_ENTRY
    | EDITED_CACHE_ENTRY
    | TRACK_OFFLINE_CACHE_ENTRY
    | TRACK_ONLINE_CACHE_ENTRY
    | INSTALLED_CACHE_ENTRY;

pub(in crate::misc) struct CachedResponse {
    pub header: Arc<[u8]>,
    pub body: Vec<u8>,
    pub lease: Arc<RequestFile>,
}

pub(in crate::misc) struct RequestFile {
    key: String,
    file: CacheFile,
    open: Option<OpenFile>,
    accepted: AtomicBool,
    id: usize,
}

fn eligible(entry: &Entry, existing: bool) -> Result<(), u32> {
    let expiry = entry.expires.to_u64();
    if (entry.pending_delete && !existing)
        || (expiry != 0 && expiry <= now_filetime())
        || entry.file.is_none()
    {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    // Reject sparse data, non-HTTP containers and unsupported flag bits.
    if entry.kind & NORMAL_CACHE_ENTRY == 0 || entry.kind & !COMPLETE_FLAGS != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if entry.header.is_empty() {
        return Err(ERROR_HTTP_INVALID_SERVER_RESPONSE);
    }
    Ok(())
}

impl RequestFile {
    pub(in crate::misc) fn path(&self) -> &str {
        &self.file.name
    }

    fn opened(&self) -> Result<&OpenFile, u32> {
        self.open.as_ref().ok_or(err::ERROR_INVALID_HANDLE)
    }

    // Call only after the HTTP implementation has parsed and validated the
    // stored status line, headers and body framing. Failed lookups never count
    // as cache hits. The index cannot replace a file with outstanding readers.
    pub(in crate::misc) fn accept(&self) -> Result<(), u32> {
        self.commit(None, || Ok(()))
    }

    // Keep the index stable through publication. Implicit reads require the
    // exact parsed headers and an explicit future expiry. The closure may
    // only copy out watched results, never call the guest or reenter CACHE.
    pub(in crate::misc) fn commit<T>(
        &self,
        implicit: Option<&Arc<[u8]>>,
        publish: impl FnOnce() -> Result<T, u32>,
    ) -> Result<T, u32> {
        let mut cache = defer_lock(&CACHE);
        let entry = cache
            .entries
            .get_mut(self.key.as_str())
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        self.file.verify_open(self.opened()?)?;
        eligible(entry, false)?;
        if let Some(header) = implicit {
            if entry.expires.to_u64() == 0 || !Arc::ptr_eq(&entry.header, header) {
                return Err(err::ERROR_FILE_NOT_FOUND);
            }
        }
        let result = publish()?;
        if !self.accepted.swap(true, Ordering::AcqRel) {
            entry.hits = entry.hits.wrapping_add(1);
            entry.accessed = FILETIME::from_u64(now_filetime());
        }
        Ok(result)
    }

    pub(in crate::misc) fn verify(&self) -> Result<(), u32> {
        if !self.accepted.load(Ordering::Acquire) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        self.file.verify_open(self.opened()?)?;
        let cache = defer_lock(&CACHE);
        let entry = cache
            .entries
            .get(self.key.as_str())
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        eligible(entry, true)
    }
}

impl Drop for RequestFile {
    fn drop(&mut self) {
        let saved = crate::teb::last_error();
        // Drop the descriptor before a possible deferred cache deletion.
        drop(self.open.take());
        let _ = defer_lock(&CACHE).unlock(&self.key, true);
        crate::teb::set_last_error(saved);
    }
}

// The other three low-bit tags are used by cache enumeration and streams.
static NEXT_LOCK_ID: AtomicUsize = AtomicUsize::new(0x5743_0004);

// MF playlists and their labels are binary cache entries, without HTTP
// headers. Never reopen an untrusted path returned by a metadata query.
// A zero limit requests only the name of the verified backing file.
pub(in crate::misc) fn cache_snapshot(url: &str, max: usize) -> Result<(String, Vec<u8>), u32> {
    let key = convert_host(url, true)?;
    let lease = {
        let mut cache = defer_lock(&CACHE);
        let entry = cache
            .entries
            .get_mut(key.as_str())
            .filter(|e| !e.pending_delete && e.kind & NORMAL_CACHE_ENTRY != 0)
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let file = entry.file.clone().ok_or(err::ERROR_FILE_NOT_FOUND)?;
        if max != 0 && file.size() > max.min(MAX_BODY) as u64 {
            return Err(err::ERROR_INVALID_DATA);
        }
        if entry.uses() == u32::MAX {
            return Err(err::ERROR_TOO_MANY_OPEN_FILES);
        }
        let open = file.open(false)?;
        entry.stream_uses += 1;
        RequestFile {
            key,
            file,
            open: Some(open),
            accepted: AtomicBool::new(false),
            id: 0,
        }
    };
    let bytes = if max == 0 {
        Vec::new()
    } else {
        lease.read_body()?
    };
    lease.file.verify_open(lease.opened()?)?;
    Ok((lease.path().to_owned(), bytes))
}

pub(in crate::misc) fn cached_response(url: &str) -> Result<CachedResponse, u32> {
    super::super::zones::is_https(url)?;
    let key = convert_host(url, true)?;
    let (file, open, header, id) = {
        let mut cache = defer_lock(&CACHE);
        let entry = cache
            .entries
            .get_mut(key.as_str())
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        eligible(entry, false)?;
        // Extended attributes can be arbitrary counted data. Embedded NUL
        // cannot be an HTTP header, even after a valid-looking prefix.
        if entry.header.contains(&0) {
            return Err(ERROR_HTTP_INVALID_SERVER_RESPONSE);
        }
        let file = entry.file.clone().ok_or(err::ERROR_FILE_NOT_FOUND)?;
        if file.size() > MAX_BODY as u64 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if entry.uses() == u32::MAX {
            return Err(err::ERROR_TOO_MANY_OPEN_FILES);
        }
        let open = file.open(false)?;
        let id = NEXT_LOCK_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(4))
            .map_err(|_| err::ERROR_TOO_MANY_OPEN_FILES)?;
        // This is an internal stream. UnlockUrlCacheEntryFile cannot release
        // its reference and no externally addressable stream handle exists.
        entry.stream_uses += 1;
        (file, open, entry.header.clone(), id)
    };
    let lease = Arc::new(RequestFile {
        key,
        file,
        open: Some(open),
        accepted: AtomicBool::new(false),
        id,
    });
    // The descriptor retains FILE_SHARE_READ throughout the lease. Read
    // outside the index lock and verify both the descriptor and the name
    // again before exposing any data to the HTTP parser.
    let body = lease.read_body()?;
    lease.file.verify_open(lease.opened()?)?;
    Ok(CachedResponse {
        header,
        body,
        lease,
    })
}

impl RequestFile {
    fn read_body(&self) -> Result<Vec<u8>, u32> {
        let len = self.file.size() as usize;
        let mut body = Vec::new();
        body.try_reserve_exact(len)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        body.resize(len, 0);
        let mut offset = 0;
        while offset < len {
            let remaining = &mut body[offset..];
            let mut count = remaining.len() as u32;
            unsafe { self.opened()?.read(0, remaining.as_mut_ptr(), &mut count)? };
            if count == 0 || count as usize > remaining.len() {
                return Err(err::ERROR_HANDLE_EOF);
            }
            offset += count as usize;
        }
        Ok(body)
    }
}

struct Lock {
    lease: Arc<RequestFile>,
    count: u32,
}

static LOCKS: Mutex<BTreeMap<usize, Lock>> = Mutex::new(BTreeMap::new());

fn lock(lease: Arc<RequestFile>) -> Result<HANDLE, u32> {
    lease.verify()?;
    let id = lease.id;
    let mut locks = defer_lock(&LOCKS);
    if let Some(slot) = locks.get_mut(&id) {
        if !Arc::ptr_eq(&slot.lease, &lease) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        slot.count = slot
            .count
            .checked_add(1)
            .ok_or(err::ERROR_TOO_MANY_OPEN_FILES)?;
    } else {
        locks.insert(id, Lock { lease, count: 1 });
    }
    // Wine returns the same lock for multiple references to a request file.
    Ok(id as HANDLE)
}

pub unsafe extern "win64" fn InternetLockRequestFile(request: usize, out: *mut HANDLE) -> BOOL {
    if out.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Some(output) = crate::kernel32::guest::OutputBatch::capture([(out as usize, 8)]) else {
        return fail(err::ERROR_NOACCESS);
    };
    match request_cache_file(request).and_then(lock) {
        Ok(handle) => {
            if !output.publish([&(handle as usize).to_le_bytes()]) {
                InternetUnlockRequestFile(handle);
                return fail(err::ERROR_NOACCESS);
            }
            TRUE
        }
        Err(code) => {
            if code != err::ERROR_INVALID_HANDLE && !output.publish([&[0; 8]]) {
                return fail(err::ERROR_NOACCESS);
            }
            fail(code)
        }
    }
}

pub unsafe extern "win64" fn InternetUnlockRequestFile(handle: HANDLE) -> BOOL {
    let id = handle as usize;
    let mut locks = defer_lock(&LOCKS);
    let Some(slot) = locks.get_mut(&id) else {
        return fail(err::ERROR_INVALID_HANDLE);
    };
    slot.count -= 1;
    if slot.count == 0 {
        let removed = locks.remove(&id);
        drop(locks);
        drop(removed);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::tests::{FileFixture, INDEX};
    use super::super::{
        CommitUrlCacheEntryA, CreateUrlCacheEntryA, DeleteUrlCacheEntryA, UnlockUrlCacheEntryFileA,
        SPARSE_CACHE_ENTRY,
    };
    use super::*;
    use crate::strings;
    use crate::types::FALSE;
    use std::ffi::CString;
    use std::ptr::{null, null_mut};

    const HEADER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n";

    unsafe fn file_entry(
        fixture: &FileFixture,
        url: &str,
        header: &[u8],
        expires: FILETIME,
        attributes: u32,
    ) -> String {
        let source = CString::new(url).unwrap();
        let url = source.as_ptr().cast();
        let mut name = [0u8; 260];
        assert_eq!(
            CreateUrlCacheEntryA(url, 0, null(), name.as_mut_ptr(), 0),
            TRUE
        );
        let path = strings::read_ansi_z(name.as_ptr(), 260);
        std::fs::write(fixture.path(&path), b"A\0BC").unwrap();
        assert_eq!(
            CommitUrlCacheEntryA(
                url,
                name.as_ptr(),
                expires,
                FILETIME::default(),
                attributes,
                header.as_ptr().cast_mut(),
                header.len() as u32,
                null(),
                null(),
            ),
            TRUE
        );
        path
    }

    #[test]
    fn implicit_hit_revalidates_expiry_and_identity_before_counting() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = "https://cache.invalid/implicit";
        let future = FILETIME::from_u64(now_filetime() + 600_000_000);
        unsafe { file_entry(&fixture, url, HEADER, future, NORMAL_CACHE_ENTRY) };
        let r = cached_response(url).unwrap();
        let commit = || r.lease.commit(Some(&r.header), || Ok(()));
        for expiry in [FILETIME::default(), FILETIME::from_u64(1)] {
            defer_lock(&CACHE).entries.get_mut(url).unwrap().expires = expiry;
            assert_eq!(commit(), Err(err::ERROR_FILE_NOT_FOUND));
        }
        {
            let mut cache = defer_lock(&CACHE);
            let entry = cache.entries.get_mut(url).unwrap();
            entry.expires = future;
            entry.header = Arc::from(HEADER);
        }
        assert_eq!(commit(), Err(err::ERROR_FILE_NOT_FOUND));
        defer_lock(&CACHE).entries.get_mut(url).unwrap().header = r.header.clone();
        assert_eq!(
            r.lease
                .commit(Some(&r.header), || Err::<(), _>(err::ERROR_NOACCESS)),
            Err(err::ERROR_NOACCESS)
        );
        assert_eq!(defer_lock(&CACHE).entries[url].hits, 1);
        commit().unwrap();
        assert_eq!(defer_lock(&CACHE).entries[url].hits, 2);
        drop(r);
        let key = CString::new(url).unwrap();
        assert_eq!(unsafe { DeleteUrlCacheEntryA(key.as_ptr().cast()) }, TRUE);
    }

    #[test]
    fn request_leases_share_one_lock_and_hold_a_pending_delete_until_final_release() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = "https://cache.invalid/locked";
        let key = CString::new(url).unwrap();
        let source = key.as_ptr().cast();
        unsafe {
            let name = file_entry(
                &fixture,
                url,
                HEADER,
                FILETIME::default(),
                NORMAL_CACHE_ENTRY,
            );
            let path = fixture.path(&name);
            // A response rejected by the HTTP parser releases its reader
            // without recording a hit or allowing a public lock.
            let rejected = cached_response(url).unwrap();
            assert_eq!(rejected.lease.verify(), Err(err::ERROR_INVALID_HANDLE));
            drop(rejected);
            let response = cached_response(url).unwrap();
            assert_eq!(&*response.header, HEADER);
            assert_eq!(response.body, b"A\0BC");
            assert_eq!(response.lease.path(), name);
            response.lease.accept().unwrap();
            response.lease.accept().unwrap();
            let lock1 = lock(response.lease.clone()).unwrap();
            let lock2 = lock(response.lease.clone()).unwrap();
            assert_eq!(lock1, lock2);
            assert!(!lock1.is_null());
            {
                let cache = defer_lock(&CACHE);
                let entry = cache.entries.get(url).unwrap();
                assert_eq!((entry.hits, entry.uses()), (2, 1));
            }
            assert_eq!(UnlockUrlCacheEntryFileA(source, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DeleteUrlCacheEntryA(source), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(matches!(
                cached_response(url),
                Err(err::ERROR_FILE_NOT_FOUND)
            ));
            assert!(response.lease.verify().is_ok());
            drop(response);
            assert_eq!(InternetUnlockRequestFile(lock1), TRUE);
            assert!(path.is_file());
            let wide_name = strings::to_wide_z(&name);
            assert_eq!(
                crate::kernel32::file::DeleteFileW(wide_name.as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert_eq!(InternetUnlockRequestFile(lock2), TRUE);
            assert!(!path.exists());
            assert_eq!(InternetUnlockRequestFile(lock1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(InternetLockRequestFile(0, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn missing_incomplete_and_expired_cache_entities_never_produce_a_lease() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = "https://cache.invalid/incomplete";
        let key = CString::new(url).unwrap();
        let source = key.as_ptr().cast();
        let zero = FILETIME::default();
        let past = FILETIME::from_u64(126_227_808_000_000_000);
        unsafe {
            assert!(matches!(
                cached_response(url),
                Err(err::ERROR_FILE_NOT_FOUND)
            ));
            assert!(matches!(
                cached_response("file:///test"),
                Err(err::ERROR_NOT_SUPPORTED)
            ));
            for invalid in ["https://name@host/", "http://host:0/", "https://host/\r"] {
                assert!(matches!(
                    cached_response(invalid),
                    Err(super::super::ERROR_INTERNET_INVALID_URL)
                ));
            }
            assert_eq!(
                CommitUrlCacheEntryA(
                    source,
                    null(),
                    zero,
                    zero,
                    NORMAL_CACHE_ENTRY,
                    HEADER.as_ptr().cast_mut(),
                    HEADER.len() as u32,
                    null(),
                    null()
                ),
                TRUE
            );
            assert!(matches!(
                cached_response(url),
                Err(err::ERROR_FILE_NOT_FOUND)
            ));
            assert_eq!(DeleteUrlCacheEntryA(source), TRUE);
            for (header, expires, attributes, error) in [
                (
                    &[][..],
                    zero,
                    NORMAL_CACHE_ENTRY,
                    ERROR_HTTP_INVALID_SERVER_RESPONSE,
                ),
                (
                    &b"HTTP/1.1 200 OK\r\n\r\n\0other"[..],
                    zero,
                    NORMAL_CACHE_ENTRY,
                    ERROR_HTTP_INVALID_SERVER_RESPONSE,
                ),
                (HEADER, past, NORMAL_CACHE_ENTRY, err::ERROR_FILE_NOT_FOUND),
                (HEADER, zero, SPARSE_CACHE_ENTRY, err::ERROR_NOT_SUPPORTED),
            ] {
                let name = file_entry(&fixture, url, header, expires, attributes);
                assert_eq!(cached_response(url).err(), Some(error));
                assert_eq!(DeleteUrlCacheEntryA(source), TRUE);
                assert!(!fixture.path(&name).exists());
            }
        }
    }

    #[test]
    fn metadata_changes_revoke_reads_but_do_not_strand_existing_file_locks() {
        use super::super::{
            Info, SetUrlCacheEntryInfoA, CACHE_ENTRY_ATTRIBUTE_FC, CACHE_ENTRY_EXPTIME_FC,
        };

        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = "https://cache.invalid/metadata";
        let key = CString::new(url).unwrap();
        let source = key.as_ptr().cast();
        unsafe {
            let name = file_entry(
                &fixture,
                url,
                HEADER,
                FILETIME::default(),
                NORMAL_CACHE_ENTRY,
            );
            let path = fixture.path(&name);
            let accepted = cached_response(url).unwrap();
            accepted.lease.accept().unwrap();
            let handle = lock(accepted.lease.clone()).unwrap();
            let pending = cached_response(url).unwrap();
            let mut info = Info {
                kind: NORMAL_CACHE_ENTRY | SPARSE_CACHE_ENTRY,
                ..Info::default()
            };
            let update = |info: &Info, flags| {
                SetUrlCacheEntryInfoA(source, std::ptr::from_ref(info).cast(), flags)
            };
            assert_eq!(update(&info, CACHE_ENTRY_ATTRIBUTE_FC), TRUE);
            assert_eq!(pending.lease.accept(), Err(err::ERROR_NOT_SUPPORTED));
            assert_eq!(accepted.lease.verify(), Err(err::ERROR_NOT_SUPPORTED));
            assert_eq!(lock(accepted.lease.clone()), Err(err::ERROR_NOT_SUPPORTED));
            assert_eq!(cached_response(url).err(), Some(err::ERROR_NOT_SUPPORTED));
            info.kind = NORMAL_CACHE_ENTRY;
            info.expires = FILETIME::from_u64(126_227_808_000_000_000);
            assert_eq!(
                update(&info, CACHE_ENTRY_ATTRIBUTE_FC | CACHE_ENTRY_EXPTIME_FC),
                TRUE
            );
            assert_eq!(accepted.lease.verify(), Err(err::ERROR_FILE_NOT_FOUND));
            assert_eq!(pending.lease.accept(), Err(err::ERROR_FILE_NOT_FOUND));
            assert_eq!(cached_response(url).err(), Some(err::ERROR_FILE_NOT_FOUND));
            assert_eq!(defer_lock(&CACHE).entries.get(url).unwrap().hits, 2);
            drop(pending);
            drop(accepted);
            assert_eq!(DeleteUrlCacheEntryA(source), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SHARING_VIOLATION);
            assert!(path.is_file());
            assert_eq!(InternetUnlockRequestFile(handle), TRUE);
            assert!(!path.exists());
            assert_eq!(InternetUnlockRequestFile(handle), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn changed_backing_file_revokes_an_accepted_lease_and_is_preserved() {
        let _guard = INDEX.lock().unwrap();
        let fixture = FileFixture::new();
        let url = "http://cache.invalid/replaced";
        let key = CString::new(url).unwrap();
        unsafe {
            let name = file_entry(
                &fixture,
                url,
                HEADER,
                FILETIME::default(),
                NORMAL_CACHE_ENTRY,
            );
            let path = fixture.path(&name);
            assert_eq!(cache_snapshot(url, 3), Err(err::ERROR_INVALID_DATA));
            assert_eq!(
                cache_snapshot(url, 4).unwrap(),
                (name.clone(), b"A\0BC".to_vec())
            );
            assert_eq!(cache_snapshot(url, 0).unwrap(), (name, Vec::new()));
            let response = cached_response(url).unwrap();
            response.lease.accept().unwrap();
            // Mutate only this fixture, outside guest sharing APIs, to
            // exercise verification of a once-valid descriptor.
            std::fs::write(&path, b"external edit").unwrap();
            assert_eq!(cache_snapshot(url, 0), Err(err::ERROR_INVALID_DATA));
            assert_eq!(cache_snapshot(url, 64), Err(err::ERROR_INVALID_DATA));
            assert_eq!(response.lease.verify(), Err(err::ERROR_INVALID_DATA));
            assert_eq!(lock(response.lease.clone()), Err(err::ERROR_INVALID_DATA));
            drop(response);
            assert_eq!(cached_response(url).err(), Some(err::ERROR_INVALID_DATA));
            assert_eq!(DeleteUrlCacheEntryA(key.as_ptr().cast()), TRUE);
            assert_eq!(std::fs::read(path).unwrap(), b"external edit");
        }
    }
}
