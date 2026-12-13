//! In-process keyed events. ABI, matching and access masks adapted from
//! Wine 12.0-rc2 dlls/ntdll/unix/sync.c, server/event.c, tests/sync.c and
//! include/winternl.h. Copyright 1996-1998 Marcus Meissner, 1997-1999
//! Alexandre Julliard, 1999-2000 Juergen Schmied, 2003 Eric Pouech and
//! 2020 Zebediah Figura.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A release without a waiter blocks too. Each key has its own FIFO of
//! outstanding offers from *one* side. Pairing, timeout removal and queue
//! insertion all happen under the same mutex. Keys are opaque, never read.

use super::sync_objects::{find_named, Attributes, OBJ_CASE_INSENSITIVE};
use super::{
    checked_wait_timeout, OBJ_INHERIT, OBJ_OPENIF, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_EXISTS, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_TIMEOUT,
};
use crate::handles::{self, KObject, WaitGuard, Waitable};
use crate::kernel32::{memory, threads::DuplicateError};
use crate::thread;
use crate::types::{err, HANDLE, NTSTATUS};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const WAIT: u32 = 1;
const WAKE: u32 = 2;
const ALL: u32 = 0x000f_0003;
const SYNCHRONIZE: u32 = 0x0010_0000;
const STATUS_INVALID_PARAMETER_1: NTSTATUS = 0xc000_00ef_u32 as i32;
const STATUS_CANCELLED: NTSTATUS = 0xc000_0120_u32 as i32;

fn normalize(access: u32) -> Option<u32> {
    let mut result = access & 0x0fff_ffff;
    for (generic, grant) in [
        (0x8000_0000, 0x20000 | WAIT),
        (0x4000_0000, 0x20000 | WAKE),
        (0x2000_0000, 0x20000),
        (0x1000_0000, ALL),
    ] {
        if access & generic != 0 {
            result |= grant;
        }
    }
    (result & !(ALL | SYNCHRONIZE) == 0).then_some(result)
}

struct Offer {
    release: bool,
    deadline: Option<Instant>,
    matched: AtomicBool,
    wake: Condvar,
}

#[derive(Default)]
struct KeyedEvent {
    name: Option<String>,
    open: AtomicUsize,
    queues: Mutex<HashMap<usize, VecDeque<Arc<Offer>>>>,
}

impl KObject for KeyedEvent {
    fn type_name(&self) -> &'static str {
        "KeyedEvent"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

impl KeyedEvent {
    fn pair(&self, key: usize, release: bool, deadline: Option<Instant>) -> NTSTATUS {
        let mut queues = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(queue) = queues.get_mut(&key) {
            // A timed-out thread may not have run its cleanup yet. It
            // must never consume a later offer for this key.
            while queue
                .front()
                .is_some_and(|r| r.deadline.is_some_and(|d| d <= now))
            {
                queue.pop_front();
            }
            let other = if queue.front().is_some_and(|front| front.release != release) {
                queue.pop_front()
            } else {
                None
            };
            if queue.is_empty() {
                queues.remove(&key);
            }
            if let Some(other) = other {
                other.matched.store(true, Ordering::Release);
                other.wake.notify_one();
                return STATUS_SUCCESS;
            }
        }
        if deadline.is_some_and(|d| d <= now) {
            return STATUS_TIMEOUT;
        }
        let request = Arc::new(Offer {
            release,
            deadline,
            matched: AtomicBool::new(false),
            wake: Condvar::new(),
        });
        queues
            .entry(key)
            .or_default()
            .push_back(Arc::clone(&request));
        loop {
            if request.matched.load(Ordering::Acquire) {
                return STATUS_SUCCESS;
            }
            let mut interval = Duration::from_millis(25);
            if let Some(end) = deadline {
                interval = interval.min(end.saturating_duration_since(Instant::now()));
            }
            // The runtime defers asynchronous thread termination while the
            // request is linked. Always unlink before the guard is dropped.
            let cancelled = thread::is_current_terminate_requested();
            if cancelled || interval.is_zero() {
                if let Some(queue) = queues.get_mut(&key) {
                    queue.retain(|o| !Arc::ptr_eq(o, &request));
                    if queue.is_empty() {
                        queues.remove(&key);
                    }
                }
                return if cancelled {
                    STATUS_CANCELLED
                } else {
                    STATUS_TIMEOUT
                };
            }
            queues = request
                .wake
                .wait_timeout(queues, interval)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

// Named entries retain the shared event. Every open gets a separate grant.
// Duplicating an unchanged grant retains it and increments the handle count.
struct Grant {
    target: Arc<dyn KObject>,
    access: u32,
}

impl Grant {
    fn event(&self) -> &KeyedEvent {
        self.target
            .as_any()
            .downcast_ref::<KeyedEvent>()
            .expect("keyed event grant")
    }
}

impl KObject for Grant {
    fn type_name(&self) -> &'static str {
        "KeyedEvent"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        (self.access & SYNCHRONIZE != 0).then_some(self)
    }
    fn wait_error(&self) -> u32 {
        err::ERROR_ACCESS_DENIED
    }
    fn on_handle_open(&self) {
        self.event().open.fetch_add(1, Ordering::AcqRel);
    }
    fn on_handle_close(&self) {
        let event = self.event();
        if event.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(name) = &event.name {
                handles::unregister_named_object(
                    name,
                    Arc::as_ptr(&self.target) as *const (),
                    &event.open,
                );
            }
        }
    }
    fn has_open_handles(&self) -> bool {
        self.event().has_open_handles()
    }
}

// Wine server/event.c: non-keyed waits with SYNCHRONIZE are immediately
// satisfied. They never observe or remove an offer.
impl Waitable for Grant {
    fn is_signaled(&self, _: &WaitGuard, _: u32) -> bool {
        true
    }
    fn acquire(&self, _: &WaitGuard, _: u32) -> bool {
        false
    }
}

pub(crate) fn keyed_identity(obj: &Arc<dyn KObject>) -> &Arc<dyn KObject> {
    obj.as_any()
        .downcast_ref::<Grant>()
        .map_or(obj, |grant| &grant.target)
}

pub(crate) fn duplicate_keyed_grant(
    obj: Arc<dyn KObject>,
    access: u32,
) -> Result<Arc<dyn KObject>, DuplicateError> {
    let Some(grant) = obj.as_any().downcast_ref::<Grant>() else {
        return Ok(obj);
    };
    let access = normalize(access)
        .filter(|v| v & !grant.access == 0)
        .ok_or(DuplicateError::AccessDenied)?;
    Ok(Arc::new(Grant {
        target: grant.target.clone(),
        access,
    }))
}

pub(super) fn basic_info(obj: &dyn KObject) -> Option<(u32, u32, u32)> {
    let grant = obj.as_any().downcast_ref::<Grant>()?;
    let event = grant.event();
    // Wine server/handle.c counts references to the object, not the
    // individual access grant. Each queued operation holds one reference
    // in addition to open handles and the current query.
    let queues = thread::defer_lock(&event.queues);
    let open = event.open.load(Ordering::Acquire) as u32;
    let waiting = queues.values().map(VecDeque::len).sum::<usize>() as u32;
    Some((
        grant.access,
        open,
        open.saturating_add(waiting).saturating_add(1),
    ))
}

pub(super) fn name(obj: &dyn KObject) -> Option<&str> {
    obj.as_any()
        .downcast_ref::<Grant>()?
        .event()
        .name
        .as_deref()
}

fn acquire(attrs: Attributes, access: u32, create: bool) -> Result<(HANDLE, NTSTATUS), NTSTATUS> {
    let flags = if attrs.flags & OBJ_INHERIT != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    let insert = |target| handles::insert_with_flags(Arc::new(Grant { target, access }), flags);
    let Some(name) = attrs.name else {
        return if create {
            Ok((insert(Arc::new(KeyedEvent::default())), STATUS_SUCCESS))
        } else {
            Err(STATUS_INVALID_PARAMETER)
        };
    };
    let mut names = thread::defer_lock(handles::named_objects());
    if let Some(event) = find_named(&names, &name, attrs.flags & OBJ_CASE_INSENSITIVE != 0) {
        if !event.as_any().is::<KeyedEvent>() {
            return Err(STATUS_OBJECT_TYPE_MISMATCH);
        }
        if create && attrs.flags & OBJ_OPENIF == 0 {
            return Err(STATUS_OBJECT_NAME_COLLISION);
        }
        let status = if create {
            STATUS_OBJECT_NAME_EXISTS
        } else {
            STATUS_SUCCESS
        };
        return Ok((insert(event.clone()), status));
    }
    if !create {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    let event: Arc<dyn KObject> = Arc::new(KeyedEvent {
        name: Some(name.clone()),
        ..Default::default()
    });
    let handle = insert(event.clone());
    names.insert(name, event);
    Ok((handle, STATUS_SUCCESS))
}

unsafe fn connect(
    output: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
    create: bool,
    flags: u32,
) -> NTSTATUS {
    if !memory::guest_io_accessible(output as usize, 8, true)
        || memory::write_guest_io_bytes(output.cast(), &[0; 8]).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    if flags != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(access) = normalize(access) else {
        return STATUS_NOT_SUPPORTED;
    };
    match Attributes::parse_for(attrs, create).and_then(|attrs| acquire(attrs, access, create)) {
        Ok((h, status)) => {
            if memory::write_guest_io_bytes(output.cast(), &(h as usize).to_le_bytes()).is_err() {
                handles::close(h);
                STATUS_ACCESS_VIOLATION
            } else {
                status
            }
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn NtCreateKeyedEvent(
    output: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
    flags: u32,
) -> NTSTATUS {
    connect(output, access, attrs, true, flags)
}

pub unsafe extern "win64" fn NtOpenKeyedEvent(
    output: *mut HANDLE,
    access: u32,
    attrs: *const c_void,
) -> NTSTATUS {
    connect(output, access, attrs, false, 0)
}

unsafe fn rendezvous(
    handle: HANDLE,
    key: *const c_void,
    alertable: u8,
    timeout: *const i64,
    release: bool,
) -> NTSTATUS {
    static DEFAULT: OnceLock<KeyedEvent> = OnceLock::new();
    if key as usize & 1 != 0 {
        return STATUS_INVALID_PARAMETER_1;
    }
    if alertable != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    let deadline = match checked_wait_timeout(timeout) {
        Ok(None) => None,
        Ok(Some(interval)) => match Instant::now().checked_add(interval) {
            Some(end) => Some(end),
            None => return STATUS_INVALID_PARAMETER,
        },
        Err(status) => return status,
    };
    let _defer = thread::TerminateDeferGuard::enter();
    if handle.is_null() {
        return DEFAULT
            .get_or_init(KeyedEvent::default)
            .pair(key as usize, release, deadline);
    }
    if handle == handles::CURRENT_PROCESS || handle == handles::CURRENT_THREAD {
        return STATUS_OBJECT_TYPE_MISMATCH;
    }
    let Some(obj) = handles::get(handle) else {
        return STATUS_INVALID_HANDLE;
    };
    let Some(grant) = obj.as_any().downcast_ref::<Grant>() else {
        return STATUS_OBJECT_TYPE_MISMATCH;
    };
    let required = if release { WAKE } else { WAIT };
    if grant.access & required == 0 {
        return STATUS_ACCESS_DENIED;
    }
    grant.event().pair(key as usize, release, deadline)
}

pub unsafe extern "win64" fn NtWaitForKeyedEvent(
    handle: HANDLE,
    key: *const c_void,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    rendezvous(handle, key, alertable, timeout, false)
}

pub unsafe extern "win64" fn NtReleaseKeyedEvent(
    handle: HANDLE,
    key: *const c_void,
    alertable: u8,
    timeout: *const i64,
) -> NTSTATUS {
    rendezvous(handle, key, alertable, timeout, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::threads::{DuplicateHandle, WaitForSingleObject};
    use crate::ntdll::{
        sync_objects::tests::named, NtClose, NtCompareObjects, NtCreateEvent, NtDuplicateObject,
        NtPulseEvent, NtWaitForMultipleObjects, NtWaitForSingleObject,
    };
    use crate::types::{FALSE, TRUE, WAIT_FAILED, WAIT_OBJECT_0};
    use std::ptr::{null, null_mut};

    unsafe fn basic(handle: HANDLE, rights: u32, opens: u32, waiting: u32) {
        let mut buffer = [0xcc; 58];
        let out = buffer.as_mut_ptr().add(1);
        assert_eq!(
            crate::ntdll::nt_query_object(handle, 0, out, 56, null_mut()),
            STATUS_SUCCESS
        );
        assert_eq!(buffer[0], 0xcc);
        assert_eq!(buffer[57], 0xcc);
        assert_eq!(out.add(4).cast::<u32>().read_unaligned(), rights);
        assert_eq!(out.add(8).cast::<u32>().read_unaligned(), opens);
        assert_eq!(
            out.add(12).cast::<u32>().read_unaligned(),
            opens + waiting + 1
        );
    }

    #[test]
    fn keyed_handoffs_work_in_both_directions_and_isolate_keys() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(NtCreateKeyedEvent(&mut handle, ALL, null(), 0), 0);
            let h = handle as usize;
            let workers: Vec<_> = (0..8usize)
                .map(|lane| {
                    std::thread::spawn(move || {
                        for i in 0..128 {
                            let key = ((lane / 2) << 32 | i * 2) as *const c_void;
                            let status = if (lane + i) & 1 == 0 {
                                NtWaitForKeyedEvent(h as HANDLE, key, 0, &-50_000_000)
                            } else {
                                NtReleaseKeyedEvent(h as HANDLE, key, 0, &-50_000_000)
                            };
                            assert_eq!(status, STATUS_SUCCESS);
                        }
                    })
                })
                .collect();
            for worker in workers {
                worker.join().unwrap();
            }
            let obj = handles::get(handle).unwrap();
            let event = obj.as_any().downcast_ref::<Grant>().unwrap().event();
            assert!(event.queues.lock().unwrap().is_empty());

            let blocked = std::thread::spawn(move || {
                NtReleaseKeyedEvent(h as HANDLE, 0x10000usize as *const c_void, 0, &-50_000_000)
            });
            let until = Instant::now() + Duration::from_secs(2);
            while !event.queues.lock().unwrap().contains_key(&0x10000) {
                assert!(Instant::now() < until);
                std::thread::yield_now();
            }
            basic(handle, ALL, 1, 1);
            // A second release and a waiter on another key cannot consume it.
            assert_eq!(
                NtReleaseKeyedEvent(handle, 0x10000usize as *const c_void, 0, &0),
                STATUS_TIMEOUT
            );
            assert_eq!(NtWaitForKeyedEvent(handle, null(), 0, &0), STATUS_TIMEOUT);
            assert_eq!(
                NtWaitForKeyedEvent(handle, 0x10000usize as *const c_void, 0, &0),
                0
            );
            assert_eq!(blocked.join().unwrap(), 0);
            assert_eq!(
                NtWaitForKeyedEvent(handle, 0x10000usize as *const c_void, 0, &0),
                STATUS_TIMEOUT
            );
            assert!(event.queues.lock().unwrap().is_empty());
            assert_eq!(NtClose(handle), 0);
        }
    }

    #[test]
    fn default_keyed_event_preserves_timeouts_zero_keys_and_invalid_input_order() {
        unsafe {
            let mut timeout = [0u8; 9];
            timeout[1..].copy_from_slice(&(-20_000i64).to_le_bytes());
            let at = Instant::now();
            assert_eq!(
                NtWaitForKeyedEvent(null_mut(), null(), 0, timeout.as_ptr().add(1).cast()),
                STATUS_TIMEOUT
            );
            assert!(at.elapsed() >= Duration::from_millis(1));
            assert_eq!(
                NtReleaseKeyedEvent(null_mut(), null(), 0, &1),
                STATUS_TIMEOUT
            );
            let child =
                std::thread::spawn(|| NtWaitForKeyedEvent(null_mut(), null(), 0, &-50_000_000));
            assert_eq!(NtReleaseKeyedEvent(null_mut(), null(), 0, &-50_000_000), 0);
            assert_eq!(child.join().unwrap(), 0);
            let bad = 0xdeadbeefusize as HANDLE;
            for call in [NtWaitForKeyedEvent, NtReleaseKeyedEvent] {
                assert_eq!(
                    call(bad, 9usize as *const c_void, 0, &0),
                    STATUS_INVALID_PARAMETER_1
                );
                assert_eq!(call(bad, null(), 0, &0), STATUS_INVALID_HANDLE);
                assert_eq!(
                    call(null_mut(), null(), 0, 1usize as *const i64),
                    STATUS_ACCESS_VIOLATION
                );
                assert_eq!(call(null_mut(), null(), 1, &0), STATUS_NOT_SUPPORTED);
            }
        }
    }

    #[test]
    fn keyed_grants_survive_open_and_duplication_without_elevation() {
        unsafe {
            let mut raw = [0xa5u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut wake = null_mut();
            let mut event = null_mut();
            let name = r"\BaseNamedObjects\NativeKeyedGrant";
            named(name, OBJ_INHERIT, |attrs| {
                assert_eq!(NtCreateKeyedEvent(out, ALL | SYNCHRONIZE, attrs, 0), 0);
                assert_eq!(
                    NtCreateKeyedEvent(&mut wake, ALL, attrs, 0),
                    STATUS_OBJECT_NAME_COLLISION
                );
                assert!(wake.is_null());
                assert_eq!(
                    NtCreateEvent(&mut event, 0x10000000, attrs, 0, 0),
                    STATUS_OBJECT_TYPE_MISMATCH
                );
            });
            let original = out.read_unaligned();
            assert_eq!([raw[0], raw[9]], [0xa5; 2]);
            assert_eq!(
                handles::get_flags(original),
                Some(handles::HANDLE_FLAG_INHERIT)
            );
            named(&name.to_lowercase(), OBJ_CASE_INSENSITIVE, |attrs| {
                assert_eq!(NtOpenKeyedEvent(&mut wake, 0x4000_0000, attrs), 0);
            });
            assert_eq!(NtCompareObjects(original, wake), STATUS_SUCCESS);
            assert_eq!(
                NtWaitForKeyedEvent(wake, null(), 0, &0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtReleaseKeyedEvent(wake, null(), 0, &0), STATUS_TIMEOUT);
            assert_eq!(NtPulseEvent(wake, null_mut()), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(WaitForSingleObject(original, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(wake, 0), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(NtWaitForSingleObject(wake, 0, &0), STATUS_ACCESS_DENIED);

            let proc = CURRENT_PROCESS;
            let mut read = null_mut();
            assert_eq!(
                DuplicateHandle(proc, original, proc, &mut read, 0x8000_0000, FALSE, 0),
                TRUE
            );
            assert_eq!(NtCompareObjects(read, wake), 0);
            assert_eq!(
                NtReleaseKeyedEvent(read, null(), 0, &0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtWaitForKeyedEvent(read, null(), 0, &0), STATUS_TIMEOUT);
            let mut narrowed = null_mut();
            assert_eq!(
                NtDuplicateObject(proc, read, proc, &mut narrowed, WAKE, 0, 0),
                STATUS_ACCESS_DENIED
            );
            assert!(narrowed.is_null());
            assert_eq!(
                NtDuplicateObject(proc, original, proc, &mut narrowed, SYNCHRONIZE, 0, 0),
                0
            );
            assert_eq!(NtWaitForSingleObject(narrowed, 0, &0), 0);
            assert_eq!(
                NtWaitForKeyedEvent(narrowed, null(), 0, &0),
                STATUS_ACCESS_DENIED
            );
            let pair = [original, narrowed];
            assert_eq!(
                NtWaitForMultipleObjects(2, pair.as_ptr(), 0, 0, &0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDuplicateObject(proc, original, proc, 1usize as *mut HANDLE, WAIT, 0, 0),
                STATUS_ACCESS_VIOLATION
            );

            for (h, rights, opens) in [
                (original, ALL | SYNCHRONIZE, 4),
                (wake, 0x2_0000 | WAKE, 3),
                (narrowed, SYNCHRONIZE, 2),
                (read, 0x2_0000 | WAIT, 1),
            ] {
                basic(h, rights, opens, 0);
                assert_eq!(NtClose(h), 0);
            }
            named(name, 0, |attrs| {
                assert_eq!(
                    NtOpenKeyedEvent(&mut wake, ALL, attrs),
                    STATUS_OBJECT_NAME_NOT_FOUND
                );
                assert_eq!(NtCreateEvent(&mut event, 0x10000000, attrs, 0, 0), 0);
                assert_eq!(
                    NtOpenKeyedEvent(&mut wake, ALL, attrs),
                    STATUS_OBJECT_TYPE_MISMATCH
                );
            });
            assert_eq!(
                NtWaitForKeyedEvent(event, null(), 0, &0),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtClose(event), 0);

            let opaque = handles::insert(Arc::new(handles::Opaque("Opaque")));
            assert_eq!(WaitForSingleObject(opaque, 0), WAIT_FAILED);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(NtWaitForSingleObject(opaque, 0, &0), STATUS_INVALID_HANDLE);
            assert_eq!(NtClose(opaque), 0);
        }
    }
}
