//! Provider change subscriptions for the guest's Winsock catalog.
//!
//! ABI and handle contract from Wine 12.0-rc2 include/winsock2.h and
//! dlls/ws2_32/tests/protocol.c, test_WSAProviderConfigChange. Copyright
//! (C) 1993-1997 John Brezak, Erik Bos, Alex Korobka, 2001 Stefan Leichter,
//! 2004 Hans Leidekker, 2005 Marcus Meissner, 2006-2008 Kai Blin.
//! LGPL-2.1-or-later.
//!
//! Wine's protocol.c only creates a socket. Use a waitable kernel handle
//! with its own I/O binding so changes, cancellation and CloseHandle work
//! without opening a network endpoint. Each wait covers changes after that
//! particular call, including an accepted WSCWriteProviderOrder.
use super::*;
use crate::handles::{self, Event, KObject, Waitable};
use crate::misc::mswsock::storage::writable;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

#[derive(Default)]
struct Watch {
    handles: AtomicUsize,
    core: OnceLock<Arc<Core>>,
}

struct Core {
    handle: usize,
    event: Arc<Event>,
    binding: Arc<IoCompletionBinding>,
}

impl KObject for Watch {
    fn type_name(&self) -> &'static str {
        "File"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn waitable(&self) -> Option<&dyn Waitable> {
        self.core.get().map(|c| c.event.as_ref() as &dyn Waitable)
    }

    fn on_handle_open(&self) {
        self.handles.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(core) = self.core.get() {
                finish(STATUS_CANCELLED, |all| {
                    all.remove(&core.handle).unwrap_or_default()
                });
                unregister_external_io_handle(core.handle as HANDLE);
            }
        }
    }

    fn has_open_handles(&self) -> bool {
        self.handles.load(Ordering::Acquire) > 0
    }
}

enum Completion {
    Blocking(mpsc::Sender<usize>),
    Overlapped {
        routine: usize,
        thread: Option<Arc<crate::thread::ThreadObj>>,
    },
}

struct Request {
    core: Arc<Core>,
    tid: u32,
    ov: usize,
    completion: Completion,
}

impl Request {
    fn complete(self, status: usize, notify: bool) {
        match self.completion {
            Completion::Blocking(sender) => {
                if notify {
                    self.core.event.set();
                }
                let _ = sender.send(status);
            }
            Completion::Overlapped { routine, thread } => unsafe {
                // The guest must keep an OVERLAPPED alive until completion.
                // Never access its memory after publishing terminal status.
                if notify {
                    finish_overlapped_op(
                        self.core.handle,
                        self.ov,
                        routine,
                        Some(&self.core.binding),
                        thread.as_ref(),
                        self.tid,
                        status,
                        0,
                        0,
                        false,
                    );
                } else {
                    store_ov_internal_high(self.ov as *mut OVERLAPPED, 0);
                    store_ov_internal(self.ov as *mut OVERLAPPED, status);
                }
            },
        }
    }
}

type Pending = HashMap<usize, Vec<Request>>;

#[derive(Default)]
struct Registry {
    pending: Pending,
    completing: usize,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));
static FINISHED: Condvar = Condvar::new();

// Close, cancel, provider changes and cleanup compete for ownership of a
// request. Deliver only after dropping the registry and catalog locks.
fn finish(status: usize, take: impl FnOnce(&mut Pending) -> Vec<Request>) -> bool {
    let requests = {
        let mut registry = REGISTRY.lock().unwrap();
        let requests = take(&mut registry.pending);
        if requests.is_empty() {
            return false;
        }
        registry.completing += 1;
        requests
    };
    for request in requests {
        request.complete(status, true);
    }
    let mut registry = REGISTRY.lock().unwrap();
    registry.completing -= 1;
    if registry.completing == 0 {
        FINISHED.notify_all();
    }
    true
}

pub(super) fn publish(change: impl FnOnce() -> bool) {
    finish(STATUS_SUCCESS, |all| {
        // Serialize the catalog update and detachment of current waiters
        // against new registrations. A no-op write is not a change.
        if !change() {
            return Vec::new();
        }
        all.values_mut().flat_map(|v| v.drain(..)).collect()
    });
}

pub(super) fn thread_io_pending(tid: u32) -> bool {
    REGISTRY
        .lock()
        .unwrap()
        .pending
        .values()
        .flatten()
        .any(|r| r.tid == tid)
}

pub(super) fn cleanup() {
    let mut registry = REGISTRY.lock().unwrap();
    // Final WSACleanup aborts pending operations silently. Notification
    // handles themselves belong to the caller until its last CloseHandle.
    for request in registry.pending.values_mut().flat_map(|v| v.drain(..)) {
        request.complete(STATUS_CANCELLED, false);
    }
    // A concurrently claimed operation owns a guest pointer until it has
    // published completion. Do not return while it may still write there.
    while registry.completing != 0 {
        registry = FINISHED.wait(registry).unwrap();
    }
}

unsafe fn cancel(h: HANDLE, ov: *mut OVERLAPPED, ex: bool) -> Option<bool> {
    let watch = handles::get_as::<Watch>(h)?;
    let core = watch.core.get()?;
    let tid = crate::teb::thread_id();
    Some(finish(STATUS_CANCELLED, |all| {
        let Some(requests) = all.get_mut(&core.handle) else {
            return Vec::new();
        };
        let (cancelled, keep) = requests.drain(..).partition(|r| {
            if ex {
                ov.is_null() || r.ov == ov as usize
            } else {
                r.tid == tid
            }
        });
        *requests = keep;
        cancelled
    }))
}

fn open() -> Result<HANDLE, u32> {
    let (watch, handle) = loop {
        let watch = Arc::new(Watch::default());
        let handle = handles::insert(watch.clone());
        if reserve_io_handle(handle) {
            break (watch, handle);
        }
        handles::close(handle);
    };
    register_external_cancel_hook(cancel);
    let (Some(event), Some(binding)) = (
        external_io_event(handle),
        lookup_io_completion_binding(handle),
    ) else {
        unregister_external_io_handle(handle);
        handles::close(handle);
        return Err(WSA_NOT_ENOUGH_MEMORY);
    };
    let mut registry = REGISTRY.lock().unwrap();
    watch.core.get_or_init(|| {
        Arc::new(Core {
            handle: handle as usize,
            event,
            binding,
        })
    });
    registry.pending.insert(handle as usize, Vec::new());
    if !watch.has_open_handles() {
        registry.pending.remove(&(handle as usize));
        unregister_external_io_handle(handle);
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        drop(registry);
        handles::close(handle);
        return Err(WSANOTINITIALISED);
    }
    Ok(handle)
}

pub(super) unsafe fn subscribe(
    slot: *mut HANDLE,
    ov: *mut OVERLAPPED,
    routine: usize,
) -> Result<(), u32> {
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return Err(WSANOTINITIALISED);
    }
    writable(slot, 1)?;
    let handle = slot.read_unaligned();
    if handle.is_null() {
        // The first call returns a handle immediately and does not arm it.
        slot.write_unaligned(open()?);
        return Ok(());
    }
    let watch = handles::get_as::<Watch>(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let core = watch.core.get().ok_or(err::ERROR_INVALID_HANDLE)?;
    let (completion, wait) = if ov.is_null() {
        if routine != 0 {
            return Err(WSAEINVAL);
        }
        let (sender, wait) = mpsc::channel();
        (Completion::Blocking(sender), Some(wait))
    } else {
        writable(ov, 1)?;
        if routine == 0 {
            let event = std::ptr::addr_of!((*ov).h_event).read_unaligned() as usize & !1;
            if event != 0 && handles::get_as::<Event>(event as HANDLE).is_none() {
                return Err(err::ERROR_INVALID_HANDLE);
            }
        }
        let thread = (routine != 0).then(crate::thread::ensure_current_thread_object);
        (Completion::Overlapped { routine, thread }, None)
    };
    let request = Request {
        core: core.clone(),
        tid: crate::teb::thread_id(),
        ov: ov as usize,
        completion,
    };
    {
        let mut registry = REGISTRY.lock().unwrap();
        if STARTUPS.load(Ordering::Acquire) <= 0 {
            return Err(WSANOTINITIALISED);
        }
        let pending = registry
            .pending
            .get_mut(&core.handle)
            .ok_or(err::ERROR_INVALID_HANDLE)?;
        if !ov.is_null() && pending.iter().any(|r| r.ov == ov as usize) {
            return Err(WSAEINVAL);
        }
        pending.try_reserve(1).map_err(|_| WSA_NOT_ENOUGH_MEMORY)?;
        if ov.is_null() {
            core.event.reset();
        } else {
            prepare_socket_pending(core.handle, ov, routine);
        }
        pending.push(request);
    }
    match wait {
        None => Err(WSA_IO_PENDING),
        Some(rx) => match rx.recv() {
            Ok(STATUS_SUCCESS) => Ok(()),
            _ => Err(WSA_OPERATION_ABORTED),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CancelIo, CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus,
    };
    use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};

    unsafe fn open_watch() -> HANDLE {
        let mut data = [0; 408];
        assert_eq!(WSAStartup(0x0202, data.as_mut_ptr()), 0);
        let mut h = null_mut();
        assert_eq!(WSAProviderConfigChange(&mut h, null_mut(), 0), 0);
        assert!(!h.is_null());
        h
    }

    #[test]
    fn notification_handle_is_checked_and_waits_are_one_shot() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut HANDLE, *mut OVERLAPPED, usize) -> i32 =
                WSAProviderConfigChange;
            let mut data = [0; 408];
            assert_eq!(WSAStartup(0x0202, data.as_mut_ptr()), 0);
            assert_eq!(
                WSAProviderConfigChange(null_mut(), null_mut(), 0),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT as i32);
            let mut wrong = WSACreateEvent();
            assert_eq!(
                WSAProviderConfigChange(&mut wrong, null_mut(), 0),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), err::ERROR_INVALID_HANDLE as i32);
            // A first call initializes only the unaligned handle slot.
            let mut slot = [0xa5u8; 10];
            let handle = slot.as_mut_ptr().add(1).cast::<HANDLE>();
            handle.write_unaligned(null_mut());
            let mut raw = [0xcdu8; 34];
            let ov = raw.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), 0);
            let h = handle.read_unaligned();
            assert!(!h.is_null());
            assert_eq!(raw, [0xcd; 34]);
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
            let port = CreateIoCompletionPort(h, null_mut(), 0xffee_1234_0000_4567, 0);
            assert!(!port.is_null());
            ov.write_unaligned(std::mem::zeroed());
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(wrong);
            assert_eq!(WSASetEvent(wrong), TRUE);
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(WaitForSingleObject(wrong, 0), WAIT_TIMEOUT);
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL as i32);
            publish(|| false);
            let tid = crate::teb::thread_id();
            assert!(thread_io_pending(tid));
            assert!(!thread_io_pending(tid.wrapping_add(1)));
            assert_eq!(load_ov_internal(ov), STATUS_PENDING);
            publish(|| true);
            assert!(!thread_io_pending(tid));
            assert_eq!(load_ov_internal(ov), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(wrong, 0), WAIT_OBJECT_0);
            let (mut bytes, mut key, mut packet) = (u32::MAX, 0, null_mut());
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut packet, 100),
                TRUE
            );
            assert_eq!((bytes, key, packet), (0, 0xffee_1234_0000_4567, ov));
            publish(|| true);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut packet, 0),
                FALSE
            );
            assert!(packet.is_null());
            // Re-arming and cancellation publish the aborted status to IOCP.
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            assert_eq!(CancelIoEx(h, ov), TRUE);
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert_eq!(WaitForSingleObject(wrong, 0), WAIT_OBJECT_0);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut packet, 100),
                FALSE
            );
            assert_eq!(WSAGetLastError(), WSA_OPERATION_ABORTED as i32);
            assert_eq!((bytes, key, packet), (0, 0xffee_1234_0000_4567, ov));
            assert_eq!(CancelIoEx(h, ov), FALSE);
            assert_eq!((raw[0], raw[33]), (0xcd, 0xcd));
            // Retire the binding on close, even when an operation is pending.
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned(null_mut());
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), SOCKET_ERROR);
            assert_eq!(WaitForSingleObject(h, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert!(lookup_io_completion_binding(h).is_none());
            assert_eq!(WSAProviderConfigChange(handle, ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), err::ERROR_INVALID_HANDLE as i32);
            assert_eq!(CloseHandle(port), TRUE);
            assert_eq!(WSACloseEvent(wrong), TRUE);
            assert_eq!(WSACleanup(), 0);
        }
    }

    #[test]
    fn blocking_wait_commits_after_the_call_and_cancel_io_is_per_thread() {
        unsafe {
            let h = open_watch();
            let value = h as usize;
            let entered = std::thread::spawn(move || {
                let mut h = value as HANDLE;
                WSAProviderConfigChange(&mut h, null_mut(), 0)
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            let armed = loop {
                if !REGISTRY.lock().unwrap().pending[&value].is_empty() {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                std::thread::yield_now();
            };
            // Closing also wakes the worker if a scheduling timeout occurs.
            if armed {
                assert_eq!(CancelIo(h), TRUE);
                assert_eq!(WaitForSingleObject(h, 0), WAIT_TIMEOUT);
                publish(|| true);
                assert_eq!(WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            }
            assert_eq!(CloseHandle(h), TRUE);
            let result = entered.join().unwrap();
            assert!(armed);
            assert_eq!(result, 0);
            assert_eq!(WSACleanup(), 0);
        }
    }

    #[test]
    fn notification_apc_ignores_event_and_cleanup_aborts_silently() {
        use crate::kernel32::time::SleepEx;
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn done(error: u32, count: u32, ov: usize, flags: u32) {
            COMPLETED.store(
                if (error, count, flags) == (0, 0, 0) {
                    ov
                } else {
                    usize::MAX
                },
                Ordering::Release,
            );
        }
        unsafe {
            let mut h = open_watch();
            let event = WSACreateEvent();
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.h_event = event;
            COMPLETED.store(0, Ordering::Release);
            let routine = done as *const () as usize;
            assert_eq!(
                WSAProviderConfigChange(&mut h, &mut ov, routine),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            publish(|| true);
            assert_eq!(COMPLETED.load(Ordering::Acquire), 0);
            assert_eq!(SleepEx(200, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(
                COMPLETED.load(Ordering::Acquire),
                std::ptr::addr_of!(ov) as usize
            );
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(WSAProviderConfigChange(&mut h, &mut ov, 0), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSA_IO_PENDING as i32);
            cleanup();
            assert_eq!(load_ov_internal(&mut ov), STATUS_CANCELLED);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(CloseHandle(h), TRUE);
            assert_eq!(WSACloseEvent(event), TRUE);
            assert_eq!(WSACleanup(), 0);
        }
    }
}
