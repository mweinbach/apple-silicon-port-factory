//! One-shot guest-service notifications delivered by the caller's APC queue.
//! No host SCM, driver notifications or service control operations.
//!
//! ABI and state contracts: Microsoft Learn NotifyServiceStatusChangeW,
//! SERVICE_NOTIFY_2W, Windows SDK winsvc.h (SERVICE_NOTIFY_1 and _2W),
//! Wine 12.0-rc2 dlls/advapi32/tests/service.c and dlls/sechost/service.c.
//! Copyright 1995 Sven Verdoolaege, 2005 Mike McCormack,
//! 2007 Rolf Kalbermatter and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    handles, services, ScmObj, ServiceEntry, ServiceHandleObj, ERROR_ACCESS_DENIED,
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, SERVICE_STATUS,
    SERVICE_STATUS_PROCESS,
};
use crate::kernel32::{memory::inaccessible, threadpool::valid_callback};
use crate::thread::{self, ThreadObj};
use crate::types::{err::ERROR_NOT_SUPPORTED, HANDLE};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::ThreadId;

const SERVICE_QUERY_STATUS: u32 = 4;
const SC_MANAGER_ENUMERATE_SERVICE: u32 = 4;
const SERVICE_STATE_MASK: u32 = 0x7f;
const SERVICE_LIST_MASK: u32 = 0x180;
const SERVICE_NOTIFY_DELETE_PENDING: u32 = 0x200;
pub(super) const ERROR_SERVICE_MARKED_FOR_DELETE: u32 = 1072;
const ERROR_ALREADY_REGISTERED: u32 = 1242;

thread_local! {
    // Embedders can keep a thread object alive beyond the issuing thread.
    // A weak TLS reference also covers exit from an attached native thread.
    static ORIGIN: Arc<()> = Arc::new(());
}

struct Request {
    owner: Weak<ThreadObj>,
    lifetime: Weak<()>,
    callback: usize,
    buffer: usize,
    version: u32,
    mask: u32,
    delivery: Option<Delivery>,
}

impl Request {
    fn issuing_thread(&self) -> Option<Arc<ThreadObj>> {
        self.lifetime.upgrade()?;
        self.owner.upgrade().filter(|t| t.exit_code().is_none())
    }
}

#[derive(Clone, Copy)]
struct Delivery {
    generation: u64,
    trigger: u32,
    status: SERVICE_STATUS,
}

#[derive(Default)]
struct Registration {
    request: Option<Request>,
    last_generation: Option<u64>,
    running: Option<ThreadId>,
    closed: bool,
}

#[derive(Default)]
struct Subscription {
    state: Mutex<Registration>,
    done: Condvar,
}

#[derive(Default)]
pub(super) struct Notifications {
    generation: u64,
    removed: bool,
    by_handle: BTreeMap<usize, Arc<Subscription>>,
}

fn state_bit(state: u32) -> u32 {
    if (1..=7).contains(&state) {
        1 << (state - 1)
    } else {
        0
    }
}

fn queue(handle: usize, state: &mut Registration, event: Delivery) {
    let Some(req) = state.request.as_mut() else {
        return;
    };
    let Some(owner) = req.issuing_thread() else {
        state.request = None;
        return;
    };
    if req.delivery.is_some()
        || (event.trigger & req.mask == 0 && event.trigger != SERVICE_NOTIFY_DELETE_PENDING)
    {
        return;
    }
    req.delivery = Some(event);
    // Only an integer handle lives in the APC. A canceled request never
    // leaves an owned allocation or a caller pointer in the thread queue.
    let trampoline = deliver as *const () as usize;
    crate::register_native_va(trampoline as u64, trampoline);
    thread::queue_apc(&owner, deliver, handle);
}

fn broadcast(all: &mut Notifications, status: SERVICE_STATUS, trigger: u32) {
    all.generation = all.generation.wrapping_add(1);
    let event = Delivery {
        generation: all.generation,
        trigger,
        status,
    };
    all.by_handle.retain(|&handle, subscription| {
        if handles::get_as::<ServiceHandleObj>(handle as HANDLE).is_none() {
            return false;
        }
        queue(handle, &mut subscription.state.lock().unwrap(), event);
        true
    });
}

pub(super) fn update(entry: &ServiceEntry, status: SERVICE_STATUS) {
    // Serialize status publication with registration. No callbacks run
    // under these locks. A checkpoint update is not a state transition.
    let mut all = entry.notifications.lock().unwrap();
    let old = {
        let mut current = entry.status.lock().unwrap();
        if status.dwCurrentState == super::SERVICE_STOPPED {
            entry
                .service_bits
                .store(0, std::sync::atomic::Ordering::Release);
        }
        std::mem::replace(&mut *current, status)
    };
    if !all.removed && status.dwCurrentState != old.dwCurrentState {
        broadcast(&mut all, status, state_bit(status.dwCurrentState));
    }
}

pub(super) fn removed(entry: &ServiceEntry) {
    let mut all = entry.notifications.lock().unwrap();
    all.removed = true;
    let status = *entry.status.lock().unwrap();
    broadcast(&mut all, status, SERVICE_NOTIFY_DELETE_PENDING);
}

pub(super) fn close(handle: HANDLE, svc: &ServiceHandleObj) -> bool {
    let subscription = {
        let mut all = svc.entry.notifications.lock().unwrap();
        if !handles::close(handle) {
            return false;
        }
        all.by_handle.remove(&(handle as usize))
    };
    if let Some(subscription) = subscription {
        let mut s = subscription.state.lock().unwrap();
        s.closed = true;
        s.request = None;
        let current = std::thread::current().id();
        // Once CloseServiceHandle returns, a caller may free its buffer.
        // Permit a callback to close its own service handle reentrantly.
        while s.running.is_some_and(|id| id != current) {
            s = subscription.done.wait(s).unwrap();
        }
    }
    true
}

struct InFlight(Arc<Subscription>);

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap();
        state.running = None;
        self.0.done.notify_all();
    }
}

fn size(version: u32) -> usize {
    if version == 1 {
        64
    } else {
        80
    }
}

unsafe extern "win64" fn deliver(handle: usize) {
    let Some(svc) = handles::get_as::<ServiceHandleObj>(handle as HANDLE) else {
        return;
    };
    let Some(subscription) = svc
        .entry
        .notifications
        .lock()
        .unwrap()
        .by_handle
        .get(&handle)
        .cloned()
    else {
        return;
    };
    let (req, event) = {
        let mut state = subscription.state.lock().unwrap();
        if state.closed {
            return;
        }
        let Some(req) = state.request.as_ref() else {
            return;
        };
        let Some(event) = req.delivery else { return };
        let Some(owner) = req.issuing_thread() else {
            state.request = None;
            return;
        };
        if !thread::current_thread_object().is_some_and(|current| Arc::ptr_eq(&owner, &current)) {
            return;
        }
        state.last_generation = Some(event.generation);
        state.running = Some(std::thread::current().id());
        (state.request.take().unwrap(), event)
    };
    let _flight = InFlight(subscription);
    if inaccessible(req.buffer, size(req.version), true).is_some() || !valid_callback(req.callback)
    {
        return;
    }
    let out = req.buffer as *mut u8;
    if event.trigger == SERVICE_NOTIFY_DELETE_PENDING && event.trigger & req.mask == 0 {
        out.add(24)
            .cast::<u32>()
            .write_unaligned(ERROR_SERVICE_MARKED_FOR_DELETE);
    } else {
        out.add(24).cast::<u32>().write_unaligned(ERROR_SUCCESS);
        out.add(28)
            .cast::<SERVICE_STATUS_PROCESS>()
            .write_unaligned(super::process_status(event.status));
        if req.version == 2 {
            out.add(64).cast::<u32>().write_unaligned(event.trigger);
            out.add(72).cast::<usize>().write_unaligned(0);
        }
    }
    crate::call_guest8(req.callback, req.buffer as u64, 0, 0, 0, 0, 0, 0, 0);
}

pub unsafe extern "win64" fn NotifyServiceStatusChangeW(
    handle: HANDLE,
    mask: u32,
    buffer: *mut u8,
) -> u32 {
    let Some(svc) = handles::get_as::<ServiceHandleObj>(handle) else {
        if let Some(manager) = handles::get_as::<ScmObj>(handle) {
            if !super::service_query::may_read(manager.access, SC_MANAGER_ENUMERATE_SERVICE) {
                return ERROR_ACCESS_DENIED;
            }
            if mask == 0 || mask & !SERVICE_LIST_MASK != 0 {
                return ERROR_INVALID_PARAMETER;
            }
            log::warn!(
                "NotifyServiceStatusChangeW: SCM creation and deletion lists are unsupported"
            );
            return ERROR_NOT_SUPPORTED;
        }
        return ERROR_INVALID_HANDLE;
    };
    if !super::service_query::may_read(svc.access, SERVICE_QUERY_STATUS) {
        return ERROR_ACCESS_DENIED;
    }
    if mask == 0
        || mask & !(SERVICE_STATE_MASK | SERVICE_NOTIFY_DELETE_PENDING) != 0
        || buffer.is_null()
        || inaccessible(buffer as usize, 4, false).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let version = buffer.cast::<u32>().read_unaligned();
    if !matches!(version, 1 | 2) || inaccessible(buffer as usize, size(version), true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let callback = buffer.add(8).cast::<usize>().read_unaligned();
    if !valid_callback(callback) {
        return ERROR_INVALID_PARAMETER;
    }
    let thread = thread::ensure_current_thread_object();
    let table = services().lock().unwrap();
    if !table
        .get(&svc.entry.name.to_ascii_lowercase())
        .is_some_and(|s| Arc::ptr_eq(s, &svc.entry))
    {
        return ERROR_SERVICE_MARKED_FOR_DELETE;
    }
    let mut all = svc.entry.notifications.lock().unwrap();
    drop(table);
    if all.removed {
        return ERROR_SERVICE_MARKED_FOR_DELETE;
    }
    // CloseServiceHandle and registration use the same lock. Recheck
    // after acquiring it so a close that won the race cannot be undone.
    if !handles::get_as::<ServiceHandleObj>(handle).is_some_and(|obj| Arc::ptr_eq(&obj, &svc)) {
        return ERROR_INVALID_HANDLE;
    }
    let status = *svc.entry.status.lock().unwrap();
    if status.dwServiceType & 0x30 == 0 {
        log::warn!("NotifyServiceStatusChangeW: driver notifications are unsupported");
        return ERROR_NOT_SUPPORTED;
    }
    let generation = all.generation;
    let subscription = all.by_handle.entry(handle as usize).or_default();
    let mut state = subscription.state.lock().unwrap();
    if state.running.is_some()
        || state
            .request
            .as_ref()
            .is_some_and(|r| r.issuing_thread().is_some())
    {
        return ERROR_ALREADY_REGISTERED;
    }
    state.request = Some(Request {
        owner: Arc::downgrade(&thread),
        lifetime: ORIGIN.with(Arc::downgrade),
        callback,
        buffer: buffer as usize,
        version,
        mask,
        delivery: None,
    });
    if state.last_generation != Some(generation) {
        queue(
            handle as usize,
            &mut state,
            Delivery {
                generation,
                trigger: state_bit(status.dwCurrentState),
                status,
            },
        );
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::super::{test_power_service, CloseServiceHandle, SetServiceStatus};
    use super::*;
    use crate::kernel32::time::SleepEx;
    use crate::types::{FALSE, TRUE, WAIT_IO_COMPLETION};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const STOPPED: u32 = 1;
    const RUNNING: u32 = 8;
    const LIMIT: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct Calls {
        count: AtomicU32,
        close: usize,
        closed: AtomicU32,
    }

    unsafe extern "win64" fn observe(p: *mut u8) {
        let ptr = p.add(16).cast::<*const Calls>().read_unaligned();
        // The context points at an aligned, test-owned host object.
        let data = &*ptr;
        data.count.fetch_add(1, Ordering::SeqCst);
        if data.close != 0 {
            let result = CloseServiceHandle(data.close as HANDLE);
            data.closed.store(result as u32, Ordering::SeqCst);
        }
    }

    unsafe fn prepare<T>(buf: &mut [u8], version: u32, callback: usize, ctx: &T) -> *mut u8 {
        let p = buf.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(version);
        p.add(8).cast::<usize>().write_unaligned(callback);
        p.add(16).cast::<*const T>().write_unaligned(ctx);
        p
    }

    fn running(state: u32) -> SERVICE_STATUS {
        SERVICE_STATUS {
            dwServiceType: 0x10,
            dwCurrentState: state,
            dwCheckPoint: 23,
            dwControlsAccepted: 3,
            ..Default::default()
        }
    }

    #[test]
    fn status_apc_is_one_shot_and_preserves_the_first_matching_transition() {
        unsafe {
            let f: unsafe extern "win64" fn(HANDLE, u32, *mut u8) -> u32 =
                NotifyServiceStatusChangeW;
            assert_eq!(
                crate::lookup("advapi32.dll", "NotifyServiceStatusChangeW"),
                Some(f as *const ())
            );
            let (service, status, _cleanup) = test_power_service(0, 0);
            let calls = Calls::default();
            let mut raw = [0xacu8; 82];
            let p = prepare(&mut raw, 2, observe as *const () as usize, &calls);
            let read = |n| p.add(n).cast::<u32>().read_unaligned();
            assert_eq!(f(service, RUNNING | STOPPED, p), ERROR_SUCCESS);
            assert_eq!(f(service, RUNNING, p), ERROR_ALREADY_REGISTERED);
            assert_eq!(SleepEx(0, FALSE), 0);
            assert_eq!(read(24), 0xacacacac);
            assert_eq!(calls.count.load(Ordering::SeqCst), 0);
            assert_eq!(SleepEx(0, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(calls.count.load(Ordering::SeqCst), 1);
            assert_eq!(
                (read(24), read(28), read(32), read(64)),
                (0, 0x10, 4, RUNNING)
            );
            assert_eq!(read(56), std::process::id());
            assert_eq!(p.add(72).cast::<usize>().read_unaligned(), 0);
            assert_eq!(f(service, RUNNING | STOPPED, p), ERROR_SUCCESS);
            assert_eq!(SetServiceStatus(status, &running(4)), TRUE);
            assert_eq!(SleepEx(0, TRUE), 0);
            assert_eq!(SetServiceStatus(status, &running(1)), TRUE);
            assert_eq!(SetServiceStatus(status, &running(4)), TRUE);
            assert_eq!(SleepEx(0, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(calls.count.load(Ordering::SeqCst), 2);
            assert_eq!(
                (read(32), read(48), read(56), read(64)),
                (1, 23, 0, STOPPED)
            );
            assert_eq!(SleepEx(0, TRUE), 0);
            assert_eq!((raw[0], raw[81]), (0xac, 0xac));
            let mut v1 = [0xceu8; 66];
            let ptr = prepare(&mut v1, 1, observe as *const () as usize, &calls);
            assert_eq!(f(service, RUNNING, ptr), ERROR_SUCCESS);
            assert_eq!(SleepEx(0, TRUE), WAIT_IO_COMPLETION);
            assert_eq!(calls.count.load(Ordering::SeqCst), 3);
            assert_eq!(ptr.add(32).cast::<u32>().read_unaligned(), 4);
            assert_eq!((v1[0], v1[65]), (0xce, 0xce));
        }
    }

    #[test]
    fn status_apc_rejects_invalid_buffers_masks_rights_drivers_and_targets() {
        unsafe {
            let (service, status, _cleanup) = test_power_service(0, 0);
            let entry = handles::get_as::<ServiceHandleObj>(service)
                .unwrap()
                .entry
                .clone();
            let denied = handles::insert(Arc::new(ServiceHandleObj {
                entry: entry.clone(),
                access: 1,
            }));
            let manager = handles::insert(Arc::new(ScmObj { access: 4 }));
            let calls = Calls::default();
            let mut bytes = [0x41u8; 82];
            let p = prepare(&mut bytes, 2, observe as *const () as usize, &calls);
            let check = |h, mask| NotifyServiceStatusChangeW(h, mask, p);
            assert_eq!(check(status, RUNNING), ERROR_INVALID_HANDLE);
            assert_eq!(check(denied, RUNNING), ERROR_ACCESS_DENIED);
            assert_eq!(check(manager, 0x180), ERROR_NOT_SUPPORTED);
            assert_eq!(check(manager, RUNNING), ERROR_INVALID_PARAMETER);
            assert_eq!(check(service, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(check(service, 0x180), ERROR_INVALID_PARAMETER);
            assert_eq!(check(service, 0x400), ERROR_INVALID_PARAMETER);
            assert_eq!(
                NotifyServiceStatusChangeW(service, STOPPED, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            p.cast::<u32>().write_unaligned(3);
            assert_eq!(check(service, RUNNING), ERROR_INVALID_PARAMETER);
            p.cast::<u32>().write_unaligned(2);
            for bad in [0, 1, p as usize] {
                p.add(8).cast::<usize>().write_unaligned(bad);
                assert_eq!(check(service, RUNNING), ERROR_INVALID_PARAMETER);
            }
            p.add(8)
                .cast::<usize>()
                .write_unaligned(observe as *const () as usize);
            entry.status.lock().unwrap().dwServiceType = 1;
            assert_eq!(check(service, RUNNING), ERROR_NOT_SUPPORTED);
            assert!(bytes[25..].iter().all(|b| *b == 0x41));
            assert_eq!(CloseServiceHandle(manager), TRUE);
            assert_eq!(CloseServiceHandle(denied), TRUE);
            assert_eq!(calls.count.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn close_cancels_queued_delivery_and_callbacks_can_close_their_own_handle() {
        unsafe {
            for reentrant in [false, true] {
                let (service, _status, _guard) = test_power_service(0, 0);
                let calls = Calls {
                    close: if reentrant { service as usize } else { 0 },
                    ..Calls::default()
                };
                let mut raw = [0x59u8; 82];
                let p = prepare(&mut raw, 2, observe as *const () as usize, &calls);
                assert_eq!(
                    NotifyServiceStatusChangeW(service, RUNNING, p),
                    ERROR_SUCCESS
                );
                if !reentrant {
                    assert_eq!(CloseServiceHandle(service), TRUE);
                }
                thread::run_pending_apcs();
                assert_eq!(calls.count.load(Ordering::SeqCst), u32::from(reentrant));
                assert_eq!(calls.closed.load(Ordering::SeqCst), u32::from(reentrant));
                assert!(handles::get_as::<ServiceHandleObj>(service).is_none());
                if !reentrant {
                    assert!(raw[25..].iter().all(|b| *b == 0x59));
                }
            }
        }
    }

    #[test]
    fn exited_issuer_releases_pending_requests_even_when_a_thread_handle_survives() {
        unsafe {
            let (service, status, _guard) = test_power_service(0, 0);
            let handle = service as usize;
            let stale = std::thread::spawn(move || {
                let calls = Calls::default();
                let mut bytes = [0u8; 82];
                let p = prepare(&mut bytes, 2, observe as *const () as usize, &calls);
                assert_eq!(
                    NotifyServiceStatusChangeW(handle as HANDLE, STOPPED, p),
                    ERROR_SUCCESS
                );
                thread::current_thread_object().unwrap()
            })
            .join()
            .unwrap();
            assert_eq!(SetServiceStatus(status, &running(1)), TRUE);
            assert!(!stale.has_apc.load(Ordering::Acquire));
            let calls = Calls::default();
            let mut bytes = [0u8; 82];
            let p = prepare(&mut bytes, 2, observe as *const () as usize, &calls);
            assert_eq!(
                NotifyServiceStatusChangeW(service, STOPPED, p),
                ERROR_SUCCESS
            );
            thread::run_pending_apcs();
            assert_eq!(calls.count.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn deletion_completes_waiting_requests_on_separate_handles() {
        unsafe {
            let (service, _, _guard) = test_power_service(0, 0);
            let entry = handles::get_as::<ServiceHandleObj>(service)
                .unwrap()
                .entry
                .clone();
            let second = handles::insert(Arc::new(ServiceHandleObj {
                entry: entry.clone(),
                access: 4,
            }));
            let calls = Calls::default();
            let mut a = [0x5au8; 82];
            let mut b = [0x5au8; 82];
            let pa = prepare(&mut a, 2, observe as *const () as usize, &calls);
            let pb = prepare(&mut b, 2, observe as *const () as usize, &calls);
            assert_eq!(
                NotifyServiceStatusChangeW(service, STOPPED, pa),
                ERROR_SUCCESS
            );
            assert_eq!(
                NotifyServiceStatusChangeW(second, SERVICE_NOTIFY_DELETE_PENDING, pb),
                ERROR_SUCCESS
            );
            removed(&entry);
            assert_eq!(
                NotifyServiceStatusChangeW(service, RUNNING, pa),
                ERROR_SERVICE_MARKED_FOR_DELETE
            );
            thread::run_pending_apcs();
            assert_eq!(calls.count.load(Ordering::SeqCst), 2);
            assert_eq!(
                pa.add(24).cast::<u32>().read_unaligned(),
                ERROR_SERVICE_MARKED_FOR_DELETE
            );
            assert_eq!(pa.add(28).cast::<u32>().read_unaligned(), 0x5a5a5a5a);
            assert_eq!(pb.add(24).cast::<u32>().read_unaligned(), ERROR_SUCCESS);
            assert_eq!(
                pb.add(64).cast::<u32>().read_unaligned(),
                SERVICE_NOTIFY_DELETE_PENDING
            );
            assert_eq!(CloseServiceHandle(second), TRUE);
        }
    }

    struct Gate {
        entering: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
    }

    unsafe extern "win64" fn pause_callback(p: *mut u8) {
        let gate = &*p.add(16).cast::<*const Gate>().read_unaligned();
        let _ = gate.entering.send(());
        let _ = gate.resume.recv_timeout(LIMIT);
    }

    #[test]
    fn close_waits_for_in_flight_callback_before_releasing_the_buffer() {
        let (service, _, _guard) = test_power_service(0, 0);
        let handle = service as usize;
        let (entering, entered) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let worker = std::thread::spawn(move || unsafe {
            let mut raw = [0u8; 82];
            let gate = Gate { entering, resume };
            let p = prepare(&mut raw, 2, pause_callback as *const () as usize, &gate);
            assert_eq!(
                NotifyServiceStatusChangeW(handle as HANDLE, RUNNING, p),
                ERROR_SUCCESS
            );
            thread::run_pending_apcs();
        });
        entered.recv_timeout(LIMIT).unwrap();
        let closer = std::thread::spawn(move || unsafe { CloseServiceHandle(handle as HANDLE) });
        let deadline = Instant::now() + LIMIT;
        while handles::get_as::<ServiceHandleObj>(service).is_some() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!closer.is_finished());
        release.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(closer.join().unwrap(), TRUE);
    }
}
