//! Track outstanding file requests per issuing Windows thread. The pipe
//! reactor and directory watches can complete or cancel on other threads.
//! No handle-table lock or guest pointer is needed to answer the query.

use super::*;
use std::cell::RefCell;
use std::sync::atomic::AtomicU64;
use std::sync::Weak;

const NT_STATUS_SUCCESS: NTSTATUS = 0;
const NT_STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as NTSTATUS;
const NT_STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const NT_STATUS_OBJECT_TYPE_MISMATCH: NTSTATUS = 0xC000_0024u32 as NTSTATUS;
const NT_STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as NTSTATUS;

const FILE_SKIP_COMPLETION_PORT_ON_SUCCESS: u8 = 0x1;
const FILE_SKIP_SET_EVENT_ON_HANDLE: u8 = 0x2;

type Count = Arc<AtomicUsize>;
static COUNTS: OnceLock<Mutex<HashMap<u32, Weak<AtomicUsize>>>> = OnceLock::new();

type SyncCancelFn = Arc<dyn Fn() -> bool + Send + Sync>;

struct SyncEntry {
    id: u64,
    iosb: Option<usize>,
    cancel: SyncCancelFn,
}

static NEXT_SYNC_ID: AtomicU64 = AtomicU64::new(1);
static SYNC_IO: OnceLock<Mutex<HashMap<u32, Vec<SyncEntry>>>> = OnceLock::new();

pub(super) fn next_sync_id() -> u64 {
    NEXT_SYNC_ID.fetch_add(1, Ordering::Relaxed)
}

/// Unregisters a blocking synchronous I/O operation when the wait exits.
pub(super) struct SyncIoGuard {
    tid: u32,
    id: u64,
}

pub(super) fn register_sync_io(iosb: Option<usize>, cancel: SyncCancelFn) -> SyncIoGuard {
    let tid = teb::thread_id();
    let id = next_sync_id();
    let mut table = SYNC_IO
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    table.entry(tid).or_default().push(SyncEntry { id, iosb, cancel });
    SyncIoGuard { tid, id }
}

impl Drop for SyncIoGuard {
    fn drop(&mut self) {
        if let Some(table) = SYNC_IO.get() {
            let mut guard = table.lock().unwrap();
            if let Some(entries) = guard.get_mut(&self.tid) {
                entries.retain(|e| e.id != self.id);
                if entries.is_empty() {
                    guard.remove(&self.tid);
                }
            }
        }
    }
}

/// Cancel active blocking synchronous I/O on `tid`, optionally matching a
/// specific guest `IO_STATUS_BLOCK` / `OVERLAPPED` pointer address.
pub(crate) fn cancel_sync_io(tid: u32, iosb: Option<usize>) -> bool {
    let hooks: Vec<SyncCancelFn> = {
        let Some(table) = SYNC_IO.get() else {
            return false;
        };
        let guard = table.lock().unwrap();
        let Some(entries) = guard.get(&tid) else {
            return false;
        };
        entries
            .iter()
            .filter(|e| iosb.is_none_or(|target| e.iosb == Some(target)))
            .map(|e| Arc::clone(&e.cancel))
            .collect()
    };
    let mut cancelled = false;
    for hook in hooks {
        if hook() {
            cancelled = true;
        }
    }
    cancelled
}

/// Win32 `CancelSynchronousIo` helper backed by the same sync-I/O registry.
pub(super) fn cancel_sync_io_handle(h: HANDLE) -> BOOL {
    let Some(thread) = crate::kernel32::threads::thread_obj(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let tid = thread.tid.load(Ordering::Acquire) as u32;
    if cancel_sync_io(tid, None) {
        TRUE
    } else {
        set_err(err::ERROR_NOT_FOUND);
        FALSE
    }
}

const WAKE_WAITING: u8 = 0;
const WAKE_DONE: u8 = 1;
const WAKE_CANCELLED: u8 = 2;

/// Non-blocking pipe wakeup token for cancelling blocking `poll(2)` loops.
pub(super) struct SyncWake {
    state: AtomicU8,
    wake_r: i32,
    wake_w: i32,
}

impl SyncWake {
    pub(super) fn new() -> Option<Arc<Self>> {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return None;
        }
        for &fd in &fds {
            set_cloexec(fd);
            unsafe {
                let fl = libc::fcntl(fd, libc::F_GETFL);
                if fl >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                }
            }
        }
        Some(Arc::new(Self {
            state: AtomicU8::new(WAKE_WAITING),
            wake_r: fds[0],
            wake_w: fds[1],
        }))
    }

    pub(super) fn read_fd(&self) -> i32 {
        self.wake_r
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.state.load(Ordering::Acquire) == WAKE_CANCELLED
    }

    pub(super) fn finish(&self) {
        let _ = self.state.compare_exchange(
            WAKE_WAITING,
            WAKE_DONE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub(super) fn cancel(&self) -> bool {
        if self
            .state
            .compare_exchange(
                WAKE_WAITING,
                WAKE_CANCELLED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            let b = 1u8;
            unsafe {
                let _ = libc::write(self.wake_w, (&b as *const u8).cast(), 1);
            }
            true
        } else {
            false
        }
    }
}

impl Drop for SyncWake {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.wake_r);
            libc::close(self.wake_w);
        }
    }
}

/// Capture the issuer and completion destinations before queuing native I/O.
pub(super) struct NativeCompletion {
    pub(super) iosb: usize,
    pub(super) tid: u32,
    event: Option<Arc<Event>>,
    apc_routine: usize,
    apc_context: usize,
    thread: Option<Arc<ThreadObj>>,
    binding: Arc<IoCompletionBinding>,
}

impl NativeCompletion {
    pub(super) fn new(
        file: &FileObj, iosb: *mut u8, event: Option<Arc<Event>>,
        routine: *const c_void, context: *mut c_void,
    ) -> Self {
        Self {
            iosb: iosb as usize,
            tid: teb::thread_id(),
            event,
            apc_routine: routine as usize,
            apc_context: context as usize,
            thread: (!routine.is_null()).then(crate::thread::ensure_current_thread_object),
            binding: file.completion_binding(),
        }
    }

    /// Publish `IO_STATUS_BLOCK` and deliver APC / IOCP / event notification.
    /// Per Wine `server/async.c` and `tests/change.c`:
    /// - Write `Information` then `Status` (preserving upper 4 bytes of Status union).
    /// - When an explicit `event` was provided, signal ONLY that event (NOT the file handle).
    /// - When `event` was NULL, signal the file handle event unless `FILE_SKIP_SET_EVENT_ON_HANDLE`.
    /// - When `apc_routine != 0`, queue a native `(apc_context, iosb, 0)` user APC.
    /// - Otherwise when `apc_context != 0`, post to any bound IOCP/TpIo sink.
    pub(super) fn deliver(&self, nt_status: usize, bytes: usize, synchronous: bool) {
        let captured = self.binding.snapshot();
        let deliver_port = self.apc_routine == 0
            && self.apc_context != 0
            && (!synchronous
                || !is_io_success_status(nt_status)
                || (captured.modes & FILE_SKIP_COMPLETION_PORT_ON_SUCCESS) == 0);
        let tap_job = match captured.sink.as_ref() {
            Some(CompletionSink::Tap(capture)) if deliver_port => capture(
                self.apc_context,
                ntstatus_to_win32_local(nt_status),
                bytes,
            ),
            _ => None,
        };

        unsafe {
            let iosb_ptr = self.iosb as *mut u8;
            if !crate::kernel32::memory::guest_io_accessible(self.iosb, 16, true) {
                log::warn!("Native I/O completion lost its status buffer");
                return;
            }
            if crate::kernel32::memory::needs_io_write_staging(self.iosb, 16) {
                let _ = crate::kernel32::memory::write_guest_io_bytes(
                    iosb_ptr.add(8),
                    &bytes.to_le_bytes(),
                );
                std::sync::atomic::fence(Ordering::Release);
                let _ = crate::kernel32::memory::write_guest_io_bytes(
                    iosb_ptr,
                    &(nt_status as u32).to_le_bytes(),
                );
            } else {
                iosb_ptr.add(8).cast::<usize>().write_unaligned(bytes);
                let status_ptr = iosb_ptr.cast::<u32>();
                if status_ptr.is_aligned() {
                    std::sync::atomic::AtomicU32::from_ptr(status_ptr)
                        .store(nt_status as u32, Ordering::Release);
                } else {
                    std::sync::atomic::fence(Ordering::Release);
                    status_ptr.write_unaligned(nt_status as u32);
                }
            }
        }

        if self.apc_routine != 0 {
            if let Some(ref thread) = self.thread {
                crate::thread::queue_native_apc(
                    thread,
                    Some(self.apc_routine),
                    [self.apc_context, self.iosb, 0],
                );
            }
        } else if deliver_port {
            match captured.sink {
                Some(CompletionSink::Port(iocp, key)) => {
                    iocp.post_native(IocpPacket {
                        bytes,
                        key,
                        overlapped: self.apc_context,
                        internal_status: nt_status,
                    });
                }
                Some(CompletionSink::Threadpool(tp_io)) => {
                    let _ = tp_io.dispatch_completion_status(self.apc_context, nt_status, bytes);
                }
                Some(CompletionSink::LegacyCallback(address)) => {
                    callback::dispatch(address, self.apc_context, nt_status, bytes);
                }
                Some(CompletionSink::Tap(_)) => {
                    if let Some(job) = tap_job {
                        job();
                    }
                }
                None => {}
            }
        }

        if let Some(ref ev) = self.event {
            ev.set_with_context(crate::wait_trace::SignalContext::file_io(0));
        } else if (captured.modes & FILE_SKIP_SET_EVENT_ON_HANDLE) == 0 {
            captured
                .handle_event
                .set_with_context(crate::wait_trace::SignalContext::file_io(0));
        }
    }
}

/// Queue a native `NtNotifyChangeDirectoryFile` request onto `FileObj`'s real `DirWatcher`.
/// Caller (`ntdll::io_cancel`) must already have validated `iosb`, `filter`, `buffer`, `event`,
/// and `apc_routine`.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn notify_change_directory(
    handle: HANDLE,
    explicit_event: Option<Arc<Event>>,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    iosb: *mut u8,
    buf: *mut c_void,
    len: u32,
    filter: u32,
    watch_tree: bool,
) -> NTSTATUS {
    let Some(f) = get_file(handle) else {
        return if handle == handles::CURRENT_PROCESS
            || handle == handles::CURRENT_THREAD
            || handles::get(handle).is_some()
        {
            NT_STATUS_OBJECT_TYPE_MISMATCH
        } else {
            NT_STATUS_INVALID_HANDLE
        };
    };
    if f.kind != FileKind::Dir {
        return NT_STATUS_INVALID_PARAMETER;
    }
    let Some(root) = f.host_path.clone() else {
        return NT_STATUS_INVALID_HANDLE;
    };
    if !apc_routine.is_null() && f.completion.has_sink() {
        return NT_STATUS_INVALID_PARAMETER;
    }

    let watcher = {
        let mut wg = f.dir_watcher.lock().unwrap();
        if let Some(existing) = wg.as_ref() {
            let w = Arc::clone(existing);
            if watch_tree {
                let mut st = w.state.lock().unwrap();
                if !st.subtree {
                    st.subtree = true;
                    drop(st);
                    w.poke();
                }
            }
            w
        } else {
            match DirWatcher::start(root, watch_tree, None) {
                Ok(w) => {
                    *wg = Some(Arc::clone(&w));
                    w
                }
                Err(e) => return win32_to_ntstatus(e) as NTSTATUS,
            }
        }
    };

    // Validation and watcher startup succeeded: now reset events before enqueueing.
    if let Some(ref ev) = explicit_event {
        ev.reset();
    }
    f.completion.io_event.reset();

    let watch = NativeCompletion::new(&f, iosb, explicit_event, apc_routine, apc_context);

    let serialize = |matching: &[DirChange]| -> (usize, usize) {
        if buf.is_null() || len == 0 {
            return (STATUS_NOTIFY_ENUM_DIR, 0);
        }
        unsafe {
            if crate::kernel32::memory::needs_io_write_staging(buf as usize, len as usize) {
                let mut stage = vec![0u8; len as usize];
                match write_notify_buffer(stage.as_mut_ptr(), stage.len(), matching) {
                    Ok(bytes) => {
                        if crate::kernel32::memory::write_guest_io_bytes(buf.cast(), &stage[..bytes])
                            .is_ok()
                        {
                            (STATUS_SUCCESS, bytes)
                        } else {
                            (STATUS_NOTIFY_ENUM_DIR, 0)
                        }
                    }
                    Err(()) => (STATUS_NOTIFY_ENUM_DIR, 0),
                }
            } else {
                match write_notify_buffer(buf.cast(), len as usize, matching) {
                    Ok(bytes) => (STATUS_SUCCESS, bytes),
                    Err(()) => (STATUS_NOTIFY_ENUM_DIR, 0),
                }
            }
        }
    };

    let immediate = {
        let mut st = watcher.state.lock().unwrap();
        while st
            .requests
            .front()
            .is_some_and(|r| r.completed.load(Ordering::Acquire))
        {
            st.requests.pop_front();
        }
        let buffered = if !st.requests.is_empty() {
            None
        } else if st.overflow {
            st.overflow = false;
            st.pending_changes.clear();
            Some((STATUS_NOTIFY_ENUM_DIR, 0))
        } else if !st.pending_changes.is_empty() {
            let matching: Vec<DirChange> = st
                .pending_changes
                .drain(..)
                .filter(|c| (c.filter_mask & filter) != 0)
                .collect();
            if matching.is_empty() {
                None
            } else {
                Some(serialize(&matching))
            }
        } else {
            None
        };
        if let Some(res) = buffered {
            Some((watch, res))
        } else {
            st.requests.push_back(Arc::new(DirWatchRequest {
                pending: PendingIo::begin(),
                handle: handle as usize,
                buf: if len == 0 { 0 } else { buf as usize },
                len: if buf.is_null() { 0 } else { len as usize },
                filter,
                completed: AtomicBool::new(false),
                delivery: DirWatchDelivery::Native(watch),
            }));
            None
        }
    };

    if let Some((watch, (status, bytes))) = immediate {
        watch.deliver(status, bytes, true);
        status as NTSTATUS
    } else {
        STATUS_PENDING as NTSTATUS
    }
}

/// Cancel pending I/O on a file/pipe/mailslot/HID/external I/O handle for
/// `NtCancelIoFile` (`current_thread_only == true`) or `NtCancelIoFileEx`
/// (`current_thread_only == false`). Preserves Win32 `teb::last_error()`.
pub(crate) unsafe fn cancel_io_file(
    handle: HANDLE,
    iosb: Option<usize>,
    current_thread_only: bool,
) -> NTSTATUS {
    let tid = current_thread_only.then(teb::thread_id);
    if let Some(f) = get_file(handle) {
        let count = f.cancel_pending_io(handle, iosb, tid);
        return if current_thread_only || count > 0 {
            NT_STATUS_SUCCESS
        } else {
            NT_STATUS_NOT_FOUND
        };
    }
    if let Some(cancelled) = mailslot::cancel(handle, iosb, tid) {
        return if current_thread_only || cancelled {
            NT_STATUS_SUCCESS
        } else {
            NT_STATUS_NOT_FOUND
        };
    }
    let saved_err = teb::last_error();
    let ov = iosb.unwrap_or(0) as *mut OVERLAPPED;
    let ex = !current_thread_only;
    if let Some(r) = crate::misc::hid::cancel_io(handle, ov, ex) {
        teb::set_last_error(saved_err);
        return if current_thread_only || r != 0 {
            NT_STATUS_SUCCESS
        } else {
            NT_STATUS_NOT_FOUND
        };
    }
    let hooks = external_cancel_hooks().lock().unwrap().clone();
    for hook in hooks {
        if let Some(cancelled) = hook(handle, ov, ex) {
            teb::set_last_error(saved_err);
            return if current_thread_only || cancelled {
                NT_STATUS_SUCCESS
            } else {
                NT_STATUS_NOT_FOUND
            };
        }
    }
    teb::set_last_error(saved_err);
    if handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
        || handles::get(handle).is_some()
    {
        NT_STATUS_OBJECT_TYPE_MISMATCH
    } else {
        NT_STATUS_INVALID_HANDLE
    }
}

thread_local! {
    static CURRENT: RefCell<Option<(u32, Count)>> = const { RefCell::new(None) };
}

fn current_count() -> Count {
    let tid = teb::thread_id();
    CURRENT.with(|current| {
        let mut guard = current.borrow_mut();
        if let Some((id, count)) = guard.as_ref() {
            if *id == tid {
                return Arc::clone(count);
            }
        }
        // A host thread may switch its TEB. Associate the counter with
        // the Windows thread, and retain it while requests are in flight.
        let mut table = COUNTS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        let count = table.get(&tid).and_then(Weak::upgrade).unwrap_or_else(|| {
            table.retain(|_, c| c.strong_count() != 0);
            let count = Arc::new(AtomicUsize::new(0));
            table.insert(tid, Arc::downgrade(&count));
            count
        });
        *guard = Some((tid, Arc::clone(&count)));
        count
    })
}

pub(crate) fn thread_io_pending(tid: u32) -> bool {
    COUNTS
        .get()
        .and_then(|table| table.lock().unwrap().get(&tid).and_then(Weak::upgrade))
        .is_some_and(|count| count.load(Ordering::Acquire) != 0)
}

/// Finish *before* publishing a terminal status, even when a worker keeps
/// its request Arc pinned after notification. Drop covers early returns.
pub(super) struct PendingIo {
    count: Count,
    active: AtomicBool,
}

impl PendingIo {
    pub(super) fn begin() -> Self {
        let count = current_count();
        count.fetch_add(1, Ordering::AcqRel);
        Self {
            count,
            active: AtomicBool::new(true),
        }
    }

    pub(super) fn finish(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for PendingIo {
    fn drop(&mut self) {
        if *self.active.get_mut() {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn pending_flag_tracks_multiple_issued_requests_through_cancel_and_completion() {
        use crate::kernel32::threads::{GetCurrentThread, GetThreadIOPendingFlag};
        unsafe {
            let tid = teb::thread_id();
            let mut packed = [0xadu8; 6];
            let flag = packed.as_mut_ptr().add(1).cast::<BOOL>();
            let check = |expected| {
                assert_eq!(GetThreadIOPendingFlag(GetCurrentThread(), flag), TRUE);
                assert_eq!(flag.read_unaligned(), expected);
            };
            assert_eq!(
                GetThreadIOPendingFlag(0xdead_ba00usize as HANDLE, flag),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(packed, [0xad; 6]);
            check(FALSE);
            let mut reader = null_mut();
            let mut writer = null_mut();
            assert_eq!(CreatePipe(&mut reader, &mut writer, null_mut(), 0), TRUE);
            assert!(!thread_io_pending(tid));
            let mut first = [0u8; 1];
            let mut second = [0u8; 1];
            let mut a: OVERLAPPED = std::mem::zeroed();
            let mut b: OVERLAPPED = std::mem::zeroed();
            assert_eq!(
                ReadFile(reader, first.as_mut_ptr().cast(), 1, null_mut(), &mut a),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(thread_io_pending(tid));
            check(TRUE);
            assert_eq!(
                ReadFile(reader, second.as_mut_ptr().cast(), 1, null_mut(), &mut b),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_IO_PENDING);
            assert!(thread_io_pending(tid));
            assert_eq!(CancelIoEx(reader, &mut a), TRUE);
            assert!(thread_io_pending(tid));
            check(TRUE);
            let mut n = 0;
            assert_eq!(
                WriteFile(writer, b"q".as_ptr().cast(), 1, &mut n, null_mut()),
                TRUE
            );
            assert_eq!(
                GetOverlappedResultEx(reader, &mut b, &mut n, 3000, FALSE),
                TRUE
            );
            assert_eq!((n, second[0]), (1, b'q'));
            assert!(!thread_io_pending(tid));
            check(FALSE);
            assert_eq!((packed[0], packed[5]), (0xad, 0xad));
            assert_eq!(load_ov_internal(&mut a), STATUS_CANCELLED);
            assert!(handles::close(reader));
            assert!(handles::close(writer));
        }
    }
}
