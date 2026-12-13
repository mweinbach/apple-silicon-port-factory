//! RPC_ASYNC_STATE ownership and local completion. Layout and notification
//! contracts follow Wine 12.0-rc2 include/rpcasync.h, dlls/rpcrt4/rpc_async.c
//! (Copyright 2007 Robert Shearman for CodeWeavers) and rpc_message.c
//! (Copyright 2001-2002 Ove Kåven, TransGaming Technologies, 2004 Filip
//! Navara, 2006 CodeWeavers). LGPL-2.1-or-later.
//!
//! RuntimeInfo is an opaque token tied to one live call. Dispatch may
//! finish inline. The caller consumes the result through Complete.

use super::calls::{self, Signal};
use super::com::interpreter::local::Reply;
use super::ndr::{read, stub::set};
use super::*;
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const INVALID_HANDLE: i32 = 1914;
const INVALID_CALL: i32 = 1915;
const PENDING: i32 = 997;
const SIZE: usize = 112;
const SIGNATURE: u32 = 0x4359_5341;

type Result<T> = std::result::Result<T, i32>;

#[derive(Clone)]
enum Notification {
    None,
    Event(usize),
    Apc(usize, std::sync::Weak<crate::thread::ThreadObj>),
    Io(usize, u32, usize, usize),
    Window(usize, u32),
    Callback(usize),
}

impl Notification {
    unsafe fn capture(state: usize) -> Result<Self> {
        // This transport delivers whole messages and only reports
        // RpcCallComplete, never send-complete or partial transfers.
        if read::<u32>(state, 12)? != 0 {
            return Err(CANNOT_SUPPORT);
        }
        let kind = read::<u32>(state, 44)?;
        if kind == 0 {
            return Ok(Self::None);
        }
        let target = read::<usize>(state, 48)?;
        match kind {
            1 if crate::handles::get_as::<crate::handles::Event>(target as _).is_some() => {
                Ok(Self::Event(target))
            }
            2 if guest_callback(target) && crate::has_guest_dispatcher() => {
                // Resolve the current-thread pseudo-handle at registration.
                // The thread which eventually sends can be different.
                let handle = read::<usize>(state, 56)?;
                let thread = crate::kernel32::threads::thread_obj(handle as _)
                    .filter(|t| t.exit_code().is_none())
                    .ok_or(INVALID_ARG)?;
                Ok(Self::Apc(target, Arc::downgrade(&thread)))
            }
            3 if crate::handles::get_as::<crate::kernel32::file::IoCompletionPort>(target as _)
                .is_some() =>
            {
                Ok(Self::Io(
                    target,
                    read(state, 56)?,
                    read(state, 64)?,
                    read(state, 72)?,
                ))
            }
            4 if crate::user32::window::IsWindow(target as _) != 0 => {
                Ok(Self::Window(target, read(state, 56)?))
            }
            5 if guest_callback(target) => Ok(Self::Callback(target)),
            _ => Err(INVALID_ARG),
        }
    }

    unsafe fn fire(self, state: usize) -> Result<()> {
        // No lock is held. A callback may immediately complete the call,
        // free the message and reuse the state.
        let saved = crate::teb::last_error();
        let ok = match self {
            Self::None => return Ok(()),
            Self::Event(h) => crate::kernel32::threads::SetEvent(h as _),
            Self::Apc(f, thread) => {
                // The native APC queue already carries the three Win64
                // arguments of RPCNOTIFICATION_ROUTINE. Queue only a guest
                // target. The caller retains pAsync until the alertable wait.
                if let Some(thread) = thread.upgrade().filter(|t| {
                    t.exit_code().is_none() && guest_callback(f) && crate::has_guest_dispatcher()
                }) {
                    crate::thread::queue_native_apc(&thread, Some(f), [state, 0, 0]);
                    1
                } else {
                    0
                }
            }
            Self::Io(h, bytes, key, ov) => {
                crate::kernel32::file::PostQueuedCompletionStatus(h as _, bytes, key, ov as _)
            }
            Self::Window(hwnd, msg) => crate::user32::message::PostMessageW(hwnd as _, msg, 0, 0),
            Self::Callback(f) if guest_callback(f) => {
                crate::call_guest8(f, state as u64, 0, 0, 0, 0, 0, 0, 0);
                1
            }
            Self::Callback(_) => 0,
        };
        crate::teb::set_last_error(saved);
        if ok == 0 {
            Err(INVALID_ARG)
        } else {
            Ok(())
        }
    }
}

enum Role {
    Raw(usize),
    Client(Option<Box<Reply>>),
    Server { width: usize, value: u64 },
}

struct Pending {
    token: usize,
    role: Role,
    signal: Arc<Signal>,
    notify: Notification,
    status: Option<i32>,
}

#[derive(Default)]
struct Registry {
    last: u32,
    live: HashMap<usize, Pending>,
}

static CALLS: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

unsafe fn token(state: usize) -> Result<usize> {
    if !accessible(state, SIZE, true) || read::<[u32; 2]>(state, 0)? != [SIZE as u32, SIGNATURE] {
        return Err(INVALID_HANDLE);
    }
    read(state, 32)
}

impl Registry {
    unsafe fn find(&mut self, state: usize) -> Result<&mut Pending> {
        let token = token(state)?;
        self.live
            .get_mut(&state)
            .filter(|call| {
                call.token == token
                    && (matches!(call.role, Role::Raw(_)) || read::<usize>(state, 16) == Ok(token))
            })
            .ok_or(INVALID_HANDLE)
    }
}

pub(super) unsafe fn initialize(state: usize, size: u32) -> i32 {
    if size as usize != SIZE || !accessible(state, SIZE, true) {
        return INVALID_ARG;
    }
    let calls = defer_lock(&CALLS);
    if calls.live.contains_key(&state) {
        return INVALID_CALL;
    }
    // Preserve UserInfo, Event, NotificationType and the caller's union.
    set(state, 0, [size, SIGNATURE, 0, 0]);
    set(state, 16, 0usize);
    set(state, 32, 0usize);
    set(state, 80, [0usize; 4]);
    OK
}

pub(super) unsafe fn attach(state: usize, message: usize, signal: Arc<Signal>) -> Result<()> {
    if !outputs(&[(state, SIZE), (message, 80)]) {
        return Err(INVALID_HANDLE);
    }
    bind(state, Role::Raw(message), signal)
}

unsafe fn bind(state: usize, role: Role, signal: Arc<Signal>) -> Result<()> {
    if token(state)? != 0 {
        return Err(INVALID_CALL);
    }
    let notify = Notification::capture(state)?;
    let mut calls = defer_lock(&CALLS);
    if calls.live.contains_key(&state) || token(state)? != 0 {
        return Err(INVALID_CALL);
    }
    calls.live.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    calls.last = calls.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
    let token = 0x4153_5900_0000_0000usize | calls.last as usize;
    if !matches!(role, Role::Raw(_)) {
        set(state, 16, token);
    }
    calls.live.insert(
        state,
        Pending {
            token,
            role,
            signal,
            notify,
            status: None,
        },
    );
    set(state, 32, token);
    Ok(())
}

pub(super) unsafe fn update(state: usize) -> Result<()> {
    token(state)?;
    let notify = Notification::capture(state)?;
    let mut calls = defer_lock(&CALLS);
    let call = calls.find(state)?;
    if call.status.is_some() {
        return Err(INVALID_CALL);
    }
    call.notify = notify;
    Ok(())
}

pub(super) unsafe fn detach(state: usize, message: usize) {
    let mut calls = defer_lock(&CALLS);
    if calls
        .live
        .get(&state)
        .is_some_and(|c| matches!(c.role,Role::Raw(m) if m==message))
    {
        if calls.find(state).is_ok() {
            set(state, 32, 0usize);
        }
        calls.live.remove(&state);
    }
}

pub(super) unsafe fn finish(state: usize, status: i32) -> Result<()> {
    let notify = {
        let mut calls = defer_lock(&CALLS);
        let call = calls.find(state)?;
        if call.status.is_some() {
            return Err(INVALID_CALL);
        }
        call.status = Some(status);
        set(state, 40, 0u32); // RpcCallComplete
        call.notify.clone()
    };
    notify.fire(state)
}

pub(super) unsafe fn status(state: usize) -> i32 {
    defer_lock(&CALLS)
        .find(state)
        .map(|call| call.status.unwrap_or(PENDING))
        .unwrap_or_else(|e| e)
}

pub(super) unsafe fn begin(state: usize, signal: Arc<Signal>) -> Result<()> {
    bind(state, Role::Client(None), signal)
}

pub(super) unsafe fn deliver(state: usize, reply: Result<Reply>) -> Result<()> {
    let status = {
        let mut calls = defer_lock(&CALLS);
        let call = match calls.find(state) {
            Ok(call) => call,
            Err(e) => {
                // The caller replaced the state during dispatch.
                calls.live.remove(&state);
                return Err(e);
            }
        };
        let Role::Client(output) = &mut call.role else {
            return Err(INVALID_CALL);
        };
        match reply {
            Ok(reply) => {
                *output = Some(Box::new(reply));
                OK
            }
            Err(e) => e,
        }
    };
    finish(state, status)
}

// A local async manager can complete or fault before returning. We cannot
// retain stack references across a background callback, so uncompleted
// calls return RPC_S_INVALID_ASYNC_CALL and never commit outputs.
pub(super) unsafe fn server(width: usize, invoke: impl FnOnce(usize) -> Result<()>) -> Result<u64> {
    let mut storage = [0usize; SIZE / 8];
    let state = storage.as_mut_ptr() as usize;
    let frame = calls::current().ok_or(calls::NO_CALL)?;
    let status = initialize(state, SIZE as u32);
    if status != OK {
        return Err(status);
    }
    bind(
        state,
        Role::Server { width, value: 0 },
        frame.signal.clone(),
    )?;
    let invoked = invoke(state);
    let call = defer_lock(&CALLS)
        .live
        .remove(&state)
        .ok_or(INVALID_HANDLE)?;
    invoked?;
    frame.signal.result()?;
    if token(state)? != call.token || read::<usize>(state, 16)? != call.token {
        return Err(INVALID_HANDLE);
    }
    match (call.role, call.status) {
        (Role::Server { value, .. }, Some(OK)) => Ok(value),
        _ => Err(INVALID_CALL),
    }
}

pub(super) unsafe fn complete(state: usize, reply: *mut c_void) -> Result<()> {
    let message = {
        let mut calls = defer_lock(&CALLS);
        let call = calls.find(state)?;
        match &mut call.role {
            Role::Server { width, value } => {
                if call.status.is_some() {
                    return Err(INVALID_CALL);
                }
                if *width == 0 {
                    if !reply.is_null() {
                        return Err(INVALID_ARG);
                    }
                } else {
                    if !accessible(reply as usize, *width, false) {
                        return Err(INVALID_ARG);
                    }
                    ptr::copy_nonoverlapping(
                        reply.cast::<u8>(),
                        ptr::addr_of_mut!(*value).cast::<u8>(),
                        *width,
                    );
                }
                call.status = Some(OK);
                return Ok(());
            }
            Role::Client(output) => {
                let status = call.status.ok_or(PENDING)?;
                if status == OK {
                    output
                        .as_ref()
                        .ok_or(INVALID_CALL)?
                        .complete(reply as usize)?;
                }
                calls.live.remove(&state);
                set(state, 16, 0usize);
                set(state, 32, 0usize);
                return if status == OK { Ok(()) } else { Err(status) };
            }
            Role::Raw(message) => {
                call.status.ok_or(PENDING)?;
                // A raw RPC_MESSAGE has no MIDL return-value descriptor.
                if !reply.is_null() {
                    return Err(INVALID_ARG);
                }
                *message
            }
        }
    };
    transport::receive(message)
}

pub(super) unsafe fn cancel(state: usize, code: i32) -> i32 {
    let mut calls = defer_lock(&CALLS);
    let call = match calls.find(state) {
        Ok(call) => call,
        Err(status) => return status,
    };
    if call.status.is_some() {
        return INVALID_CALL;
    }
    call.signal
        .cancel(if code == 0 { calls::CANCELLED } else { code })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apc_notification_waits_for_its_target_and_accepts_reentrant_status() {
        use crate::kernel32::memory::{
            virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
        };
        unsafe fn invoke(
            target: u64,
            state: u64,
            data: u64,
            event: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let state = state as usize;
            assert_eq!(read::<usize>(state, 48), Ok(target as usize));
            assert_eq!((data, event, status(state)), (0, 0, OK));
            set(state, 24, 1usize);
            0
        }
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(Some(invoke));
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            let mut bytes = [0u8; SIZE + 1];
            let mut body = [0u8; 80];
            let state = bytes.as_mut_ptr().add(1) as usize;
            let msg = body.as_mut_ptr() as usize;
            assert_eq!(initialize(state, SIZE as u32), OK);
            set(state, 44, 2u32);
            set(state, 48, code);
            assert_eq!(attach(state, msg, Arc::default()), Err(INVALID_ARG));
            assert_eq!(token(state), Ok(0));
            set(state, 56, crate::handles::CURRENT_THREAD as usize);
            attach(state, msg, Arc::default()).unwrap();
            finish(state, OK).unwrap();
            assert_eq!(read::<usize>(state, 24), Ok(0));
            crate::thread::run_pending_apcs();
            assert_eq!(read::<usize>(state, 24), Ok(1));
            detach(state, msg);
            virtual_free(code, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn unaligned_state_is_bound_to_one_live_message_and_token() {
        unsafe {
            let mut bytes = [0u8; SIZE + 1];
            let state = bytes.as_mut_ptr().add(1) as usize;
            let mut body = [0u8; 80];
            let msg = body.as_mut_ptr() as usize;
            let signal = Arc::new(Signal::default());
            assert_eq!(status(state), INVALID_HANDLE);
            assert_eq!(initialize(state, SIZE as u32), OK);
            assert_eq!(
                attach(state, state + 8, signal.clone()),
                Err(INVALID_HANDLE)
            );
            set(state, 44, 1u32);
            assert_eq!(attach(state, msg, signal.clone()), Err(INVALID_ARG));
            assert_eq!(token(state), Ok(0));
            set(state, 44, 0u32);
            assert_eq!(attach(state, msg, signal.clone()), Ok(()));
            let id = token(state).unwrap();
            assert_ne!(id, 0);
            assert_eq!(initialize(state, SIZE as u32), INVALID_CALL);
            assert_eq!(status(state), PENDING);
            assert_eq!(complete(state, ptr::null_mut()), Err(PENDING));
            set(state, 32, id + 1);
            assert_eq!(status(state), INVALID_HANDLE);
            assert_eq!(cancel(state, 44), INVALID_HANDLE);
            assert!(signal.result().is_ok());
            set(state, 32, id);
            assert_eq!(cancel(state, 44), OK);
            assert_eq!(signal.result(), Err(44));
            assert_eq!(finish(state, 44), Ok(()));
            assert_eq!(finish(state, 45), Err(INVALID_CALL));
            assert_eq!(status(state), 44);
            assert_eq!(cancel(state, 45), INVALID_CALL);
            detach(state, msg + 1);
            assert_eq!(status(state), 44);
            detach(state, msg);
            assert_eq!(status(state), INVALID_HANDLE);
            assert_eq!(token(state), Ok(0));
        }
    }
}
