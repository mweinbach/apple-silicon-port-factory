//! Native unit tests for `pmp530` (`mf!MFCreatePMPHost`).

use super::*;
use crate::com::{com_call_add_ref, com_call_qi, com_call_slot, com_call_slot_raw};
use crate::kernel32::file::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile};
use crate::kernel32::memory::{
    GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
    MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE,
};
use crate::kernel32::threads::{
    CloseHandle, CreateEventW, OpenEventW, OpenSemaphoreW, ReleaseSemaphore, WaitForSingleObject,
};
use crate::misc::mf::source_resolver::IID_RESOLVER;
use crate::misc::mfplat::IID_IMFAttributes;
use crate::strings::to_wide_z;
use crate::types::{
    err, E_FAIL, FALSE, HANDLE, INVALID_HANDLE_VALUE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const EVENT_ALL_ACCESS: u32 = 0x001f_0003;
const SEMAPHORE_ALL_ACCESS: u32 = 0x001f_0003;
const FILE_MAP_ALL_ACCESS: u32 = 0x000f_001f;
const QUEUE_BYTES: u32 = 4096;
const QUEUE_SIZE_OFFSET: usize = 0x1c;
const HR_FILE_NOT_FOUND: HRESULT = ((err::ERROR_FILE_NOT_FOUND & 0xffff) | 0x8007_0000) as HRESULT;
const BOGUS: Guid = guid("12345678-9abc-4def-9123-456789abcdef");

#[repr(C)]
struct MockServerLock {
    vtbl: *const usize,
    refs: AtomicU32,
    addref_calls: AtomicU32,
    release_calls: AtomicU32,
    lock_calls: AtomicU32,
    unlock_calls: AtomicU32,
    addref_zero: AtomicBool,
    shutdown_during_lock: AtomicUsize,
    nested_shutdown: AtomicI32,
    refs_after_nested_shutdown: AtomicU32,
    on_addref: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

unsafe extern "win64" fn mock_qi(this: Object, iid: *const Guid, out: Out) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if iid.is_null() {
        return E_INVALIDARG;
    }
    if iid.read_unaligned() == IID_IUnknown {
        out.write_unaligned(this);
        mock_add_ref(this);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn mock_add_ref(this: Object) -> u32 {
    let lock = &*(this as *const MockServerLock);
    lock.addref_calls.fetch_add(1, Ordering::AcqRel);
    let hook = lock
        .on_addref
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(hook) = hook {
        hook();
    }
    if lock.addref_zero.load(Ordering::Acquire) {
        return 0;
    }
    lock.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mock_release(this: Object) -> u32 {
    let lock = &*(this as *const MockServerLock);
    lock.release_calls.fetch_add(1, Ordering::AcqRel);
    lock.refs.fetch_sub(1, Ordering::AcqRel) - 1
}

unsafe extern "win64" fn mock_lock(this: Object) -> HRESULT {
    let lock = &*(this as *const MockServerLock);
    lock.lock_calls.fetch_add(1, Ordering::AcqRel);
    let host = lock.shutdown_during_lock.load(Ordering::Acquire) as Object;
    if !host.is_null() {
        let hr = com_call_slot(host, 6, 0, 0, 0);
        lock.nested_shutdown.store(hr, Ordering::Release);
        lock.refs_after_nested_shutdown
            .store(lock.refs.load(Ordering::Acquire), Ordering::Release);
    }
    E_FAIL
}

unsafe extern "win64" fn mock_unlock(this: Object) -> HRESULT {
    let lock = &*(this as *const MockServerLock);
    lock.unlock_calls.fetch_add(1, Ordering::AcqRel);
    S_OK
}

fn mock_lock_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mock_qi as *const () as usize,
            mock_add_ref as *const () as usize,
            mock_release as *const () as usize,
            mock_lock as *const () as usize,
            mock_unlock as *const () as usize,
        ]
    })
}

impl MockServerLock {
    fn new() -> Box<Self> {
        Box::new(Self {
            vtbl: mock_lock_vtable(),
            refs: AtomicU32::new(1),
            addref_calls: AtomicU32::new(0),
            release_calls: AtomicU32::new(0),
            lock_calls: AtomicU32::new(0),
            unlock_calls: AtomicU32::new(0),
            addref_zero: AtomicBool::new(false),
            shutdown_during_lock: AtomicUsize::new(0),
            nested_shutdown: AtomicI32::new(E_FAIL),
            refs_after_nested_shutdown: AtomicU32::new(0),
            on_addref: Mutex::new(None),
        })
    }

    fn as_ptr(&self) -> Object {
        (self as *const Self) as Object
    }

    fn assert_balanced(&self) {
        assert_eq!(self.refs.load(Ordering::Acquire), 1);
        assert_eq!(
            self.addref_calls.load(Ordering::Acquire),
            self.release_calls.load(Ordering::Acquire)
        );
    }
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(h: HANDLE) -> Self {
        assert!(!h.is_null(), "expected non-null Win32 handle");
        Self(h)
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct QueueFixture {
    prefix_w: Vec<u16>,
    write_w: Vec<u16>,
    read_w: Vec<u16>,
    _header: Option<OwnedHandle>,
    _section: Option<OwnedHandle>,
}

impl QueueFixture {
    unsafe fn new(tag: &str, header_signaled: Option<bool>, with_mapping: bool) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let prefix = format!(
            "pmp530_host_test_{}_{}_{}",
            std::process::id(),
            tag,
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let q = format!("{prefix}/SessionToEngine");
        let header_w = to_wide_z(&format!("{q}/header"));
        let header = header_signaled.map(|sig| {
            OwnedHandle::new(CreateEventW(
                null_mut(),
                TRUE,
                if sig { TRUE } else { FALSE },
                header_w.as_ptr(),
            ))
        });
        let section = if with_mapping {
            let q_w = to_wide_z(&q);
            let h = OwnedHandle::new(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                PAGE_READWRITE,
                0,
                QUEUE_BYTES,
                q_w.as_ptr(),
            ));
            let view = MapViewOfFile(h.0, FILE_MAP_ALL_ACCESS, 0, 0, QUEUE_BYTES as usize);
            assert!(!view.is_null());
            view.cast::<u8>()
                .add(QUEUE_SIZE_OFFSET)
                .cast::<u32>()
                .write_unaligned(QUEUE_BYTES);
            assert_eq!(UnmapViewOfFile(view), TRUE);
            Some(h)
        } else {
            None
        };
        Self {
            prefix_w: to_wide_z(&prefix),
            write_w: to_wide_z(&format!("{q}/write")),
            read_w: to_wide_z(&format!("{q}/read")),
            _header: header,
            _section: section,
        }
    }

    unsafe fn open_write(&self) -> Option<OwnedHandle> {
        let h = OpenEventW(EVENT_ALL_ACCESS, FALSE, self.write_w.as_ptr());
        (!h.is_null()).then(|| OwnedHandle(h))
    }

    unsafe fn open_read(&self) -> Option<OwnedHandle> {
        let h = OpenSemaphoreW(SEMAPHORE_ALL_ACCESS, FALSE, self.read_w.as_ptr());
        (!h.is_null()).then(|| OwnedHandle(h))
    }
}

unsafe fn create_object_call(
    host: Object,
    clsid: *const Guid,
    stream: Object,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    com_call_slot_raw(
        host,
        5,
        &[clsid as u64, stream as u64, iid as u64, out as u64],
    )
    .expect("CreateObjectByCLSID slot") as HRESULT
}

#[test]
fn create_rejects_bad_args_missing_or_unsignaled_header_and_zero_addref() {
    let sentinel = 0xdead_beef_1234_5678usize as Object;
    unsafe {
        let fx_missing = QueueFixture::new("missing", None, false);
        let lock = MockServerLock::new();
        let empty = [0u16];

        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), fx_missing.prefix_w.as_ptr(), null_mut()),
            E_POINTER
        );
        let mut out = sentinel;
        assert_eq!(
            MFCreatePMPHost(null_mut(), fx_missing.prefix_w.as_ptr(), &mut out),
            E_INVALIDARG
        );
        assert_eq!(MFCreatePMPHost(lock.as_ptr(), null(), &mut out), E_INVALIDARG);
        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), empty.as_ptr(), &mut out),
            E_INVALIDARG
        );
        // Output overlapping the server lock object itself is rejected before AddRef.
        assert_eq!(
            MFCreatePMPHost(
                lock.as_ptr(),
                fx_missing.prefix_w.as_ptr(),
                lock.as_ptr().cast()
            ),
            E_INVALIDARG
        );
        assert_eq!(lock.addref_calls.load(Ordering::Acquire), 0);
        assert_eq!(out, sentinel);

        // Missing /header event fails with ERROR_FILE_NOT_FOUND and releases lock.
        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), fx_missing.prefix_w.as_ptr(), &mut out),
            HR_FILE_NOT_FOUND
        );
        assert_eq!(out, sentinel);
        assert_eq!(lock.addref_calls.load(Ordering::Acquire), 1);
        lock.assert_balanced();

        // Unsignaled /header event fails immediately without blocking.
        let fx_unsig = QueueFixture::new("unsig", Some(false), true);
        let lock_unsig = MockServerLock::new();
        assert_eq!(
            MFCreatePMPHost(lock_unsig.as_ptr(), fx_unsig.prefix_w.as_ptr(), &mut out),
            E_FAIL
        );
        assert_eq!(out, sentinel);
        assert!(fx_unsig.open_write().is_none() && fx_unsig.open_read().is_none());
        assert_eq!(lock_unsig.addref_calls.load(Ordering::Acquire), 1);
        lock_unsig.assert_balanced();

        // Server lock AddRef returning 0 fails with E_POINTER and skips Release.
        let fx_zero = QueueFixture::new("zero_addref", Some(true), true);
        let lock_zero = MockServerLock::new();
        lock_zero.addref_zero.store(true, Ordering::Release);
        assert_eq!(
            MFCreatePMPHost(lock_zero.as_ptr(), fx_zero.prefix_w.as_ptr(), &mut out),
            E_POINTER
        );
        assert_eq!(out, sentinel);
        assert_eq!(lock_zero.addref_calls.load(Ordering::Acquire), 1);
        assert_eq!(lock_zero.release_calls.load(Ordering::Acquire), 0);
        assert!(fx_zero.open_write().is_none() && fx_zero.open_read().is_none());
    }
}

#[test]
fn signaled_header_missing_mapping_and_reentrant_shutdown() {
    let sentinel = 0xfeed_face_0000_0001usize as Object;
    unsafe {
        let fx = QueueFixture::new("nomap", Some(true), false);
        let lock = MockServerLock::new();
        let mut host = null_mut();
        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), fx.prefix_w.as_ptr(), &mut host),
            S_OK
        );
        assert!(!host.is_null());
        assert_eq!(lock.refs.load(Ordering::Acquire), 2);
        assert!(fx.open_write().is_none() && fx.open_read().is_none());

        // Reentrant Shutdown during LockProcess succeeds while active call pins ServerLock.
        lock.shutdown_during_lock
            .store(host as usize, Ordering::Release);
        assert_eq!(com_call_slot(host, 3, 0, 0, 0), S_OK);
        assert_eq!(lock.nested_shutdown.load(Ordering::Acquire), S_OK);
        assert_eq!(lock.refs_after_nested_shutdown.load(Ordering::Acquire), 2);
        assert_eq!(lock.lock_calls.load(Ordering::Acquire), 1);
        lock.assert_balanced();

        // Post-Shutdown calls return MF_E_SHUTDOWN without touching the mock lock.
        assert_eq!(com_call_slot(host, 3, 0, 0, 0), MF_E_SHUTDOWN);
        assert_eq!(com_call_slot(host, 4, 0, 0, 0), MF_E_SHUTDOWN);
        let mut created = sentinel;
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), &IID_RESOLVER, &mut created),
            MF_E_SHUTDOWN
        );
        assert_eq!(created, sentinel);
        assert_eq!(lock.lock_calls.load(Ordering::Acquire), 1);
        assert_eq!(lock.unlock_calls.load(Ordering::Acquire), 0);

        // Repeated Shutdown is idempotent.
        assert_eq!(com_call_slot(host, 6, 0, 0, 0), S_OK);
        assert_eq!(com_call_release(host), 0);
        lock.assert_balanced();
    }
}

#[test]
fn full_queue_identity_services_delegation_and_lifecycle() {
    let sentinel = 0xdead_beef_cafe_0002usize as Object;
    unsafe {
        let fx = QueueFixture::new("full", Some(true), true);
        let lock = MockServerLock::new();
        let mut host = null_mut();
        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), fx.prefix_w.as_ptr(), &mut host),
            S_OK
        );
        assert!(!host.is_null());
        assert_eq!(lock.refs.load(Ordering::Acquire), 2);

        // Queue sync objects exist with expected initial states.
        let ev_write = fx.open_write().expect("/write event created");
        assert_eq!(WaitForSingleObject(ev_write.0, 0), WAIT_OBJECT_0);
        assert_eq!(WaitForSingleObject(ev_write.0, 0), WAIT_OBJECT_0);
        drop(ev_write);

        let sem_read = fx.open_read().expect("/read semaphore created");
        assert_eq!(WaitForSingleObject(sem_read.0, 0), WAIT_TIMEOUT);
        let mut prev = -1i32;
        assert_eq!(ReleaseSemaphore(sem_read.0, 1, &mut prev), TRUE);
        assert_eq!(prev, 0);
        assert_eq!(WaitForSingleObject(sem_read.0, 0), WAIT_OBJECT_0);
        drop(sem_read);

        // QI identity and offset layout (IMFGetService at -8, canonical IUnknown/Host/Internal at 0).
        let mut unk = null_mut();
        let mut host2 = null_mut();
        let mut internal = null_mut();
        let mut get_svc = null_mut();
        assert_eq!(com_call_qi(host, &IID_IUnknown, &mut unk), S_OK);
        assert_eq!(com_call_qi(host, &HOST, &mut host2), S_OK);
        assert_eq!(com_call_qi(host, &INTERNAL, &mut internal), S_OK);
        assert_eq!(com_call_qi(host, &IID_IMFGetService, &mut get_svc), S_OK);
        assert_eq!(unk, host);
        assert_eq!(host2, host);
        assert_eq!(internal, host);
        assert_eq!(get_svc.wrapping_byte_add(size_of::<usize>()), host);

        let mut unk_from_svc = null_mut();
        assert_eq!(com_call_qi(get_svc, &IID_IUnknown, &mut unk_from_svc), S_OK);
        assert_eq!(unk_from_svc, host);

        let mut bad = sentinel;
        assert_eq!(com_call_qi(host, &BOGUS, &mut bad), E_NOINTERFACE);
        assert!(bad.is_null());
        assert_eq!(com_call_slot(host, 0, (&HOST as *const Guid) as u64, 0, 0), E_POINTER);
        assert_eq!(com_call_slot(host, 0, 0, (&mut bad as Out) as u64, 0), E_POINTER);

        // Shared refcount across host and IMFGetService vtables.
        assert_eq!(com_call_add_ref(host), 7);
        assert_eq!(com_call_release(get_svc), 6);

        // IMFGetService::GetService(MF_PMP_SERVICE, ...).
        let mut svc_host = null_mut();
        let mut svc_internal = null_mut();
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                (&SERVICE as *const Guid) as u64,
                (&HOST as *const Guid) as u64,
                (&mut svc_host as Out) as u64
            ),
            S_OK
        );
        assert_eq!(svc_host, host);
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                (&SERVICE as *const Guid) as u64,
                (&INTERNAL as *const Guid) as u64,
                (&mut svc_internal as Out) as u64
            ),
            S_OK
        );
        assert_eq!(svc_internal, host);

        bad = sentinel;
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                (&BOGUS as *const Guid) as u64,
                (&HOST as *const Guid) as u64,
                (&mut bad as Out) as u64
            ),
            E_NOINTERFACE
        );
        assert!(bad.is_null());
        bad = sentinel;
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                (&SERVICE as *const Guid) as u64,
                (&BOGUS as *const Guid) as u64,
                (&mut bad as Out) as u64
            ),
            E_NOINTERFACE
        );
        assert!(bad.is_null());
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                (&SERVICE as *const Guid) as u64,
                (&HOST as *const Guid) as u64,
                0
            ),
            E_POINTER
        );
        assert_eq!(
            com_call_slot(
                get_svc,
                3,
                0,
                (&HOST as *const Guid) as u64,
                (&mut bad as Out) as u64
            ),
            E_POINTER
        );

        // GetSession (slot 8) and unsupported slot 7.
        let mut session = sentinel;
        assert_eq!(com_call_slot(internal, 8, 0, 0, 0), E_INVALIDARG);
        assert_eq!(
            com_call_slot(internal, 8, (&mut session as Out) as u64, 0, 0),
            E_POINTER
        );
        assert_eq!(session, sentinel);
        assert_eq!(com_call_slot(internal, 7, 0, 0, 0), E_NOTIMPL);

        // LockProcess / UnlockProcess delegation.
        assert_eq!(com_call_slot(host, 3, 0, 0, 0), S_OK);
        assert_eq!(com_call_slot(host, 4, 0, 0, 0), S_OK);
        assert_eq!(lock.lock_calls.load(Ordering::Acquire), 1);
        assert_eq!(lock.unlock_calls.load(Ordering::Acquire), 1);

        for ptr in [svc_internal, svc_host, unk_from_svc, get_svc, host2, unk] {
            assert!(com_call_release(ptr) >= 2);
        }

        // Shutdown detaches lock immediately but keeps sync objects until final Release.
        assert_eq!(com_call_slot(internal, 6, 0, 0, 0), S_OK);
        lock.assert_balanced();
        assert!(fx.open_write().is_some() && fx.open_read().is_some());
        assert_eq!(com_call_release(internal), 1);
        assert_eq!(com_call_release(host), 0);
        assert!(fx.open_write().is_none() && fx.open_read().is_none());
        lock.assert_balanced();

        // Final Release without explicit Shutdown also releases lock and sync objects.
        let fx2 = QueueFixture::new("rel_only", Some(true), true);
        let lock2 = MockServerLock::new();
        let mut host_rel = null_mut();
        assert_eq!(
            MFCreatePMPHost(lock2.as_ptr(), fx2.prefix_w.as_ptr(), &mut host_rel),
            S_OK
        );
        assert!(fx2.open_write().is_some() && fx2.open_read().is_some());
        assert_eq!(com_call_release(host_rel), 0);
        assert!(fx2.open_write().is_none() && fx2.open_read().is_none());
        lock2.assert_balanced();
    }
}

#[test]
fn create_object_activates_source_resolver_and_audio_renderer() {
    let sentinel = 0xdead_beef_0000_0003usize as Object;
    unsafe {
        let fx = QueueFixture::new("create_obj", Some(true), false);
        let lock = MockServerLock::new();
        let mut host = null_mut();
        assert_eq!(
            MFCreatePMPHost(lock.as_ptr(), fx.prefix_w.as_ptr(), &mut host),
            S_OK
        );

        // Argument validation and unsupported CLSID.
        let mut obj = sentinel;
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), &IID_RESOLVER, null_mut()),
            E_POINTER
        );
        assert_eq!(
            create_object_call(host, null(), null_mut(), &IID_RESOLVER, &mut obj),
            E_POINTER
        );
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), null(), &mut obj),
            E_POINTER
        );
        assert_eq!(
            create_object_call(host, &BOGUS, null_mut(), &IID_IUnknown, &mut obj),
            E_NOTIMPL
        );
        assert_eq!(obj, sentinel);

        // Source resolver: reject bogus IID or non-null stream, accept IID_RESOLVER and IUnknown.
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), &BOGUS, &mut obj),
            E_NOINTERFACE
        );
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, lock.as_ptr(), &IID_RESOLVER, &mut obj),
            E_NOINTERFACE
        );
        assert_eq!(obj, sentinel);

        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), &IID_RESOLVER, &mut obj),
            S_OK
        );
        assert!(!obj.is_null() && obj != sentinel);
        let mut unk = null_mut();
        assert_eq!(com_call_qi(obj, &IID_IUnknown, &mut unk), S_OK);
        assert_eq!(unk, obj);
        assert_eq!(com_call_release(unk), 1);
        assert_eq!(com_call_release(obj), 0);

        obj = null_mut();
        assert_eq!(
            create_object_call(host, &SOURCE_RESOLVER, null_mut(), &IID_IUnknown, &mut obj),
            S_OK
        );
        assert!(!obj.is_null());
        assert_eq!(com_call_release(obj), 0);

        // Audio renderer activate: reject stream/bogus IID, accept IMFActivate / IMFAttributes.
        obj = sentinel;
        assert_eq!(
            create_object_call(host, &AUDIO_ACTIVATE, lock.as_ptr(), &IID_IMFActivate, &mut obj),
            E_NOTIMPL
        );
        assert_eq!(
            create_object_call(host, &AUDIO_ACTIVATE, null_mut(), &BOGUS, &mut obj),
            E_NOINTERFACE
        );
        assert_eq!(obj, sentinel);

        assert_eq!(
            create_object_call(host, &AUDIO_ACTIVATE, null_mut(), &IID_IMFActivate, &mut obj),
            S_OK
        );
        assert!(!obj.is_null() && obj != sentinel);
        let mut val = 0u32;
        assert_eq!(
            com_call_slot(obj, 21, (&BOGUS as *const Guid) as u64, 742, 0),
            S_OK
        );
        assert_eq!(
            com_call_slot(
                obj,
                7,
                (&BOGUS as *const Guid) as u64,
                (&mut val as *mut u32) as u64,
                0
            ),
            S_OK
        );
        assert_eq!(val, 742);
        let mut attrs = null_mut();
        assert_eq!(com_call_qi(obj, &IID_IMFAttributes, &mut attrs), S_OK);
        assert_eq!(com_call_release(attrs), 1);
        assert_eq!(com_call_release(obj), 0);

        obj = null_mut();
        assert_eq!(
            create_object_call(host, &AUDIO_ACTIVATE, null_mut(), &IID_IMFAttributes, &mut obj),
            S_OK
        );
        assert!(!obj.is_null());
        assert_eq!(com_call_release(obj), 0);

        // Shutdown blocks further activations.
        assert_eq!(com_call_slot(host, 6, 0, 0, 0), S_OK);
        obj = sentinel;
        assert_eq!(
            create_object_call(host, &AUDIO_ACTIVATE, null_mut(), &IID_IMFActivate, &mut obj),
            MF_E_SHUTDOWN
        );
        assert_eq!(obj, sentinel);
        assert_eq!(com_call_release(host), 0);
        lock.assert_balanced();
    }
}

#[test]
fn revoked_or_replaced_output_during_addref_rolls_back_cleanly() {
    let sentinel = 0xdead_beef_0000_0004usize as Object;
    unsafe {
        // 1. Output page revoked via VirtualProtect(PAGE_READONLY) during AddRef.
        let fx_ro = QueueFixture::new("revoked_ro", Some(true), true);
        let lock_ro = MockServerLock::new();
        let page = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        assert!(!page.is_null());
        page.cast::<Object>().write_unaligned(sentinel);
        let page_addr = page as usize;
        *lock_ro.on_addref.lock().unwrap() = Some(Box::new(move || {
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(page_addr as *mut c_void, 4096, PAGE_READONLY, &mut old),
                0
            );
        }));
        assert_eq!(
            MFCreatePMPHost(lock_ro.as_ptr(), fx_ro.prefix_w.as_ptr(), page.cast()),
            E_POINTER
        );
        assert_eq!(page.cast::<Object>().read_unaligned(), sentinel);
        assert_eq!(lock_ro.addref_calls.load(Ordering::Acquire), 1);
        lock_ro.assert_balanced();
        assert!(fx_ro.open_write().is_none() && fx_ro.open_read().is_none());
        assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

        // 2. Output page freed and replaced via VirtualFree + VirtualAlloc during AddRef.
        let fx_vm = QueueFixture::new("replaced_vm", Some(true), true);
        let lock_vm = MockServerLock::new();
        let vm_page = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        assert!(!vm_page.is_null());
        let vm_addr = vm_page as usize;
        let remapped = Arc::new(AtomicUsize::new(0));
        let remapped_hook = Arc::clone(&remapped);
        let sentinel_bits = sentinel as usize;
        *lock_vm.on_addref.lock().unwrap() = Some(Box::new(move || {
            assert_ne!(VirtualFree(vm_addr as *mut c_void, 0, MEM_RELEASE), 0);
            let next = VirtualAlloc(
                vm_addr as *mut c_void,
                4096,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            if !next.is_null() {
                next.cast::<Object>()
                    .write_unaligned(sentinel_bits as Object);
                remapped_hook.store(next as usize, Ordering::Release);
            }
        }));
        assert_eq!(
            MFCreatePMPHost(lock_vm.as_ptr(), fx_vm.prefix_w.as_ptr(), vm_page.cast()),
            E_POINTER
        );
        let next = remapped.load(Ordering::Acquire) as *mut c_void;
        if !next.is_null() {
            assert_eq!(next.cast::<Object>().read_unaligned(), sentinel);
            assert_ne!(VirtualFree(next, 0, MEM_RELEASE), 0);
        }
        assert_eq!(lock_vm.addref_calls.load(Ordering::Acquire), 1);
        lock_vm.assert_balanced();
        assert!(fx_vm.open_write().is_none() && fx_vm.open_read().is_none());

        // 3. Output heap slot freed and reused (ABA) via HeapFree + HeapAlloc during AddRef.
        let fx_heap = QueueFixture::new("replaced_heap", Some(true), true);
        let lock_heap = MockServerLock::new();
        let heap = GetProcessHeap();
        let slot = HeapAlloc(heap, 0, size_of::<Object>());
        assert!(!slot.is_null());
        let heap_addr = heap as usize;
        let slot_addr = slot as usize;
        let fresh = Arc::new(AtomicUsize::new(0));
        let fresh_hook = Arc::clone(&fresh);
        *lock_heap.on_addref.lock().unwrap() = Some(Box::new(move || {
            assert_ne!(
                HeapFree(heap_addr as *mut c_void, 0, slot_addr as *mut c_void),
                0
            );
            let next = HeapAlloc(heap_addr as *mut c_void, 0, size_of::<Object>());
            if !next.is_null() {
                next.cast::<Object>()
                    .write_unaligned(sentinel_bits as Object);
                fresh_hook.store(next as usize, Ordering::Release);
            }
        }));
        assert_eq!(
            MFCreatePMPHost(lock_heap.as_ptr(), fx_heap.prefix_w.as_ptr(), slot.cast()),
            E_POINTER
        );
        let next = fresh.load(Ordering::Acquire) as *mut c_void;
        if !next.is_null() {
            assert_eq!(next.cast::<Object>().read_unaligned(), sentinel);
            assert_ne!(HeapFree(heap, 0, next), 0);
        }
        assert_eq!(lock_heap.addref_calls.load(Ordering::Acquire), 1);
        lock_heap.assert_balanced();
        assert!(fx_heap.open_write().is_none() && fx_heap.open_read().is_none());
    }
}
