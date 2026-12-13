//! Local RPC frames, including nested calls made by a guest dispatch
//! routine. Follow the Windows ThreadObj across host scheduler handoffs.
//! Based on Wine 12.0-rc2 dlls/rpcrt4/rpcrt4_main.c (Copyright 2000
//! Huw D M Davies for CodeWeavers) and include/rpcdce.h (Copyright 2000
//! Francois Gouget). LGPL-2.1-or-later.

use super::*;
use crate::thread::{self, defer_lock, TerminateDeferGuard, ThreadObj};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

pub(super) const NO_CALL: i32 = 1725;
pub(super) const CANCELLED: i32 = 1818;
const NOT_CANCELLED: i32 = 1826;

#[derive(Default)]
struct State {
    status: i32,
    finished: bool,
}

#[derive(Default)]
pub(super) struct Signal {
    state: Mutex<State>,
    done: Condvar,
}

impl Signal {
    pub fn result(&self) -> Result<(), i32> {
        let status = defer_lock(&self.state).status;
        if status == OK {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn cancel(&self, status: i32) -> i32 {
        let mut state = defer_lock(&self.state);
        if state.finished {
            return NO_CALL;
        }
        if state.status == 0 {
            state.status = if status == 0 { CANCELLED } else { status };
        }
        OK
    }

    fn finish(&self) {
        defer_lock(&self.state).finished = true;
        self.done.notify_all();
    }

    fn wait(&self, seconds: i32) -> i32 {
        let until = (seconds >= 0).then(|| Instant::now() + Duration::from_secs(seconds as u64));
        loop {
            let _defer = TerminateDeferGuard::enter();
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.finished {
                return OK;
            }
            let mut period = Duration::from_millis(50);
            if let Some(until) = until {
                period = period.min(until.saturating_duration_since(Instant::now()));
                if period.is_zero() {
                    return 1460;
                } // ERROR_TIMEOUT
            }
            drop(
                self.done
                    .wait_timeout(state, period)
                    .unwrap_or_else(|e| e.into_inner()),
            );
        }
    }
}

#[derive(Clone)]
pub(super) struct Frame {
    pub connection: (usize, bool),
    pub association: Arc<context::server::Association>,
    pub service: (endpoint::Interface, Uuid),
    pub op: usize,
    pub server: usize,
    pub client: usize,
    pub message: usize,
    pub signal: Arc<Signal>,
}

struct Calls {
    owner: Weak<ThreadObj>,
    timeout: i32,
    stack: Vec<Frame>,
}

static THREADS: LazyLock<Mutex<HashMap<u64, Calls>>> = LazyLock::new(Default::default);

fn with_thread(f: impl FnOnce(&mut Calls) -> Result<(), i32>) -> Result<u64, i32> {
    let owner = thread::ensure_current_thread_object();
    let id = owner.obj_id;
    let mut threads = defer_lock(&THREADS);
    if !threads.contains_key(&id) {
        threads.retain(|_, calls| calls.owner.strong_count() > 0);
        threads.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    }
    let calls = threads.entry(id).or_insert_with(|| Calls {
        owner: Arc::downgrade(&owner),
        timeout: 0,
        stack: Vec::new(),
    });
    f(calls)?;
    Ok(id)
}

pub(super) struct Active {
    thread: u64,
    frame: Frame,
}

impl Active {
    pub fn push(mut frame: Frame) -> Result<Self, i32> {
        let thread = with_thread(|calls| {
            if calls.stack.len() >= 64 {
                return Err(1721);
            }
            calls.stack.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            frame.connection = frame.association.begin_call();
            calls.stack.push(frame.clone());
            Ok(())
        })?;
        Ok(Self { thread, frame })
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let mut threads = defer_lock(&THREADS);
        if let Some(calls) = threads.get_mut(&self.thread) {
            calls.stack.pop();
            if calls.stack.is_empty() && calls.timeout == 0 {
                threads.remove(&self.thread);
            }
        }
        drop(threads);
        context::server::release(self.frame.server);
        self.frame.signal.finish();
        binding::discard(self.frame.server);
    }
}

pub(super) fn current() -> Option<Frame> {
    let thread = thread::current_thread_object()?;
    defer_lock(&THREADS)
        .get(&thread.obj_id)?
        .stack
        .last()
        .cloned()
}

pub(super) fn borrowed(binding: usize) -> bool {
    defer_lock(&THREADS).values().any(|c| {
        c.stack
            .iter()
            .any(|f| f.server == binding || f.client == binding)
    })
}

pub(super) fn timeout(seconds: i32) -> i32 {
    if seconds < -1 {
        return 1709;
    }
    with_thread(|calls| {
        calls.timeout = seconds;
        Ok(())
    })
    .err()
    .unwrap_or(OK)
}

pub(super) fn cancel(handle: *mut c_void, seconds: Option<i32>) -> i32 {
    if seconds.is_some_and(|s| s < -1) {
        return 1709;
    }
    let Some(target) = crate::kernel32::threads::thread_obj(handle) else {
        return INVALID_ARG;
    };
    let (signal, wait) = {
        let threads = defer_lock(&THREADS);
        let Some(calls) = threads.get(&target.obj_id) else {
            return NO_CALL;
        };
        let Some(frame) = calls.stack.last() else {
            return NO_CALL;
        };
        (frame.signal.clone(), seconds.unwrap_or(calls.timeout))
    };
    let result = signal.cancel(CANCELLED);
    if result != OK
        || wait == 0
        || thread::current_thread_object().is_some_and(|owner| owner.obj_id == target.obj_id)
    {
        return result;
    }
    signal.wait(wait)
}

fn local_frame(binding: usize) -> Result<Frame, i32> {
    let frame = current().ok_or(NO_CALL)?;
    if binding != 0 && binding != frame.server {
        return Err(INVALID_BINDING);
    }
    Ok(frame)
}

/// The connection cookie identifies the association across incoming calls.
/// Do not expose an Arc address or the temporary server binding itself.
pub(super) unsafe fn connection(binding: usize, id: *mut usize, first: *mut i32) -> i32 {
    let frame = match local_frame(binding) {
        Ok(frame) => frame,
        Err(e) => return e,
    };
    if id.is_null() || first.is_null() || !outputs(&[(id as usize, 8), (first as usize, 4)]) {
        return INVALID_ARG;
    }
    id.write_unaligned(frame.connection.0);
    first.write_unaligned(frame.connection.1 as i32);
    OK
}

/// MinGW rpcasync.h RPC_CALL_ATTRIBUTES_V1_{A,W}, V2_{A,W} and the Win64
/// SDK V3 layout. A and W differ only in principal string encoding. A local
/// unauthenticated call has no security provider, principals or client SID.
pub(super) unsafe fn attributes(binding: usize, out: usize) -> i32 {
    use ndr::stub::set;
    const PRINCIPALS: u32 = 2 | 4;
    const ADDRESS: u32 = 8;
    const PID: u32 = 16;
    const LOCAL: u32 = 32;
    const CLIENT_ID: u32 = 128;
    let frame = match local_frame(binding) {
        Ok(frame) => frame,
        Err(e) => return e,
    };
    if !accessible(out, 8, false) {
        return INVALID_ARG;
    }
    let version = (out as *const u32).read_unaligned();
    let flags = ((out + 4) as *const u32).read_unaligned();
    let (bytes, mask) = match version {
        1 => (56, PRINCIPALS),
        2 => (112, 0x7e),
        3 => (120, 0xfe),
        _ => return INVALID_ARG,
    };
    if flags & !mask != 0 || !accessible(out, bytes, true) {
        return INVALID_ARG;
    }
    // RPC_CALL_ATTRIBUTES_V2 specifies a zero output length, leaving
    // the caller's buffer intact, for unsupported principal queries.
    for (flag, len, slot) in [(2, 8, 16), (4, 24, 32)] {
        if flags & flag != 0
            && ndr::read::<u32>(out, len) != Ok(0)
            && ndr::read::<usize>(out, slot) == Ok(0)
        {
            return INVALID_ARG;
        }
    }
    if flags & CLIENT_ID != 0 {
        return 1746; // RPC_S_BINDING_HAS_NO_AUTH
    }
    if flags & ADDRESS != 0 {
        if ndr::read::<usize>(out, 80) == Ok(0) {
            return INVALID_ARG;
        }
        return CANNOT_SUPPORT; // No IP address for ncalrpc
    }
    if flags & 2 != 0 {
        set(out, 8, 0u32);
    }
    if flags & 4 != 0 {
        set(out, 24, 0u32);
    }
    set(out, 40, 1u32); // RPC_C_AUTHN_LEVEL_NONE
    set(out, 44, 0u32); // RPC_C_AUTHN_NONE
    set(out, 48, 0i32); // No NTLM null session
    if version >= 2 {
        set(out, 52, 0i32); // User mode
        set(out, 56, 3u32); // RPC_PROTSEQ_LRPC
        if flags & LOCAL != 0 {
            set(out, 60, 1u32); // rcclLocal
        }
        if flags & PID != 0 {
            set(
                out,
                64,
                crate::kernel32::process::GetCurrentProcessId() as usize,
            );
        }
        set(out, 72, u32::from(frame.signal.result().is_err())); // RPC_CALL_STATUS_CANCELLED
        set(out, 76, 1u32); // rctNormal
        set(out, 88, frame.op as u16);
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&frame.service.0[..16]);
        set(out, 92, uuid);
    }
    OK
}

pub(super) unsafe fn local_address(
    binding: usize,
    buffer: usize,
    size: *mut u32,
    format: *mut u32,
) -> i32 {
    if let Err(e) = local_frame(binding) {
        return e;
    }
    if size.is_null()
        || format.is_null()
        || !readable_slot(size)
        || !outputs(&[(size as usize, 4), (format as usize, 4)])
    {
        return INVALID_ARG;
    }
    let capacity = size.read_unaligned() as usize;
    if capacity != 0 && !accessible(buffer, capacity, true) {
        return INVALID_ARG;
    }
    // RpcLocalAddressFormat describes TCP/IPv4 or TCP/IPv6 addresses.
    CANNOT_SUPPORT
}

pub(super) fn test(handle: usize) -> i32 {
    let Some(active) = current() else {
        return NO_CALL;
    };
    if handle != 0 && active.server != handle {
        return INVALID_BINDING;
    }
    if active.signal.result().is_err() {
        OK
    } else {
        NOT_CANCELLED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndr::stub::set;

    unsafe fn local(client: usize) -> Active {
        let server = binding::local(&binding::peer(client).unwrap(), true, [0; 16]).unwrap();
        Active::push(Frame {
            connection: (0, false),
            association: binding::association(client).unwrap(),
            service: ([0x64; 20], [0; 16]),
            op: 0x103,
            server,
            client,
            message: 0,
            signal: Default::default(),
        })
        .unwrap()
    }

    #[test]
    fn call_attributes_are_confined_to_the_innermost_server_frame() {
        unsafe {
            let mut raw = [0xacu8; 122];
            let out = raw.as_mut_ptr().add(1) as usize;
            let (mut first, mut id) = (-1, 0);
            let (mut client, mut clone) = (0, 0);
            assert_eq!(
                binding::create(Ok("ncalrpc:[calls]".to_owned()), &mut client),
                OK
            );
            assert_eq!(binding::duplicate(client, &mut clone), OK);
            assert_eq!(RpcServerInqCallAttributesW(0, out), NO_CALL);
            let active = local(client);
            assert_eq!(
                I_RpcBindingInqConnId(active.frame.server, &mut id, &mut first),
                OK
            );
            assert!(id != 0 && first == 1);
            assert_eq!(
                I_RpcBindingInqConnId(client, &mut id, &mut first),
                INVALID_BINDING
            );
            assert_eq!(
                I_RpcBindingInqConnId(0, &mut id, ptr::addr_of_mut!(id).cast()),
                INVALID_ARG
            );
            let before = raw;
            assert_eq!(RpcServerInqCallAttributesW(0, out), INVALID_ARG);
            assert_eq!(raw, before);
            set(out, 0, 3u32);
            set(out, 4, 0x80u32);
            let before = raw;
            assert_eq!(RpcServerInqCallAttributesA(0, out), 1746);
            assert_eq!(raw, before);
            let nested = local(clone);
            assert_eq!(
                RpcServerInqCallAttributesA(active.frame.server, out),
                INVALID_BINDING
            );
            let mut same = 0;
            assert_eq!(I_RpcBindingInqConnId(0, &mut same, &mut first), OK);
            assert_eq!((same, first), (id, 0));
            set(out, 4, 0x70u32);
            assert_eq!(RpcServerInqCallAttributesW(0, out), OK);
            assert_eq!(ndr::read::<u32>(out, 56), Ok(3));
            assert_eq!(ndr::read::<usize>(out, 64), Ok(std::process::id() as usize));
            assert_eq!(ndr::read::<u16>(out, 88), Ok(0x103));
            assert_eq!(ndr::read::<Uuid>(out, 92), Ok([0x64; 16]));
            assert_eq!(raw[109..], [0xac; 13]);
            assert_eq!(nested.frame.signal.cancel(CANCELLED), OK);
            assert_eq!(RpcServerInqCallAttributesW(0, out), OK);
            assert_eq!(ndr::read::<u32>(out, 72), Ok(1));
            drop(nested);
            assert_eq!(RpcServerInqCallAttributesA(0, out), OK);
            assert_eq!(ndr::read::<u32>(out, 72), Ok(0));
            let tail = &raw[53..].to_vec();
            set(out, 0, 1u32);
            set(out, 4, 0u32);
            assert_eq!(RpcServerInqCallAttributesA(0, out), OK);
            assert_eq!(&raw[53..], tail.as_slice());
            drop(active);
            assert_eq!(I_RpcBindingInqConnId(0, &mut id, &mut first), NO_CALL);
            assert_eq!(RpcBindingFree(&mut clone), OK);
            assert_eq!(RpcBindingFree(&mut client), OK);
        }
    }

    #[test]
    fn transfer_syntax_and_protection_queries_do_not_overwrite_on_failure() {
        unsafe {
            let mut spec = [0u8; 97];
            let base = spec.as_mut_ptr().add(1) as usize;
            let mut syntax = [0x55; 20];
            let mut count = 9;
            set(base, 0, 96u32);
            assert_eq!(
                I_RpcIfInqTransferSyntaxes(base, &mut syntax, 1, &mut count),
                1730
            );
            assert_eq!((count, syntax), (9, [0x55; 20]));
            set(base, 24, ndr::convert::NDR32);
            assert_eq!(
                I_RpcIfInqTransferSyntaxes(base, ptr::null_mut(), 0, &mut count),
                122
            );
            assert_eq!(count, 1);
            assert_eq!(
                I_RpcIfInqTransferSyntaxes(base, &mut syntax, 1, &mut count),
                OK
            );
            assert_eq!(syntax, ndr::convert::NDR32);
            assert_eq!(RpcMgmtInqDefaultProtectLevel(10, &mut count), OK);
            assert_eq!(RpcMgmtInqDefaultProtectLevel(0xdead, &mut count), 1747);
            assert_eq!(count, 2);
        }
    }
}
