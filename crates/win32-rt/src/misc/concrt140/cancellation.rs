//! VC11 cancellation tokens and task collection references.
//!
//! The VC11 Win64 _CancellationTokenState is 128 bytes. Its interlocked
//! state lives at +16, followed by an event at +24 and a circular list at
//! +96. A _CancellationTokenRegistration has a reference count at +8,
//! dispatch state at +16, owning token at +32 and list links at +40.
//! Its virtual slots are deleting destructor, _Destroy and _Exec.
//!
//! Track only live registrations here. Guest-owned callback objects may be
//! unaligned. Never follow a caller-mutated list or hold the registry lock
//! across a guest call. Deregistration drains an in-flight callback except
//! when the callback is removing itself.

use super::{event_ctor, event_dtor, event_set, ConcrtEvent};
use crate::kernel32::{memory::inaccessible, threads::GetCurrentThreadId};
use crate::misc::msvcp140::rtti::Table;
use crate::msvcrt::{alloc::vc_operator_new, tasks};
use crate::Ptr;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

const TOKEN_SIZE: usize = 128;
const REGISTRATION_SIZE: usize = 72;
const REGISTERED: u32 = 0;
const SKIPPED: u32 = 1;
const REMOVED: u32 = 2;
const COMPLETED: u32 = 3;

static TOKEN: Table<2, 2> = Table::new(
    &raw const TOKEN,
    [
        b".?AV_CancellationTokenState@details@Concurrency@@",
        b".?AV_RefCounterBase@details@Concurrency@@",
    ],
    [Ptr(delete_state as *const ()), Ptr(destroy as *const ())],
);

static CALLBACK: Table<3, 3> = Table::new(
    &raw const CALLBACK,
    [
        b".?AVCancellationTokenRegistration_TaskProc@@",
        b".?AV_CancellationTokenRegistration@details@Concurrency@@",
        b".?AV_RefCounterBase@details@Concurrency@@",
    ],
    [
        Ptr(delete_registration as *const ()),
        Ptr(destroy as *const ()),
        Ptr(execute as *const ()),
    ],
);

struct Token {
    owned: bool,
    phase: u32,
    queue: Vec<usize>,
    event: usize,
}

#[derive(Clone, Copy)]
enum Dispatch {
    Queued,
    Detached,
    Skipped,
    Running(ThreadId),
}

struct Registration {
    token: usize,
    dispatch: Dispatch,
}

struct Registry {
    tokens: BTreeMap<usize, Token>,
    registrations: BTreeMap<usize, Registration>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    tokens: BTreeMap::new(),
    registrations: BTreeMap::new(),
});
static FINISHED: Condvar = Condvar::new();

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn write<T>(object: usize, offset: usize, value: T) {
    (object as *mut u8)
        .add(offset)
        .cast::<T>()
        .write_unaligned(value);
}

unsafe fn read<T>(object: usize, offset: usize) -> T {
    (object as *const u8)
        .add(offset)
        .cast::<T>()
        .read_unaligned()
}

// Inline guest _Reference and _Release operate on the same LONG. Use an
// atomic only where four-byte alignment has been proved.
unsafe fn adjust(object: usize, increment: bool, allow_zero: bool) -> Option<i32> {
    let ptr = (object as *mut u8).add(8).cast::<i32>();
    let update = |n: i32| {
        if increment && (n > 0 || (allow_zero && n == 0)) {
            n.checked_add(1)
        } else if !increment && n > 0 {
            Some(n - 1)
        } else {
            None
        }
    };
    if ptr.is_aligned() {
        AtomicI32::from_ptr(ptr)
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, update)
            .ok()
    } else {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old = ptr.read_unaligned();
        ptr.write_unaligned(update(old)?);
        Some(old)
    }
}

fn method(object: usize, slot: u64) -> Option<usize> {
    let table = crate::crash::read_u64(object as u64)?;
    let address = crate::crash::read_u64(table.checked_add(slot * 8)?)?;
    (address != 0
        && crate::crash::safe_read(address, &mut [0])
        && crate::audit_guest_callable(address as usize, "ConcRT token method").is_ok())
    .then_some(address as usize)
}

// The last reference calls the owner's virtual _Destroy. The state and
// registration need not have been allocated by the same DLL.
pub(crate) unsafe fn release(object: usize) {
    if object <= 2 || inaccessible(object, 12, true).is_some() {
        return;
    }
    let Some(callback) = method(object, 1) else {
        return;
    };
    if adjust(object, false, false) == Some(1) {
        crate::call_guest8(callback, object as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

pub(crate) unsafe extern "win64" fn destroy(object: usize) {
    if let Some(dtor) = method(object, 0) {
        crate::call_guest8(dtor, object as u64, 1, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "win64" fn delete_registration(object: usize, flags: u32) -> usize {
    if flags & 1 != 0 {
        crate::ucrt::heap::free(object as *mut c_void);
    }
    object
}

unsafe extern "win64" fn execute(object: usize) {
    let callback = read::<usize>(object, 56);
    let arg = read::<usize>(object, 64);
    if callback != 0
        && crate::audit_guest_callable(callback, "ConcRT cancellation callback").is_ok()
    {
        crate::call_guest8(callback, arg as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn create(token: usize, owned: bool) -> usize {
    if token == 0 || inaccessible(token, TOKEN_SIZE, true).is_some() {
        return 0;
    }
    crate::com::register_static_ptr_slice(&TOKEN.slots);
    let mut state = registry();
    if state.tokens.contains_key(&token) {
        return 0;
    }
    (token as *mut u8).write_bytes(0, TOKEN_SIZE);
    write(token, 0, TOKEN.slots.as_ptr());
    write(token, 8, 1i32);
    write(token, 56, 2u32);
    event_ctor((token + 24) as *mut ConcrtEvent);
    let event = read::<usize>(token, 24);
    if event == 0 {
        return 0;
    }
    state.tokens.insert(
        token,
        Token {
            owned,
            phase: 0,
            queue: Vec::new(),
            event,
        },
    );
    token
}

pub(crate) unsafe extern "win64" fn ctor(this: usize) -> usize {
    create(this, false)
}

pub(crate) unsafe extern "win64" fn new_token() -> usize {
    let object = vc_operator_new(TOKEN_SIZE);
    if create(object as usize, true) == 0 {
        crate::ucrt::heap::free(object);
        return 0;
    }
    object as usize
}

unsafe fn dispose(token: usize) -> bool {
    let mut state = registry();
    let Some(record) = state.tokens.remove(&token) else {
        return false;
    };
    write(token, 96, 0usize);
    for &registration in &record.queue {
        state.registrations.remove(&registration);
        write(registration, 16, REMOVED);
    }
    drop(state);
    for registration in record.queue {
        release(registration);
    }
    // Close only the backend created for this token. A guest may have
    // overwritten its event bytes during inline teardown.
    let mut event = ConcrtEvent {
        handle: record.event as _,
    };
    event_dtor(&mut event);
    write(token, 24, 0usize);
    record.owned
}

pub(crate) unsafe extern "win64" fn dtor(token: usize) {
    dispose(token);
}

unsafe extern "win64" fn delete_state(token: usize, flags: u32) -> usize {
    if dispose(token) && flags & 1 != 0 {
        crate::ucrt::heap::free(token as *mut c_void);
    }
    token
}

// The anchor is the tail element. The successor of the tail is the
// oldest registration, hence the first callback invoked on cancellation.
unsafe fn relink(token: usize, queue: &[usize]) {
    write(token, 96, queue.last().map_or(0, |item| *item + 40));
    for (i, &registration) in queue.iter().enumerate() {
        write(
            registration,
            40,
            queue[(i + queue.len() - 1) % queue.len()] + 40,
        );
        write(registration, 48, queue[(i + 1) % queue.len()] + 40);
    }
}

unsafe fn remove_queued(state: &mut Registry, token: usize, registration: usize) {
    if let Some(record) = state.tokens.get_mut(&token) {
        record.queue.retain(|&address| address != registration);
        relink(token, &record.queue);
    }
}

unsafe fn register(token: usize, registration: usize) -> bool {
    if registration == 0
        || inaccessible(registration, 56, true).is_some()
        || method(registration, 2).is_none()
    {
        return false;
    }
    let mut state = registry();
    if state.registrations.contains_key(&registration) {
        return false;
    }
    let Some(record) = state.tokens.get_mut(&token) else {
        return false;
    };
    if adjust(registration, true, true).is_none() {
        return false;
    }
    write(registration, 16, REGISTERED);
    write(registration, 32, token);
    let immediate = record.phase != 0;
    if !immediate {
        record.queue.push(registration);
        relink(token, &record.queue);
    }
    state.registrations.insert(
        registration,
        Registration {
            token,
            dispatch: if immediate {
                Dispatch::Detached
            } else {
                Dispatch::Queued
            },
        },
    );
    drop(state);
    if immediate {
        invoke(registration);
    }
    true
}

pub(crate) unsafe extern "win64" fn register_object(token: usize, registration: usize) {
    if !register(token, registration) {
        log::warn!("ConcRT: rejecting invalid or duplicate cancellation registration");
    }
}

pub(crate) unsafe extern "win64" fn register_callback(
    token: usize,
    callback: usize,
    arg: usize,
    initial_refs: i32,
) -> usize {
    if callback == 0
        || initial_refs < 0
        || !registry().tokens.contains_key(&token)
        || !crate::crash::safe_read(callback as u64, &mut [0])
        || crate::audit_guest_callable(callback, "ConcRT cancellation callback").is_err()
    {
        return 0;
    }
    crate::com::register_static_ptr_slice(&CALLBACK.slots);
    let object = vc_operator_new(REGISTRATION_SIZE);
    if object.is_null() {
        return 0;
    }
    let entry = object as usize;
    object.cast::<u8>().write_bytes(0, REGISTRATION_SIZE);
    write(entry, 0, CALLBACK.slots.as_ptr());
    write(entry, 8, initial_refs);
    write(entry, 16, COMPLETED);
    write(entry, 56, callback);
    write(entry, 64, arg);
    if !register(token, entry) {
        crate::ucrt::heap::free(object);
        return 0;
    }
    entry
}

pub(crate) unsafe extern "win64" fn invoke(registration: usize) {
    let thread = std::thread::current().id();
    let mut state = registry();
    let token = if let Some(entry) = state.registrations.get(&registration) {
        let token = entry.token;
        match entry.dispatch {
            Dispatch::Running(_) => return,
            Dispatch::Skipped => {
                state.registrations.remove(&registration);
                drop(state);
                release(registration);
                return;
            }
            Dispatch::Queued => remove_queued(&mut state, token, registration),
            Dispatch::Detached => (),
        }
        token
    } else {
        // A separately constructed registration can invoke its own virtual
        // callback once. It must have an outstanding callback reference.
        if inaccessible(registration, 40, true).is_some()
            || read::<u32>(registration, 16) != REGISTERED
            || read::<i32>(registration, 8) <= 0
            || method(registration, 2).is_none()
        {
            return;
        }
        read::<usize>(registration, 32)
    };
    state.registrations.insert(
        registration,
        Registration {
            token,
            dispatch: Dispatch::Running(thread),
        },
    );
    let tid = GetCurrentThreadId();
    write(registration, 16, tid);
    drop(state);
    if let Some(callback) = method(registration, 2) {
        crate::call_guest8(callback, registration as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    let mut state = registry();
    if read::<u32>(registration, 16) == tid {
        write(registration, 16, COMPLETED);
    }
    state.registrations.remove(&registration);
    FINISHED.notify_all();
    drop(state);
    release(registration);
}

pub(crate) unsafe extern "win64" fn deregister(token: usize, registration: usize) {
    let me = std::thread::current().id();
    let mut state = registry();
    loop {
        let Some(entry) = state.registrations.get_mut(&registration) else {
            return;
        };
        if entry.token != token {
            return;
        }
        match entry.dispatch {
            Dispatch::Queued => {
                remove_queued(&mut state, token, registration);
                state.registrations.remove(&registration);
                write(registration, 16, REMOVED);
                drop(state);
                release(registration);
                return;
            }
            Dispatch::Detached => {
                entry.dispatch = Dispatch::Skipped;
                write(registration, 16, SKIPPED);
                return;
            }
            Dispatch::Skipped => return,
            Dispatch::Running(owner) if owner == me => return,
            Dispatch::Running(_) => {
                write(registration, 16, REMOVED);
                state = FINISHED.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

pub(crate) unsafe extern "win64" fn cancel(token: usize) {
    let mut state = registry();
    let Some(record) = state.tokens.get_mut(&token) else {
        return;
    };
    if record.phase != 0 {
        return;
    }
    let event = record.event;
    record.phase = 1;
    write(token, 16, 1u32);
    write(token, 96, 0usize);
    let callbacks = std::mem::take(&mut record.queue);
    for registration in &callbacks {
        if let Some(entry) = state.registrations.get_mut(registration) {
            entry.dispatch = Dispatch::Detached;
        }
    }
    drop(state);
    tasks::cancel_from_token(token);
    for registration in callbacks {
        invoke(registration);
    }
    let mut state = registry();
    if let Some(record) = state.tokens.get_mut(&token) {
        if record.phase != 1 || record.event != event {
            return;
        }
        record.phase = 2;
        write(token, 16, 2u32);
        let mut event = ConcrtEvent {
            handle: record.event as _,
        };
        event_set(&mut event);
    }
}

// An unrecognized pointer cannot confer lifetime or cancellation rights.
pub(crate) unsafe fn retain(token: usize) -> Option<bool> {
    let state = registry();
    let record = state.tokens.get(&token)?;
    adjust(token, true, false)?;
    Some(record.phase != 0)
}

unsafe extern "win64" fn cancel_collection(group: *mut tasks::Collection) {
    tasks::m120_stc_cancel(group);
}

pub(crate) unsafe fn attach(group: *mut tasks::Collection, token: usize) -> Option<usize> {
    retain(token)?;
    let method = cancel_collection as *const () as usize;
    crate::register_native_va(method as u64, method);
    let entry = register_callback(token, method, group as usize, 1);
    if entry == 0 {
        release(token);
        return None;
    }
    Some(entry | 1)
}

// The inline destructor tests the low bit to distinguish a registration
// from a direct token. Null and 2 are sentinels and carry no references.
pub(crate) unsafe extern "win64" fn cleanup(group: *mut tasks::Collection) {
    if group.is_null() {
        return;
    }
    let field = group.cast::<u8>().add(16).cast::<usize>();
    let raw = field.read_unaligned();
    if raw <= 2 {
        return;
    }
    let token = if raw & 1 != 0 {
        let registration = raw & !1;
        if inaccessible(registration, 40, false).is_some() {
            return;
        }
        let token = read::<usize>(registration, 32);
        // VC11 performs the structured destructor inline and enters here
        // directly. Drain only a registration for this precise collection.
        if read::<usize>(registration, 0) == CALLBACK.slots.as_ptr() as usize
            && inaccessible(registration, REGISTRATION_SIZE, false).is_none()
            && read::<usize>(registration, 56) == cancel_collection as *const () as usize
            && read::<usize>(registration, 64) == group as usize
        {
            deregister(token, registration);
        }
        release(registration);
        token
    } else {
        raw
    };
    release(token);
}

#[cfg(test)]
mod tests;
