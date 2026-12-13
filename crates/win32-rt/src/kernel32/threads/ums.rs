//! Windows 10 user-mode scheduling metadata and scheduler startup.
//! ABI from Wine 12.0-rc2 include/winnt.h and include/winbase.h.
//! Follow Microsoft Learn's UMS functions. PROC_THREAD_ATTRIBUTE_UMS_THREAD
//! cannot bind a worker without a switch on kernel block. Do not synthesize
//! completions or execute an unbound entry point.

use crate::handles::{self, Event, WaitResult};
use crate::kernel32::{guest, threadpool};
use crate::thread::defer_lock;
use crate::types::{err, BOOL, HANDLE, TRUE};
use crate::{ntdll, teb};
use std::cell::Cell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

const ERROR_BUSY: u32 = 170;
const UMS_VERSION: u32 = 0x100;

#[derive(Default, Clone, Copy)]
struct Context {
    user: usize,
    teb: usize,
    scheduler: bool,
}

struct Completion {
    event: Arc<Event>,
    handle: usize,
}

impl Completion {
    fn is_live(&self) -> bool {
        handles::get_as::<Event>(self.handle as HANDLE)
            .is_some_and(|event| Arc::ptr_eq(&self.event, &event))
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        if self.is_live() {
            handles::close(self.handle as HANDLE);
        }
    }
}

static CONTEXTS: LazyLock<Mutex<HashMap<usize, Context>>> = LazyLock::new(Mutex::default);
static LISTS: LazyLock<Mutex<HashMap<usize, Arc<Completion>>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicUsize = AtomicUsize::new(0x554d_5300_0000);

thread_local! {
    static CURRENT: Cell<usize> = const { Cell::new(0) };
}

fn identity() -> usize {
    NEXT.fetch_add(16, Ordering::Relaxed)
}

pub unsafe extern "win64" fn CreateUmsThreadContext(out: *mut HANDLE) -> BOOL {
    if out.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let id = identity();
    defer_lock(&CONTEXTS).insert(id, Context::default());
    if let Err(e) = guest::write(out, &id.to_le_bytes()) {
        defer_lock(&CONTEXTS).remove(&id);
        return guest::fail(e);
    }
    TRUE
}

pub unsafe extern "win64" fn DeleteUmsThreadContext(ctx: HANDLE) -> BOOL {
    let mut contexts = defer_lock(&CONTEXTS);
    match contexts.get(&(ctx as usize)) {
        Some(c) if c.scheduler => guest::fail(ERROR_BUSY),
        Some(_) => {
            contexts.remove(&(ctx as usize));
            TRUE
        }
        None => guest::fail(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn QueryUmsThreadInformation(
    ctx: HANDLE,
    class: u32,
    buffer: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    let Some(state) = defer_lock(&CONTEXTS).get(&(ctx as usize)).copied() else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    // Only a bound thread has a TEB. Neither an unbound context nor a
    // running scheduler is suspended or terminated. BOOLEAN is one byte.
    let (value, size) = match class {
        1 => (state.user, 8u32),
        4 => (state.teb, 8),
        5 | 6 => (0, 1),
        _ => {
            return guest::fail(ntdll::RtlNtStatusToDosError(
                ntdll::STATUS_INVALID_INFO_CLASS,
            ))
        }
    };
    if !needed.is_null() {
        if let Err(e) = guest::write(needed, &size.to_le_bytes()) {
            return guest::fail(e);
        }
    }
    if len < size {
        return guest::fail(ntdll::RtlNtStatusToDosError(
            ntdll::STATUS_INFO_LENGTH_MISMATCH,
        ));
    }
    match guest::write(buffer, &value.to_le_bytes()[..size as usize]) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn SetUmsThreadInformation(
    ctx: HANDLE,
    class: u32,
    buffer: *const u8,
    len: u32,
) -> BOOL {
    if class != 1 {
        return guest::fail(ntdll::RtlNtStatusToDosError(
            ntdll::STATUS_INVALID_INFO_CLASS,
        ));
    }
    if len != 8 {
        return guest::fail(ntdll::RtlNtStatusToDosError(
            ntdll::STATUS_INFO_LENGTH_MISMATCH,
        ));
    }
    let user = match guest::read::<8>(buffer) {
        Ok(bytes) => usize::from_le_bytes(bytes),
        Err(e) => return guest::fail(e),
    };
    let mut contexts = defer_lock(&CONTEXTS);
    let Some(context) = contexts.get_mut(&(ctx as usize)) else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    context.user = user;
    TRUE
}

pub unsafe extern "win64" fn CreateUmsCompletionList(out: *mut HANDLE) -> BOOL {
    if out.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let id = identity();
    let event = Arc::new(Event::new(true, false, None));
    let handle = handles::insert(event.clone()) as usize;
    let list = Arc::new(Completion { event, handle });
    defer_lock(&LISTS).insert(id, list);
    if let Err(e) = guest::write(out, &id.to_le_bytes()) {
        let removed = defer_lock(&LISTS).remove(&id);
        drop(removed);
        return guest::fail(e);
    }
    TRUE
}

pub unsafe extern "win64" fn DeleteUmsCompletionList(list: HANDLE) -> BOOL {
    let removed = {
        let mut lists = defer_lock(&LISTS);
        match lists.get(&(list as usize)) {
            None => return guest::fail(err::ERROR_INVALID_PARAMETER),
            Some(c) if Arc::strong_count(c) != 1 => return guest::fail(ERROR_BUSY),
            _ => lists.remove(&(list as usize)),
        }
    };
    drop(removed);
    TRUE
}

pub unsafe extern "win64" fn GetUmsCompletionListEvent(list: HANDLE, out: *mut HANDLE) -> BOOL {
    let Some(list) = defer_lock(&LISTS).get(&(list as usize)).cloned() else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    if !list.is_live() {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    }
    match guest::write(out, &list.handle.to_le_bytes()) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn DequeueUmsCompletionListItems(
    list: HANDLE,
    timeout: u32,
    out: *mut HANDLE,
) -> BOOL {
    let Some(list) = defer_lock(&LISTS).get(&(list as usize)).cloned() else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    if !guest::writable(out, 8) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    if timeout == u32::MAX {
        // No bound workers can deliver a completion to an infinite wait.
        return guest::fail(err::ERROR_NOT_SUPPORTED);
    }
    match handles::wait_for(&[list.event.clone()], false, timeout, false) {
        WaitResult::Timeout => guest::fail(err::ERROR_TIMEOUT),
        WaitResult::Failed(e) => guest::fail(e),
        WaitResult::Object(_) => {
            // A shared list can be empty by the time a waiter wakes.
            list.event.reset();
            match guest::write(out, &[0; 8]) {
                Ok(()) => TRUE,
                Err(e) => guest::fail(e),
            }
        }
        _ => guest::fail(err::ERROR_GEN_FAILURE),
    }
}

pub unsafe extern "win64" fn GetNextUmsListItem(ctx: HANDLE) -> HANDLE {
    // A freshly created or scheduler context has no successor.
    if !defer_lock(&CONTEXTS).contains_key(&(ctx as usize)) {
        guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    null_mut()
}

pub unsafe extern "win64" fn GetCurrentUmsThread() -> HANDLE {
    let current = CURRENT.get();
    if current == 0 {
        guest::fail(err::ERROR_NOT_FOUND);
    }
    current as HANDLE
}

pub unsafe extern "win64" fn EnterUmsSchedulingMode(info: *const u8) -> BOOL {
    if CURRENT.get() != 0 || info.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = match guest::read::<32>(info) {
        Ok(bytes) => bytes,
        Err(e) => return guest::fail(e),
    };
    let ptr = |i| usize::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
    let callback = ptr(16);
    if bytes[..4] != UMS_VERSION.to_le_bytes() || !threadpool::valid_callback(callback) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let Some(_list) = defer_lock(&LISTS).get(&ptr(8)).cloned() else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    let id = identity();
    defer_lock(&CONTEXTS).insert(
        id,
        Context {
            scheduler: true,
            teb: teb::current() as usize,
            user: 0,
        },
    );
    CURRENT.set(id);
    // UmsSchedulerStartup, activation payload 0, SchedulerParam.
    crate::call_guest8(callback, 0, 0, ptr(24) as u64, 0, 0, 0, 0, 0);
    CURRENT.set(0);
    defer_lock(&CONTEXTS).remove(&id);
    TRUE
}

pub unsafe extern "win64" fn ExecuteUmsThread(ctx: HANDLE) -> BOOL {
    let Some(c) = defer_lock(&CONTEXTS).get(&(ctx as usize)).copied() else {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    };
    if c.scheduler || CURRENT.get() == 0 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    // An unbound context has no worker entry point or saved stack.
    guest::fail(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn UmsThreadYield(_param: HANDLE) -> BOOL {
    // Only workers may yield. Returning success to a scheduler would
    // incorrectly imply that another runnable thread had been selected.
    if CURRENT.get() == 0 {
        return guest::fail(err::ERROR_NOT_SUPPORTED);
    }
    guest::fail(err::ERROR_INVALID_PARAMETER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts_roundtrip_and_stale_objects_are_rejected() {
        unsafe {
            let mut ctx = null_mut();
            assert_eq!(CreateUmsThreadContext(&mut ctx), TRUE);
            let user = 0x1122334455667788usize.to_le_bytes();
            assert_eq!(SetUmsThreadInformation(ctx, 1, user.as_ptr(), 8), TRUE);
            assert_eq!(SetUmsThreadInformation(ctx, 1, [0; 8].as_ptr(), 7), 0);
            let mut out = [0xcc; 10];
            let mut n = 0;
            let p = out.as_mut_ptr().add(1);
            assert_eq!(QueryUmsThreadInformation(ctx, 1, p, 7, &mut n), 0);
            assert_eq!(n, 8);
            assert_eq!(out, [0xcc; 10]);
            assert_eq!(QueryUmsThreadInformation(ctx, 1, p, 8, &mut n), TRUE);
            assert_eq!(&out[1..9], &user);
            assert_eq!(QueryUmsThreadInformation(ctx, 6, p, 1, &mut n), TRUE);
            assert_eq!((n, out[1], out[2]), (1, 0, user[1]));
            assert_eq!(DeleteUmsThreadContext(ctx), TRUE);
            assert_eq!(DeleteUmsThreadContext(ctx), 0);
            assert_eq!(SetUmsThreadInformation(ctx, 1, user.as_ptr(), 8), 0);
        }
    }

    #[test]
    fn empty_completion_lists_have_real_waitable_events() {
        unsafe {
            let mut list = null_mut();
            let mut event = null_mut();
            assert_eq!(CreateUmsCompletionList(&mut list), TRUE);
            assert_eq!(GetUmsCompletionListEvent(list, &mut event), TRUE);
            assert!(handles::get_as::<Event>(event).is_some());
            let mut out = 0x1234usize as HANDLE;
            assert_eq!(DequeueUmsCompletionListItems(list, 0, &mut out), 0);
            assert_eq!(teb::last_error(), err::ERROR_TIMEOUT);
            assert_eq!(out as usize, 0x1234);
            assert_eq!(DeleteUmsCompletionList(list), TRUE);
            assert!(handles::get_as::<Event>(event).is_none());
            assert_eq!(DeleteUmsCompletionList(list), 0);
        }
    }
}
