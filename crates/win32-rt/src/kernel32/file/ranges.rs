//! Process-local byte-range locks, adapted from Wine 12.0-rc2
//! server/fd.c (lock_fd, unlock_fd), dlls/kernelbase/file.c and
//! dlls/ntdll/unix/file.c. Copyright 2000, 2003 Alexandre Julliard,
//! 1993 Erik Bos and John Burton, 1996, 2004 Alexandre Julliard,
//! 2003 Eric Pouech. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Locks belong to an open Windows file object, while arbitration happens
//! on the backing inode. No host advisory locks are taken. A duplicate
//! shares the owner. A second open via another link has a distinct owner.

use super::*;
use std::sync::{mpsc, RwLock, RwLockReadGuard};

pub(super) const VIOLATION: u32 = 33; // ERROR_LOCK_VIOLATION
const NOT_LOCKED: u32 = 158; // ERROR_NOT_LOCKED
const FAIL_IMMEDIATELY: u32 = 1;
const EXCLUSIVE: u32 = 2;
const OVERLAPPED_FILE: u32 = 0x4000_0000;

#[derive(Default)]
pub(super) struct Owner {
    handles: AtomicUsize,
    pub(super) position: Mutex<()>,
}

#[derive(Default)]
pub(super) struct State(RwLock<Ledger>, AtomicUsize);

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ByteRangeLocks").finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(super) struct Ledger {
    held: Vec<Claim>,
    queue: VecDeque<Waiter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    start: u64,
    length: u64,
}

impl Region {
    fn new(start: u64, length: u64) -> Result<Self, u32> {
        let range = Self { start, length };
        if range.end() > (1u128 << 64) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(range)
    }

    fn end(self) -> u128 {
        // A zero-length lock occupies the point at its own offset. Keep
        // the supplied length for an exact matching UnlockFile.
        self.start as u128 + self.length.max(1) as u128
    }

    fn overlaps(self, other: Self) -> bool {
        (self.start as u128) < other.end() && (other.start as u128) < self.end()
    }
}

#[derive(Clone, Copy)]
struct Claim {
    owner: usize,
    region: Region,
    exclusive: bool,
}

struct Waiter {
    claim: Claim,
    handle: usize,
    tid: u32,
    ov: usize,
    sync_id: u64,
    reply: Reply,
    pending: PendingIo,
}

enum Reply {
    Blocking(mpsc::SyncSender<usize>),
    Async(Arc<IoCompletionBinding>),
    Native(pending::NativeCompletion),
}

impl Waiter {
    fn finish(self, status: usize) {
        self.pending.finish();
        match self.reply {
            Reply::Native(completion) => completion.deliver(status, 0, false),
            Reply::Blocking(tx) => {
                let _ = tx.send(status);
            }
            Reply::Async(binding) => unsafe {
                complete_overlapped_binding(
                    Some(&binding),
                    self.ov as *mut OVERLAPPED,
                    status,
                    0,
                    false,
                );
            },
        }
    }
}

impl Ledger {
    fn conflicts(&self, claim: Claim) -> bool {
        self.held.iter().any(|lock| {
            lock.region.overlaps(claim.region)
                && (claim.exclusive || lock.exclusive && lock.owner != claim.owner)
        })
    }

    // Grant in arrival order. A blocked request for one region must not
    // prevent progress on a disjoint one. Never publish under this lock.
    fn grant(&mut self) -> Vec<Waiter> {
        let mut ready = Vec::new();
        let mut i = 0;
        while i < self.queue.len() {
            if self.conflicts(self.queue[i].claim) {
                i += 1;
            } else {
                let waiter = self.queue.remove(i).unwrap();
                self.held.push(waiter.claim);
                ready.push(waiter);
            }
        }
        ready
    }

    fn cancel(&mut self, matches: impl Fn(&Waiter) -> bool) -> Vec<Waiter> {
        let mut canceled = Vec::new();
        let mut i = 0;
        while i < self.queue.len() {
            if matches(&self.queue[i]) {
                canceled.push(self.queue.remove(i).unwrap());
            } else {
                i += 1;
            }
        }
        canceled
    }
}

fn id(file: &FileObj) -> usize {
    // FileObj is pinned by its handle (or the current operation's Arc).
    // The last handle removes all claims before the object can be freed.
    file as *const FileObj as usize
}

fn state(file: &FileObj) -> Option<&State> {
    file.share.as_ref()?.ranges.as_deref()
}

impl Owner {
    pub(super) fn opened(&self) {
        self.handles.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn closed(&self, file: &FileObj) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        let Some(state) = state(file) else { return };
        let mut ledger = state.0.write().unwrap();
        if self.handles.load(Ordering::Acquire) != 0 {
            return;
        }
        let owner = id(file);
        let canceled = ledger.cancel(|w| w.claim.owner == owner);
        ledger.held.retain(|lock| lock.owner != owner);
        let ready = ledger.grant();
        state.1.store(ledger.held.len(), Ordering::Release);
        drop(ledger);
        for waiter in canceled {
            waiter.finish(STATUS_CANCELLED);
        }
        for waiter in ready {
            waiter.finish(STATUS_SUCCESS);
        }
    }
}

pub(super) fn cancel(file: &FileObj, handle: HANDLE, ov: Option<usize>, tid: Option<u32>) -> usize {
    let Some(state) = state(file) else { return 0 };
    let canceled = state.0.write().unwrap().cancel(|w| {
        w.claim.owner == id(file)
            && w.handle == handle as usize
            && ov.is_none_or(|p| p == w.ov)
            && tid.is_none_or(|t| t == w.tid && !matches!(w.reply, Reply::Blocking(_)))
    });
    let count = canceled.len();
    for waiter in canceled {
        waiter.finish(STATUS_CANCELLED);
    }
    count
}

fn lockable(file: &FileObj) -> Result<&State, u32> {
    if file.kind != FileKind::Disk {
        return Err(err::ERROR_INVALID_FUNCTION);
    }
    if file.access & (GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | FILE_READ_DATA | FILE_WRITE_DATA)
        == 0
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let Some(state) = state(file) else {
        log::warn!("LockFile requires a shared guest regular-file descriptor");
        return Err(err::ERROR_NOT_SUPPORTED);
    };
    Ok(state)
}

unsafe fn lock(
    handle: HANDLE,
    start: u64,
    length: u64,
    flags: u32,
    ov: *mut OVERLAPPED,
    mut native: Option<pending::NativeCompletion>,
) -> Result<(), u32> {
    let file = get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let state = lockable(&file)?;
    let claim = Claim {
        owner: id(&file),
        region: Region::new(start, length)?,
        exclusive: flags & EXCLUSIVE != 0,
    };
    // Never reinterpret a 16-byte IO_STATUS_BLOCK as a Win32 OVERLAPPED.
    // Use its address strictly as a cancellation key.
    let tag = native.as_ref().map_or(ov as usize, |n| n.iosb);
    let asynchronous = file.flags & OVERLAPPED_FILE != 0 && tag != 0;
    let mut ledger = state.0.write().unwrap();
    if file.range_owner.handles.load(Ordering::Acquire) == 0 {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if !ledger.conflicts(claim) {
        ledger
            .held
            .try_reserve(1)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        ledger.held.push(claim);
        state.1.store(ledger.held.len(), Ordering::Release);
        drop(ledger);
    } else {
        if flags & FAIL_IMMEDIATELY != 0 {
            return Err(VIOLATION);
        }
        ledger
            .queue
            .try_reserve(1)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let (reply, wait, sync_id) = if asynchronous {
            file.completion.io_event.reset();
            let reply = if let Some(completion) = native.take() {
                Reply::Native(completion)
            } else {
                prepare_overlapped_pending(ov);
                Reply::Async(file.completion_binding())
            };
            (reply, None, 0)
        } else {
            let (tx, rx) = mpsc::sync_channel(1);
            (Reply::Blocking(tx), Some(rx), pending::next_sync_id())
        };
        let _sync_guard = if sync_id != 0 {
            let ranges_arc = file.share.as_ref().and_then(|s| s.ranges.clone());
            ranges_arc.map(|state_arc| {
                pending::register_sync_io(
                    (tag != 0).then_some(tag),
                    Arc::new(move || {
                        let canceled = state_arc.0.write().unwrap().cancel(|w| w.sync_id == sync_id);
                        let did_cancel = !canceled.is_empty();
                        for waiter in canceled {
                            waiter.finish(STATUS_CANCELLED);
                        }
                        did_cancel
                    }),
                )
            })
        } else {
            None
        };
        ledger.queue.push_back(Waiter {
            claim,
            handle: handle as usize,
            tid: teb::thread_id(),
            ov: tag,
            sync_id,
            reply,
            pending: PendingIo::begin(),
        });
        drop(ledger);
        let Some(rx) = wait else {
            return Err(err::ERROR_IO_PENDING);
        };
        if rx.recv() != Ok(STATUS_SUCCESS) {
            return Err(ERROR_OPERATION_ABORTED);
        }
    }
    if let Some(completion) = native {
        completion.deliver(STATUS_SUCCESS, 0, true);
    } else if asynchronous {
        complete_overlapped_binding(Some(&file.completion), ov, STATUS_SUCCESS, 0, true);
    } else if !ov.is_null() {
        complete_overlapped(ov, STATUS_SUCCESS, 0);
    }
    Ok(())
}

fn unlock(handle: HANDLE, start: u64, length: u64) -> Result<(), u32> {
    let file = get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let state = lockable(&file)?;
    let region = Region::new(start, length)?;
    let mut ledger = state.0.write().unwrap();
    // Repeated shared grants require repeated unlocks. If this owner
    // acquired an exclusive lock and then a shared lock, remove the first.
    let at = ledger
        .held
        .iter()
        .position(|item| item.owner == id(&file) && item.region == region)
        .ok_or(NOT_LOCKED)?;
    ledger.held.remove(at);
    let ready = ledger.grant();
    state.1.store(ledger.held.len(), Ordering::Release);
    drop(ledger);
    for waiter in ready {
        waiter.finish(STATUS_SUCCESS);
    }
    Ok(())
}

pub(super) fn access(
    file: &FileObj,
    off: Option<u64>,
    length: usize,
    writing: bool,
) -> Result<Option<RwLockReadGuard<'_, Ledger>>, u32> {
    if length == 0 {
        return Ok(None);
    }
    if file.kind == FileKind::Disk && file.share.is_some() {
        // Opening a metadata-only handle may require a readable host fd.
        // That descriptor must never let a caller bypass a conflicting lock.
        let required = if writing {
            GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA
        } else {
            GENERIC_READ | FILE_READ_DATA
        };
        if file.access & (GENERIC_ALL | required) == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    let Some(state) = state(file) else {
        return Ok(None);
    };
    if state.1.load(Ordering::Acquire) == 0 {
        return Ok(None);
    }
    let ledger = state.0.read().unwrap();
    if !ledger.held.is_empty() {
        let start = match off {
            Some(u64::MAX) if writing => file_size(file)?,
            Some(value) => value,
            None if writing && file.append => file_size(file)?,
            None => {
                let pos = unsafe { libc::lseek(file.fd(), 0, libc::SEEK_CUR) };
                if pos < 0 {
                    return Err(errno_to_win32(last_errno()));
                }
                pos as u64
            }
        };
        let region = Region::new(start, length as u64)?;
        if ledger.held.iter().any(|lock| {
            lock.region.overlaps(region)
                && (if lock.exclusive {
                    lock.owner != id(file)
                } else {
                    writing
                })
        }) {
            return Err(VIOLATION);
        }
    }
    Ok(Some(ledger))
}

pub(super) fn transfer(
    file: &FileObj,
    off: Option<u64>,
    length: usize,
    writing: bool,
    op: impl FnOnce() -> std::io::Result<usize>,
) -> Result<usize, u32> {
    let _position = (file.kind == FileKind::Disk && (off.is_none() || off == Some(u64::MAX)))
        .then(|| file.range_owner.position.lock().unwrap());
    let _guard = access(file, off, length, writing)?;
    op().map_err(|e| io_err(&e))
}

fn value(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

unsafe fn offset(ov: *mut OVERLAPPED, reserved: u32, write: bool) -> Result<u64, u32> {
    if reserved != 0 || ov.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if super::super::memory::inaccessible(ov as usize, std::mem::size_of::<OVERLAPPED>(), write)
        .is_some()
    {
        return Err(err::ERROR_NOACCESS);
    }
    if write {
        let event = std::ptr::addr_of!((*ov).h_event).read_unaligned() as usize & !1;
        if event != 0 && handles::get_as::<Event>(event as HANDLE).is_none() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
    }
    Ok(read_ov_offset(ov))
}

pub(crate) unsafe fn acquire_native(
    handle: HANDLE, file: &FileObj, start: u64, length: u64, flags: u32,
    event: Option<Arc<Event>>, iosb: *mut u8, context: *mut c_void,
) -> Result<(), u32> {
    let completion = pending::NativeCompletion::new(file, iosb, event, std::ptr::null(), context);
    lock(handle, start, length, flags, std::ptr::null_mut(), Some(completion))
}

pub(super) unsafe fn acquire(
    handle: HANDLE,
    low: u32,
    high: u32,
    len_low: u32,
    len_high: u32,
) -> BOOL {
    file_io_result(lock(
        handle,
        value(low, high),
        value(len_low, len_high),
        FAIL_IMMEDIATELY | EXCLUSIVE,
        std::ptr::null_mut(),
        None,
    ))
}

pub(super) unsafe fn acquire_ex(
    handle: HANDLE,
    flags: u32,
    reserved: u32,
    len_low: u32,
    len_high: u32,
    ov: *mut OVERLAPPED,
) -> BOOL {
    if flags & !(FAIL_IMMEDIATELY | EXCLUSIVE) != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    file_io_result(
        offset(ov, reserved, true)
            .and_then(|start| lock(handle, start, value(len_low, len_high), flags, ov, None)),
    )
}

pub(super) fn release(handle: HANDLE, low: u32, high: u32, len_low: u32, len_high: u32) -> BOOL {
    file_io_result(unlock(handle, value(low, high), value(len_low, len_high)))
}

pub(super) unsafe fn release_ex(
    handle: HANDLE,
    reserved: u32,
    len_low: u32,
    len_high: u32,
    ov: *mut OVERLAPPED,
) -> BOOL {
    file_io_result(
        offset(ov, reserved, false)
            .and_then(|start| unlock(handle, start, value(len_low, len_high))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    const RW: u32 = GENERIC_READ | GENERIC_WRITE;
    const FIRST: &str = r"Q:\range-fixture\first";
    const ALIAS: &str = r"Q:\range-fixture\alias";

    struct Fixture {
        root: PathBuf,
        _mount: path::tests::ScopedMountGuard,
    }
    impl Fixture {
        fn new(label: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("port-ranges-{label}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("first"), b"0123456789abcdef").unwrap();
            std::fs::hard_link(root.join("first"), root.join("alias")).unwrap();
            let _mount = path::tests::scoped_mount_for_test(r"Q:\range-fixture", &root);
            Self { root, _mount }
        }
        unsafe fn open(&self, path: &str, access: u32, flags: u32) -> HANDLE {
            let handle = CreateFileW(
                to_wide_z(path).as_ptr(),
                access,
                7,
                null_mut(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            );
            assert_ne!(
                handle,
                INVALID_HANDLE_VALUE,
                "open failed {}",
                teb::last_error()
            );
            handle
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn pending_locks_publish_one_completion_on_grant_cancel_or_close() {
        let fixture = Fixture::new("pending");
        unsafe {
            let held = fixture.open(FIRST, RW, 0);
            let pending = fixture.open(ALIAS, RW, OVERLAPPED_FILE);
            let port = CreateIoCompletionPort(pending, null_mut(), 0xaabb, 1);
            assert!(!port.is_null());
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut n = 0;
            let mut key = 0;
            let mut actual = null_mut();
            let tid = teb::thread_id();
            let event = Arc::new(Event::new(true, true, None));
            let ev = handles::insert(event.clone());
            ov.h_event = (ev as usize | 1) as HANDLE;
            assert_eq!(LockFile(held, 0, 0, 8, 0), TRUE);
            assert_eq!(LockFileEx(pending, EXCLUSIVE, 0, 8, 0, &mut ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(!event.try_take());
            assert_eq!(UnlockFile(held, 0, 0, 8, 0), TRUE);
            assert!(event.try_take());
            assert_eq!(
                GetOverlappedResultEx(pending, &mut ov, &mut n, 0, FALSE),
                TRUE
            );
            assert_eq!(n, 0);
            assert_eq!(UnlockFileEx(pending, 0, 8, 0, &mut ov), TRUE);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), WAIT_TIMEOUT);

            // Skip-on-success suppresses only an inline grant. The
            // deferred grants and cancellations below must still post.
            assert_eq!(SetFileCompletionNotificationModes(pending, 1), TRUE);
            ov.h_event = ev;
            event.reset();
            assert_eq!(LockFileEx(pending, EXCLUSIVE, 0, 8, 0, &mut ov), TRUE);
            assert!(event.try_take());
            assert_eq!(UnlockFileEx(pending, 0, 8, 0, &mut ov), TRUE);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), WAIT_TIMEOUT);
            ov.h_event = null_mut();
            assert!(handles::close(ev));
            for how in 0..3 {
                assert_eq!(LockFile(held, 0, 0, 8, 0), TRUE);
                assert_eq!(LockFileEx(pending, EXCLUSIVE, 0, 8, 0, &mut ov), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
                assert_eq!(load_ov_internal(&mut ov), STATUS_PENDING);
                assert!(thread_io_pending(tid));
                match how {
                    0 => assert_eq!(UnlockFile(held, 0, 0, 8, 0), TRUE),
                    1 => assert_eq!(CancelIoEx(pending, &mut ov), TRUE),
                    _ => assert!(handles::close(pending)),
                }
                let result = GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 3000);
                assert_eq!((n, key, actual), (0, 0xaabb, &mut ov as *mut OVERLAPPED));
                if how == 0 {
                    assert_eq!(result, TRUE);
                    assert_eq!(load_ov_internal(&mut ov), STATUS_SUCCESS);
                    assert_eq!(LockFile(held, 0, 0, 1, 0), FALSE);
                    assert_eq!(teb::last_error(), VIOLATION);
                    assert_eq!(UnlockFileEx(pending, 0, 8, 0, &mut ov), TRUE);
                } else {
                    assert_eq!(result, FALSE);
                    assert_eq!(teb::last_error(), ERROR_OPERATION_ABORTED);
                    assert_eq!(load_ov_internal(&mut ov), STATUS_CANCELLED);
                    assert_eq!(UnlockFile(held, 0, 0, 8, 0), TRUE);
                }
                assert!(!thread_io_pending(tid));
                assert_eq!(
                    GetQueuedCompletionStatus(port, &mut n, &mut key, &mut actual, 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), WAIT_TIMEOUT);
            }
            assert!(handles::close(held));
            assert!(handles::close(port));
        }
    }

    #[test]
    fn synchronous_wait_rechecks_on_unlock_and_nonintersecting_requests_progress() {
        let fixture = Fixture::new("sync");
        unsafe {
            let held = fixture.open(FIRST, RW, 0);
            let waiting = fixture.open(ALIAS, RW, 0);
            let pin = get_file(waiting).unwrap();
            let second = waiting as usize;
            assert_eq!(LockFile(held, 1, 0, 2, 0), TRUE);
            let thread = std::thread::spawn(move || {
                let mut ov: OVERLAPPED = std::mem::zeroed();
                ov.offset = 1;
                LockFileEx(second as HANDLE, EXCLUSIVE, 0, 2, 0, &mut ov)
            });
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let queued = loop {
                if !state(&pin).unwrap().0.read().unwrap().queue.is_empty() {
                    break true;
                }
                if std::time::Instant::now() >= limit || thread.is_finished() {
                    break false;
                }
                std::thread::yield_now();
            };
            let adjacent = LockFile(waiting, 3, 0, 1, 0);
            assert_eq!(UnlockFile(held, 1, 0, 2, 0), TRUE);
            assert_eq!(thread.join().unwrap(), TRUE);
            assert!(queued);
            assert_eq!(adjacent, TRUE);
            assert_eq!(LockFile(held, 1, 0, 2, 0), FALSE);
            assert_eq!(teb::last_error(), VIOLATION);
            assert!(handles::close(waiting));
            assert_eq!(LockFile(held, 1, 0, 2, 0), TRUE);
            assert!(handles::close(held));
        }
    }

    #[test]
    fn scatter_and_gather_reject_locked_data_before_guest_or_file_changes() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let fixture = Fixture::new("scatter");
        unsafe {
            let a = fixture.open(FIRST, RW, 0);
            let b = fixture.open(ALIAS, RW, 0x6000_0000);
            let file = get_file(b).unwrap();
            let mut page = Page([0xa7; 4096]);
            let segment = page.0.as_mut_ptr() as u64;
            assert_eq!(LockFile(a, 7, 0, 1, 0), TRUE);
            for reading in [true, false] {
                let status = scatter_gather_io(&file, reading, &segment, 4096, 0).unwrap_err();
                assert_eq!(status, 0xc000_0054);
                assert_eq!(ntstatus_to_win32_local(status), VIOLATION);
            }
            assert!(page.0.iter().all(|&v| v == 0xa7));
            assert_eq!(
                std::fs::read(fixture.root.join("first")).unwrap(),
                b"0123456789abcdef"
            );
            assert!(handles::close(a));
            assert_eq!(
                scatter_gather_io(&file, true, &segment, 4096, 0),
                Ok((STATUS_SUCCESS, 16))
            );
            assert_eq!(&page.0[..16], b"0123456789abcdef");
            assert_eq!(page.0[16], 0xa7);
            assert!(handles::close(b));
        }
    }

    #[test]
    fn point_locks_wrapped_bounds_flush_and_grant_errors() {
        let fixture = Fixture::new("bounds");
        unsafe {
            let a = fixture.open(FIRST, RW, 0);
            let b = fixture.open(ALIAS, GENERIC_READ, 0);
            let meta = fixture.open(FIRST, 0, 0);
            assert_eq!(LockFile(INVALID_HANDLE_VALUE, 0, 0, 1, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(LockFile(meta, 0, 0, 1, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let mut count = 42;
            let mut byte = 0xaau8;
            assert_eq!(
                ReadFile(
                    meta,
                    (&mut byte as *mut u8).cast(),
                    1,
                    &mut count,
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(
                (byte, count, teb::last_error()),
                (0xaa, 0, err::ERROR_ACCESS_DENIED)
            );
            set_err(0x4242);
            assert_eq!(FlushFileBuffers(a), TRUE);
            assert_eq!(teb::last_error(), 0x4242);
            assert_eq!(LockFile(a, 0, 0, 0, 0), TRUE);
            assert_eq!(teb::last_error(), 0x4242);
            assert_eq!(UnlockFile(a, 0, 0, 0, 0), TRUE);
            assert_eq!(teb::last_error(), 0x4242);
            assert!(flush_regular_file(&get_file(a).unwrap(), true).is_ok());
            assert_eq!(FlushFileBuffers(b), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            for (offset, length, expected) in [
                (10, 20, TRUE),
                (12, 10, FALSE),
                (5, 6, FALSE),
                (5, 5, TRUE),
                (100, 0, TRUE),
                (98, 4, FALSE),
                (90, 10, TRUE),
                (100, 10, FALSE),
            ] {
                assert_eq!(LockFile(a, offset, 0, length, 0), expected);
                if expected == FALSE {
                    assert_eq!(teb::last_error(), VIOLATION);
                }
            }
            assert_eq!(UnlockFile(a, 100, 0, 1, 0), FALSE);
            assert_eq!(teb::last_error(), NOT_LOCKED);
            assert_eq!(UnlockFile(a, 100, 0, 0, 0), TRUE);
            assert_eq!(UnlockFile(a, 10, 0, 10, 0), FALSE);
            assert_eq!(teb::last_error(), NOT_LOCKED);
            assert_eq!(UnlockFile(a, 10, 0, 20, 0), TRUE);
            assert_eq!(UnlockFile(a, 10, 0, 20, 0), FALSE);
            assert_eq!(teb::last_error(), NOT_LOCKED);
            assert_eq!(LockFile(a, 0, 0x1000_0000, 0, 0xf000_0000), TRUE);
            assert_eq!(LockFile(b, u32::MAX, u32::MAX, 1, 0), FALSE);
            assert_eq!(teb::last_error(), VIOLATION);
            assert_eq!(UnlockFile(a, 0, 0x1000_0000, 0, 0xf000_0000), TRUE);
            assert_eq!(LockFile(a, u32::MAX, u32::MAX, 2, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(LockFile(b, u32::MAX, u32::MAX, 1, 0), TRUE);
            assert_eq!(UnlockFile(b, u32::MAX, u32::MAX, 1, 0), TRUE);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            for (flags, reserved) in [(4, 0), (0, 1)] {
                assert_eq!(LockFileEx(a, flags, reserved, 1, 0, &mut ov), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(LockFileEx(a, 0, 0, 1, 0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(UnlockFileEx(a, 1, 1, 0, &mut ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            ov.h_event = b;
            assert_eq!(LockFileEx(a, 0, 0, 1, 0, &mut ov), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let native = wrap_owned_fd(
                File::open(fixture.root.join("first")).unwrap().into(),
                FileKind::Disk,
                String::new(),
                GENERIC_READ,
            );
            assert_eq!(LockFile(native, 0, 0, 1, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            for h in [a, b, meta, native] {
                assert!(handles::close(h));
            }
        }
    }

    #[test]
    fn shared_and_exclusive_locks_arbitrate_reads_writes_and_duplicate_lifetimes() {
        let fixture = Fixture::new("arbitration");
        unsafe {
            let a = fixture.open(FIRST, RW, 0);
            let b = fixture.open(ALIAS, RW, 0);
            let duplicate = handles::duplicate(a).unwrap();
            let pinned = get_file(a).unwrap();
            let mut raw = [0u8; 34];
            raw[0] = 0xab;
            raw[33] = 0xcd;
            let ov = raw.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            std::ptr::addr_of_mut!((*ov).offset).write_unaligned(4);
            assert_eq!(LockFileEx(a, EXCLUSIVE, 0, 4, 0, ov), TRUE);
            assert_eq!(LockFileEx(b, FAIL_IMMEDIATELY, 0, 4, 0, ov), FALSE);
            assert_eq!(teb::last_error(), VIOLATION);
            assert_eq!(UnlockFileEx(b, 0, 4, 0, ov), FALSE);
            assert_eq!(teb::last_error(), NOT_LOCKED);
            assert!(handles::close(a));
            let mut buf = [0xccu8; 5];
            let out = buf.as_mut_ptr().cast();
            let mut n = 99;
            assert_eq!(ReadFile(b, out, 5, &mut n, null_mut()), FALSE);
            assert_eq!((n, teb::last_error()), (0, VIOLATION));
            assert_eq!(buf, [0xcc; 5]);
            assert_eq!(ReadFile(b, out, 4, &mut n, null_mut()), TRUE);
            assert_eq!(&buf[..4], b"0123");
            assert_eq!(ReadFile(b, out, 1, &mut n, null_mut()), FALSE);
            assert_eq!((n, teb::last_error()), (0, VIOLATION));
            let data = b"qw".as_ptr().cast();
            assert_eq!(WriteFile(b, data, 2, &mut n, null_mut()), FALSE);
            assert_eq!((n, teb::last_error()), (0, VIOLATION));
            assert_eq!(WriteFile(duplicate, data, 2, &mut n, ov), TRUE);
            assert_eq!(LockFileEx(duplicate, FAIL_IMMEDIATELY, 0, 4, 0, ov), TRUE);
            assert_eq!(UnlockFileEx(duplicate, 0, 4, 0, ov), TRUE);
            assert_eq!(LockFileEx(b, FAIL_IMMEDIATELY, 0, 4, 0, ov), TRUE);
            assert_eq!(ReadFile(b, out, 2, &mut n, null_mut()), TRUE);
            assert_eq!(&buf[..2], b"qw");
            assert_eq!(WriteFile(duplicate, data, 2, &mut n, ov), FALSE);
            assert_eq!(teb::last_error(), VIOLATION);
            assert_eq!(UnlockFileEx(b, 0, 4, 0, ov), TRUE);
            assert_eq!(WriteFile(b, data, 2, &mut n, null_mut()), FALSE);
            assert_eq!(teb::last_error(), VIOLATION);
            assert!(handles::close(duplicate));
            assert!(state(&pinned).unwrap().0.read().unwrap().held.is_empty());
            assert_eq!(WriteFile(b, data, 2, &mut n, null_mut()), TRUE);
            assert_eq!(
                std::fs::read(fixture.root.join("first")).unwrap(),
                b"0123qwqw89abcdef"
            );
            assert_eq!((raw[0], raw[33]), (0xab, 0xcd));
            assert!(handles::close(b));
        }
    }
}
