//! Process-local shared-memory event queue opener for `mf.dll!MFCreatePMPHost`.
//!
//! # Static factual ABI evidence (AMD64 retail Windows 11 `10.0.22621.382`)
//! - `mfcore.dll` `CPMPHost::OpenEventQueue` (`0x75adc`) builds
//!   `Q = prefix + L"/SessionToEngine"` and calls `CSharedMsgWriteQueue::Init` (`0x7698c`).
//! - `CSharedMsgQueue::OpenHeaderEvent` (`0x5c1c4`) opens `Q + L"/header"` with
//!   `EVENT_ALL_ACCESS` (`0x1f0003`), `bInheritHandle = FALSE`.
//! - `CSharedMemory::Open` (`0x76d1c`) opens `Q` via `OpenFileMappingW(0xf001f, FALSE, Q)`.
//! - `CSharedMemory::Map` (`0x76a84`) maps `0x28` bytes, reads the `DWORD` total byte count
//!   at offset `+0x1c`, unmaps the probe view (`CSharedMemory::Unmap`, `0x76b34`), and remaps
//!   the exact total size with `FILE_MAP_ALL_ACCESS` (`0xf001f`).
//! - `CSharedMsgQueue::OpenWriteEvent` (`0x5bf98`) opens or creates `Q + L"/write"` as a
//!   manual-reset, initially signaled event (`0x1f0003`).
//! - `CSharedMsgQueue::OpenReadSem` (`0x5c0a8`) opens or creates `Q + L"/read"` as a
//!   semaphore with initial count `0` and maximum count `0x7fffffff` (`0x1f0003`).
//!
//! # Scope, Safety Invariants, and Support Limits
//! - Strictly clear-content, caller-created, process-local queue resources only; no protected
//!   content, DRM, or out-of-process `mfpmp.exe` hosting.
//! - Unlike retail `CSharedMsgWriteQueue::Init` (which creates `/header` on miss and waits
//!   `INFINITE`), [`open`] requires the caller-created `Q + "/header"` event to already exist
//!   and already be signaled (zero-timeout check), rejecting immediately with `E_FAIL` when
//!   unsignaled so a single-process caller can never deadlock.
//! - All four kernel object references (`/header`, section `Q`, `/write`, `/read`) are held
//!   privately as `Arc<dyn KObject>` pinned via `KObject::on_handle_open` / `on_handle_close`
//!   rather than long-lived guest `HANDLE`s. Guests cannot close or reuse `Queue`'s kernel
//!   object references, while named objects remain alive in `handles::named_objects()` until
//!   `Queue` drops (on `Shutdown` or last `Release`) and unwind cleanly on any partial failure.
//! - The mapping is a private shared alias of a writable, non-executable
//!   guest pagefile section. Neither the handle nor the view is guest-closable.
//! - CPMPHost::OpenEventQueue logs a missing section but returns S_OK
//!   (0x16ce4a -> 0x75ba8 -> 0x75bc4). In that case only the header is held.

use crate::handles::{self, Event, KObject, Semaphore};
use crate::kernel32::file::{MappingObj, SectionAlias};
use crate::types::{err, E_FAIL, E_INVALIDARG, HRESULT};
use std::sync::{Arc, Mutex};

const HEADER_MAP_SIZE: usize = 0x28;
const HEADER_TOTAL_BYTES_OFFSET: usize = 0x1c;
const MAX_QUEUE_BYTES: usize = 16 * 1024 * 1024;
const MAX_READ_SEMAPHORE_COUNT: i32 = 0x7fff_ffff;

pub(super) struct Queue {
    memory: Mutex<Option<(SectionAlias, PrivateKObject)>>,
    _header: PrivateKObject,
    _signals: Option<(PrivateKObject, PrivateKObject)>,
}

impl Queue {
    pub(super) fn close_memory(&self) {
        let old = self.memory.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old);
    }
}

fn hresult_from_win32(code: u32) -> HRESULT {
    ((code & 0xffff) | 0x8007_0000) as HRESULT
}

/// Private kernel-object ownership reference pinned via `KObject::on_handle_open` /
/// `on_handle_close`, without exposing a guest-closable entry in the handle table.
struct PrivateKObject(Arc<dyn KObject>);

impl PrivateKObject {
    fn acquire(obj: Arc<dyn KObject>) -> Self {
        obj.on_handle_open();
        Self(obj)
    }
}

impl Drop for PrivateKObject {
    fn drop(&mut self) {
        self.0.on_handle_close();
    }
}

// Pin by name before releasing the namespace lock, without publishing a
// transient guest handle. The name table holds MappingObj, not MappingGrant.
fn open_section(name: &str) -> Result<Option<PrivateKObject>, HRESULT> {
    let names = crate::thread::defer_lock(handles::named_objects());
    let Some(obj) = names.get(name).filter(|o| o.has_open_handles()) else {
        return Ok(None);
    };
    if !obj.as_any().is::<MappingObj>() {
        return Err(hresult_from_win32(err::ERROR_INVALID_HANDLE));
    }
    Ok(Some(PrivateKObject::acquire(Arc::clone(obj))))
}

/// Opens an existing named `Event` (matching `OpenEventW(0x1f0003, FALSE, name)`) and
/// requires it to already be signaled with a zero-timeout check (`try_take`).
fn open_signaled_header_event(name: &str) -> Result<PrivateKObject, HRESULT> {
    let guard = {
        let mut names = crate::thread::defer_lock(handles::named_objects());
        let existing = match names.get(name) {
            Some(obj) if obj.has_open_handles() => Arc::clone(obj),
            Some(_) => {
                names.remove(name);
                return Err(hresult_from_win32(err::ERROR_FILE_NOT_FOUND));
            }
            None => return Err(hresult_from_win32(err::ERROR_FILE_NOT_FOUND)),
        };
        if !existing.as_any().is::<Event>() {
            return Err(hresult_from_win32(err::ERROR_INVALID_HANDLE));
        }
        // Pin `open_handles` while still holding `named_objects()` so a concurrent
        // guest `CloseHandle` cannot unregister the event before we own a reference.
        PrivateKObject::acquire(existing)
    };
    let Some(ev) = guard.0.as_any().downcast_ref::<Event>() else {
        return Err(hresult_from_win32(err::ERROR_INVALID_HANDLE));
    };
    if !ev.try_take() {
        return Err(E_FAIL);
    }
    Ok(guard)
}

/// Opens an existing named `T` or creates and registers a new one atomically under
/// `handles::named_objects()`, returning a private reference with `open_handles` incremented.
fn open_or_create_named<T: KObject>(
    name: String,
    make: impl FnOnce(String) -> Arc<T>,
) -> Result<PrivateKObject, HRESULT> {
    let mut names = crate::thread::defer_lock(handles::named_objects());
    if let Some(existing) = names.get(&name) {
        if existing.has_open_handles() {
            if existing.as_any().is::<T>() {
                return Ok(PrivateKObject::acquire(Arc::clone(existing)));
            }
            return Err(hresult_from_win32(err::ERROR_INVALID_HANDLE));
        }
        names.remove(&name);
    }
    let obj: Arc<dyn KObject> = make(name.clone());
    let guard = PrivateKObject::acquire(Arc::clone(&obj));
    names.insert(name, obj);
    Ok(guard)
}

pub(super) fn open(prefix: &[u16]) -> Result<Queue, HRESULT> {
    if prefix.is_empty() || prefix.len() > 232 || prefix.contains(&0) {
        return Err(E_INVALIDARG);
    }
    let prefix = String::from_utf16(prefix).map_err(|_| E_INVALIDARG)?;
    let name = format!("{prefix}/SessionToEngine");
    let header = open_signaled_header_event(&format!("{name}/header"))?;
    let Some(section) = open_section(&name)? else {
        return Ok(Queue {
            memory: Mutex::new(None),
            _header: header,
            _signals: None,
        });
    };
    let mapping = section
        .0
        .as_any()
        .downcast_ref::<MappingObj>()
        .ok_or(E_INVALIDARG)?;
    let alias = |len| {
        mapping
            .writable_pagefile_alias(len)
            .map_err(hresult_from_win32)
    };
    let total = alias(HEADER_MAP_SIZE)?
        .read_word(HEADER_TOTAL_BYTES_OFFSET)
        .ok_or(E_INVALIDARG)?;
    if !(HEADER_MAP_SIZE..=MAX_QUEUE_BYTES).contains(&(total as usize)) {
        return Err(E_INVALIDARG);
    }
    let view = alias(total as usize)?;
    if view.read_word(HEADER_TOTAL_BYTES_OFFSET) != Some(total) {
        return Err(E_INVALIDARG);
    }
    let write_name = format!("{name}/write");
    let read_name = format!("{name}/read");
    // 4. Open or create `Q + "/write"` manual-reset, initially signaled event.
    let write =
        open_or_create_named::<Event>(write_name, |n| Arc::new(Event::new(true, true, Some(n))))?;

    // 5. Open or create `Q + "/read"` semaphore (initial = 0, max = 0x7fffffff).
    let read = open_or_create_named::<Semaphore>(read_name, |n| {
        Arc::new(Semaphore::new(0, MAX_READ_SEMAPHORE_COUNT, Some(n)))
    })?;

    Ok(Queue {
        memory: Mutex::new(Some((view, section))),
        _header: header,
        _signals: Some((write, read)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::{file, memory};
    use crate::teb;
    use crate::types::{FALSE, HANDLE};
    use std::ffi::c_void;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000f_001f;

    impl Queue {
        fn view(&self) -> (usize, usize) {
            self.memory.lock().unwrap().as_ref().unwrap().0.range()
        }

        fn is_view_live(&self) -> bool {
            self.memory
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(view, _)| {
                    view.read_word(HEADER_TOTAL_BYTES_OFFSET) == Some(view.range().1 as u32)
                })
        }
    }

    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, CreateSemaphoreW, OpenEventW, OpenSemaphoreW, ReleaseSemaphore,
        WaitForSingleObject,
    };
    use crate::strings::{to_wide, to_wide_z};
    use crate::types::{INVALID_HANDLE_VALUE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU64, Ordering};

    const EVENT_ALL_ACCESS: u32 = 0x001f_0003;
    const SEMAPHORE_ALL_ACCESS: u32 = 0x001f_0003;

    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn new(h: HANDLE) -> Self {
            assert!(!h.is_null(), "expected non-null Win32 handle");
            Self(h)
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn unique_prefix(tag: &str) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("pmp530_queue_test_{}_{}_{}", std::process::id(), tag, id)
    }

    unsafe fn create_named_event(name: &str, manual: bool, initial: bool) -> OwnedHandle {
        let wide = to_wide_z(name);
        OwnedHandle::new(CreateEventW(
            null_mut(),
            if manual { TRUE } else { FALSE },
            if initial { TRUE } else { FALSE },
            wide.as_ptr(),
        ))
    }

    unsafe fn create_named_section_with_total(
        name: &str,
        protect: u32,
        backing_bytes: u32,
        header_total_bytes: Option<u32>,
    ) -> OwnedHandle {
        let wide = to_wide_z(name);
        let h = OwnedHandle::new(file::CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            null_mut(),
            protect,
            0,
            backing_bytes,
            wide.as_ptr(),
        ));
        if let Some(total) = header_total_bytes {
            let view = file::MapViewOfFile(h.raw(), FILE_MAP_ALL_ACCESS, 0, 0, HEADER_MAP_SIZE);
            assert!(!view.is_null(), "failed to seed section header");
            view.cast::<u8>()
                .add(HEADER_TOTAL_BYTES_OFFSET)
                .cast::<u32>()
                .write_unaligned(total);
            assert_eq!(file::UnmapViewOfFile(view), TRUE);
        }
        h
    }

    #[test]
    fn open_success_creates_write_read_holds_privately_and_releases_on_drop() {
        let prefix = unique_prefix("ok");
        let q = format!("{prefix}/SessionToEngine");
        let h_name = format!("{q}/header");
        let w_name = format!("{q}/write");
        let r_name = format!("{q}/read");
        let prefix_w = to_wide(&prefix);

        unsafe {
            let h_header = create_named_event(&h_name, true, true);
            let h_sec =
                create_named_section_with_total(&q, memory::PAGE_READWRITE, 8192, Some(0x1000));

            let live_before = handles::live_count();
            let queue = open(&prefix_w).expect("valid queue must open");
            assert_eq!(
                handles::live_count(),
                live_before,
                "Queue must retain private references without leaving guest handles in the table"
            );
            assert_eq!(queue.view().1, 0x1000);
            assert!(queue.is_view_live());
            let view_base = queue.view().0;

            // Q + "/write" created as manual-reset, initially signaled event.
            let w_wide = to_wide_z(&w_name);
            let w_probe = OwnedHandle::new(OpenEventW(EVENT_ALL_ACCESS, FALSE, w_wide.as_ptr()));
            assert_eq!(WaitForSingleObject(w_probe.raw(), 0), WAIT_OBJECT_0);
            assert_eq!(
                WaitForSingleObject(w_probe.raw(), 0),
                WAIT_OBJECT_0,
                "write event must be manual-reset"
            );
            drop(w_probe);

            // Q + "/read" created as semaphore with initial count 0 and max 0x7fffffff.
            let r_wide = to_wide_z(&r_name);
            let r_probe =
                OwnedHandle::new(OpenSemaphoreW(SEMAPHORE_ALL_ACCESS, FALSE, r_wide.as_ptr()));
            assert_eq!(WaitForSingleObject(r_probe.raw(), 0), WAIT_TIMEOUT);
            let mut prev = -1i32;
            assert_eq!(ReleaseSemaphore(r_probe.raw(), 1, &mut prev), TRUE);
            assert_eq!(prev, 0);
            assert_eq!(
                ReleaseSemaphore(r_probe.raw(), MAX_READ_SEMAPHORE_COUNT, &mut prev),
                FALSE
            );
            assert_eq!(
                ReleaseSemaphore(r_probe.raw(), MAX_READ_SEMAPHORE_COUNT - 1, &mut prev),
                TRUE
            );
            assert_eq!(prev, 1);
            drop(r_probe);

            // Even after the caller closes its own handles, Queue keeps all four objects alive.
            drop(h_header);
            drop(h_sec);

            let h_wide = to_wide_z(&h_name);
            let q_wide = to_wide_z(&q);
            let h_reopen = OpenEventW(EVENT_ALL_ACCESS, FALSE, h_wide.as_ptr());
            assert!(!h_reopen.is_null());
            assert_eq!(CloseHandle(h_reopen), TRUE);
            let sec_reopen = file::OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, q_wide.as_ptr());
            assert!(!sec_reopen.is_null());
            assert_eq!(CloseHandle(sec_reopen), TRUE);

            // Dropping Queue unmaps the view and unregisters all four named objects.
            drop(queue);
            assert!(file::mapped_file_path_at(view_base).is_none());
            assert!(memory::allocation_generation(view_base).is_none());

            assert!(OpenEventW(EVENT_ALL_ACCESS, FALSE, h_wide.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert!(file::OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, q_wide.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert!(OpenEventW(EVENT_ALL_ACCESS, FALSE, w_wide.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert!(OpenSemaphoreW(SEMAPHORE_ALL_ACCESS, FALSE, r_wide.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn open_rejects_bad_prefix_missing_or_unsignaled_header_immediately() {
        unsafe {
            // Interior NUL rejected.
            let bad_nul = [b'a' as u16, 0, b'b' as u16];
            assert_eq!(open(&bad_nul).err(), Some(E_INVALIDARG));

            // Missing header event returns HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) without creating it.
            let p_missing = unique_prefix("missing_hdr");
            let p_missing_w = to_wide(&p_missing);
            assert_eq!(
                open(&p_missing_w).err(),
                Some(hresult_from_win32(err::ERROR_FILE_NOT_FOUND))
            );
            let hdr_missing_w = to_wide_z(&format!("{p_missing}/SessionToEngine/header"));
            assert!(OpenEventW(EVENT_ALL_ACCESS, FALSE, hdr_missing_w.as_ptr()).is_null());
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // Unsignaled header event rejects immediately without creating /write or /read.
            let p_unsig = unique_prefix("unsig_hdr");
            let q_unsig = format!("{p_unsig}/SessionToEngine");
            let _h_unsig = create_named_event(&format!("{q_unsig}/header"), true, false);
            let _sec_unsig = create_named_section_with_total(
                &q_unsig,
                memory::PAGE_READWRITE,
                4096,
                Some(0x100),
            );
            let p_unsig_w = to_wide(&p_unsig);
            assert_eq!(open(&p_unsig_w).err(), Some(E_FAIL));
            let w_unsig_w = to_wide_z(&format!("{q_unsig}/write"));
            let r_unsig_w = to_wide_z(&format!("{q_unsig}/read"));
            assert!(OpenEventW(EVENT_ALL_ACCESS, FALSE, w_unsig_w.as_ptr()).is_null());
            assert!(OpenSemaphoreW(SEMAPHORE_ALL_ACCESS, FALSE, r_unsig_w.as_ptr()).is_null());

            // Auto-reset signaled header consumes its signal once; second open immediately rejects.
            let p_auto = unique_prefix("auto_hdr");
            let q_auto = format!("{p_auto}/SessionToEngine");
            let _h_auto = create_named_event(&format!("{q_auto}/header"), false, true);
            let p_auto_w = to_wide(&p_auto);
            let disconnected = open(&p_auto_w).unwrap();
            assert!(!disconnected.is_view_live());
            assert_eq!(open(&p_auto_w).err(), Some(E_FAIL));

            // Wrong object type at Q + "/header" returns ERROR_INVALID_HANDLE.
            let p_wrong = unique_prefix("wrong_hdr");
            let h_wrong_w = to_wide_z(&format!("{p_wrong}/SessionToEngine/header"));
            let _sem = OwnedHandle::new(CreateSemaphoreW(null_mut(), 1, 1, h_wrong_w.as_ptr()));
            let p_wrong_w = to_wide(&p_wrong);
            assert_eq!(
                open(&p_wrong_w).err(),
                Some(hresult_from_win32(err::ERROR_INVALID_HANDLE))
            );
        }
    }

    #[test]
    fn open_missing_section_access_denied_and_partial_failure_raii() {
        unsafe {
            // A host without a section retains the header but creates no signals.
            let p_nosec = unique_prefix("nosec");
            let q_nosec = format!("{p_nosec}/SessionToEngine");
            let h_nosec_name = format!("{q_nosec}/header");
            let h_nosec = create_named_event(&h_nosec_name, true, true);
            let live_before = handles::live_count();
            let disconnected = open(&to_wide(&p_nosec)).unwrap();
            assert!(disconnected._signals.is_none() && !disconnected.is_view_live());
            assert_eq!(handles::live_count(), live_before);
            drop(h_nosec);
            let h_nosec_w = to_wide_z(&h_nosec_name);
            drop(OwnedHandle::new(OpenEventW(
                EVENT_ALL_ACCESS,
                FALSE,
                h_nosec_w.as_ptr(),
            )));
            drop(disconnected);
            assert!(
                OpenEventW(EVENT_ALL_ACCESS, FALSE, h_nosec_w.as_ptr()).is_null(),
                "final release retires the disconnected header"
            );

            // Read-only section rejected with ERROR_ACCESS_DENIED.
            let p_ro = unique_prefix("ro_sec");
            let q_ro = format!("{p_ro}/SessionToEngine");
            let _h_ro = create_named_event(&format!("{q_ro}/header"), true, true);
            let _sec_ro = create_named_section_with_total(&q_ro, memory::PAGE_READONLY, 4096, None);
            assert_eq!(
                open(&to_wide(&p_ro)).err(),
                Some(hresult_from_win32(err::ERROR_ACCESS_DENIED))
            );

            // Failure at Q + "/read" (type collision with an Event) must roll back newly created
            // Q + "/write", the mapped view, and all private references.
            let p_fail_read = unique_prefix("fail_read");
            let q_fail_read = format!("{p_fail_read}/SessionToEngine");
            let _h_fr = create_named_event(&format!("{q_fail_read}/header"), true, true);
            let _sec_fr = create_named_section_with_total(
                &q_fail_read,
                memory::PAGE_READWRITE,
                4096,
                Some(0x100),
            );
            let _bad_read = create_named_event(&format!("{q_fail_read}/read"), true, false);
            let live_before_fr = handles::live_count();
            assert_eq!(
                open(&to_wide(&p_fail_read)).err(),
                Some(hresult_from_win32(err::ERROR_INVALID_HANDLE))
            );
            assert_eq!(handles::live_count(), live_before_fr);
            let w_fr_w = to_wide_z(&format!("{q_fail_read}/write"));
            assert!(
                OpenEventW(EVENT_ALL_ACCESS, FALSE, w_fr_w.as_ptr()).is_null(),
                "newly created /write event must be cleaned up when /read fails"
            );
        }
    }

    #[test]
    fn open_enforces_header_size_bounds_0x28_to_16mib() {
        unsafe {
            let check_case = |tag: &str, backing: u32, header_total: u32, expect_ok: bool| {
                let p = unique_prefix(tag);
                let q = format!("{p}/SessionToEngine");
                let _h = create_named_event(&format!("{q}/header"), true, true);
                let _s = create_named_section_with_total(
                    &q,
                    memory::PAGE_READWRITE,
                    backing,
                    Some(header_total),
                );
                let res = open(&to_wide(&p));
                if expect_ok {
                    let queue = res.unwrap_or_else(|hr| {
                        panic!("{tag}: expected Ok for total={header_total:#x}, got {hr:#x}")
                    });
                    assert_eq!(queue.view().1, header_total as usize);
                    let base = queue.view().0;
                    drop(queue);
                    assert!(file::mapped_file_path_at(base).is_none());
                } else {
                    assert_eq!(
                        res.err(),
                        Some(E_INVALIDARG),
                        "{tag}: expected E_INVALIDARG for total={header_total:#x}"
                    );
                }
            };

            check_case("zero", 4096, 0, false);
            check_case("too_small", 4096, 0x27, false);
            check_case("exact_min", 4096, 0x28, true);
            check_case("exceeds_section", 4096, 8192, false);
            check_case(
                "exact_max",
                MAX_QUEUE_BYTES as u32,
                MAX_QUEUE_BYTES as u32,
                true,
            );
            check_case(
                "over_max",
                (MAX_QUEUE_BYTES + 4096) as u32,
                (MAX_QUEUE_BYTES + 1) as u32,
                false,
            );
        }
    }

    #[test]
    fn open_attaches_to_preexisting_write_and_read_without_clobbering_state() {
        let prefix = unique_prefix("preexisting");
        let q = format!("{prefix}/SessionToEngine");
        unsafe {
            let h_header = create_named_event(&format!("{q}/header"), true, true);
            let h_sec =
                create_named_section_with_total(&q, memory::PAGE_READWRITE, 4096, Some(0x100));
            // Pre-create /write as unsignaled and /read with initial count 2.
            let h_write = create_named_event(&format!("{q}/write"), true, false);
            let r_wide = to_wide_z(&format!("{q}/read"));
            let h_read = OwnedHandle::new(CreateSemaphoreW(null_mut(), 2, 10, r_wide.as_ptr()));

            let queue = open(&to_wide(&prefix)).expect("open with pre-existing write/read");
            assert_eq!(
                WaitForSingleObject(h_write.raw(), 0),
                WAIT_TIMEOUT,
                "pre-existing unsignaled /write event must keep its state"
            );
            assert_eq!(WaitForSingleObject(h_read.raw(), 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_read.raw(), 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h_read.raw(), 0), WAIT_TIMEOUT);

            drop(h_header);
            drop(h_sec);
            drop(h_write);
            drop(h_read);
            drop(queue);
        }
    }

    #[test]
    fn private_alias_survives_guest_unmap_and_shutdown_preserves_sync_objects() {
        let prefix = unique_prefix("private");
        let q = format!("{prefix}/SessionToEngine");
        unsafe {
            let _event = create_named_event(&format!("{q}/header"), true, true);
            let section =
                create_named_section_with_total(&q, memory::PAGE_READWRITE, 4096, Some(4096));
            let queue = open(&to_wide(&prefix)).unwrap();
            let base = queue.view().0;
            assert_eq!(file::UnmapViewOfFile(base as *const c_void), FALSE);
            let guest = file::MapViewOfFile(section.raw(), FILE_MAP_ALL_ACCESS, 0, 0, 4096);
            assert!(!guest.is_null());
            assert_ne!(guest as usize, base);
            guest
                .cast::<u8>()
                .add(HEADER_TOTAL_BYTES_OFFSET)
                .cast::<u32>()
                .write_unaligned(256);
            assert!(!queue.is_view_live());
            guest
                .cast::<u8>()
                .add(HEADER_TOTAL_BYTES_OFFSET)
                .cast::<u32>()
                .write_unaligned(4096);
            assert!(queue.is_view_live());
            assert_eq!(file::UnmapViewOfFile(guest), TRUE);
            queue.close_memory();
            assert!(!queue.is_view_live());
            let name = to_wide_z(&format!("{q}/write"));
            drop(OwnedHandle::new(OpenEventW(
                EVENT_ALL_ACCESS,
                FALSE,
                name.as_ptr(),
            )));
            drop(queue);
            assert!(OpenEventW(EVENT_ALL_ACCESS, FALSE, name.as_ptr()).is_null());
        }
    }

    #[test]
    fn drop_preserves_last_error_and_queue_moves_across_threads() {
        let prefix = unique_prefix("send_sync");
        let q = format!("{prefix}/SessionToEngine");
        unsafe {
            let _h_header = create_named_event(&format!("{q}/header"), true, true);
            let _h_sec =
                create_named_section_with_total(&q, memory::PAGE_READWRITE, 4096, Some(0x80));
            let queue = open(&to_wide(&prefix)).expect("open succeeds");
            let base = queue.view().0;

            std::thread::scope(|s| {
                let q_ref: &Queue = &queue;
                s.spawn(move || {
                    assert!(q_ref.is_view_live());
                });
            });

            std::thread::spawn(move || {
                teb::set_last_error(0x1234);
                drop(queue);
                assert_eq!(teb::last_error(), 0x1234);
            })
            .join()
            .expect("worker thread completed");

            assert!(file::mapped_file_path_at(base).is_none());
        }
    }
}
