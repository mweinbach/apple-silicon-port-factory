//! In-process ncalrpc server lifecycle. The protocol and listener state
//! transitions follow Wine 12.0-rc2 dlls/rpcrt4/rpc_server.c (Copyright 2001
//! Ove Kåven, TransGaming Technologies, 2004 Filip Navara, 2006-2008 Robert
//! Shearman for CodeWeavers). Policy and vector layouts follow include/rpcdce.h
//! (Copyright 2000 Francois Gouget). LGPL-2.1-or-later.
//!
//! There is no host socket or system-wide registration. A calling guest
//! thread supplies the dispatch stack. Only the process-local endpoints
//! registered below can receive calls.

use super::binding::{Peer, Text};
use super::*;
use crate::thread::{defer_lock, TerminateDeferGuard};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::Duration;

const ALREADY_LISTENING: i32 = 1713;
const NO_PROTSEQS_REGISTERED: i32 = 1714;
const NOT_LISTENING: i32 = 1715;
const NO_BINDINGS: i32 = 1718;
const NO_ENDPOINT: i32 = 1708;
const NOT_AVAILABLE: i32 = 1722;
const TOO_BUSY: i32 = 1723;
const TOO_FEW_CALLS: i32 = 1742;
const ACCESS_DENIED: i32 = 5;
const MAX_ENDPOINTS: usize = 4096;

#[derive(Default)]
struct Server {
    listeners: Vec<Peer>,
    generation: u64,
    waiting: bool,
    running: bool,
    max_calls: u32,
    active: u32,
    stack: usize,
    stats: [u32; 4],
    authorize: usize,
    idle_cleanup: bool,
    socket_sizes: [u32; 2],
    address_change: usize,
    forward_fn: usize,
}

static SERVER: LazyLock<Mutex<Server>> = LazyLock::new(Default::default);
static CHANGED: Condvar = Condvar::new();

// Process defaults queried by the Win64 rpcdcep.h transport helpers. The
// in-process ncalrpc implementation neither opens host sockets nor changes
// host IP addresses. No address-change callback fires for LPC listeners.
pub(super) unsafe fn socket_sizes(receive: *mut u32, send: *mut u32) -> i32 {
    if receive.is_null()
        || send.is_null()
        || !super::outputs(&[(receive as usize, 4), (send as usize, 4)])
    {
        return INVALID_ARG;
    }
    let [incoming, outgoing] = defer_lock(&SERVER).socket_sizes;
    receive.write_unaligned(incoming);
    send.write_unaligned(outgoing);
    OK
}

pub(super) fn configure_sizes(receive: u32, send: u32) -> i32 {
    defer_lock(&SERVER).socket_sizes = [receive, send];
    OK
}

pub(super) fn set_address_change(callback: usize) -> i32 {
    if callback != 0 && !guest_callback(callback) {
        return INVALID_ARG;
    }
    defer_lock(&SERVER).address_change = callback;
    OK
}

pub(super) fn address_change() -> usize {
    let callback = defer_lock(&SERVER).address_change;
    if callback != 0 && !guest_callback(callback) {
        return 0;
    }
    callback
}

// rpcdcep.h I_RpcServerRegisterForwardFunction. Validates and records a
// process-local forwarding callback; in-process ncalrpc does not perform
// remote endpoint forwarding.
pub(super) fn register_forward(callback: usize) -> i32 {
    if callback != 0 && !guest_callback(callback) {
        return INVALID_ARG;
    }
    defer_lock(&SERVER).forward_fn = callback;
    OK
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn forward_function() -> usize {
    let callback = defer_lock(&SERVER).forward_fn;
    if callback != 0 && !guest_callback(callback) {
        return 0;
    }
    callback
}

unsafe fn options(security: *const c_void, policy: *const u8) -> Result<(), i32> {
    // No OS descriptor can be enforced by this local transport.
    if !security.is_null() {
        return Err(CANNOT_SUPPORT);
    }
    if !policy.is_null() {
        let [size, endpoints, nics] =
            ndr::read::<[u32; 3]>(policy as usize, 0).map_err(|_| INVALID_ARG)?;
        if size != 12 {
            return Err(INVALID_ARG);
        }
        if endpoints != 0 || nics != 0 {
            return Err(CANNOT_SUPPORT);
        }
    }
    Ok(())
}

fn protocol_name(protocol: &str) -> Result<(), i32> {
    if protocol != "ncalrpc" {
        return Err(protocol::classify(protocol.as_bytes()));
    }
    Ok(())
}

fn register(peers: Vec<Peer>) -> Result<(), i32> {
    let mut state = defer_lock(&SERVER);
    state
        .listeners
        .try_reserve(peers.len())
        .map_err(|_| OUT_OF_MEMORY)?;
    let old = state.listeners.len();
    for peer in peers {
        if state
            .listeners
            .iter()
            .any(|current| peer.dynamic || current.endpoint.eq_ignore_ascii_case(&peer.endpoint))
        {
            continue;
        }
        if state.listeners.len() >= MAX_ENDPOINTS {
            state.listeners.truncate(old);
            return Err(OUT_OF_MEMORY);
        }
        state.listeners.push(peer);
    }
    Ok(())
}

pub(super) unsafe fn use_endpoint<T: Text>(
    address: *const T,
    protocol: *const T,
    endpoint: *const T,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    let result = (|| {
        protocol_name(&T::read_text(protocol)?)?;
        options(security, policy)?;
        let address = T::read_text(address)?;
        let dynamic = endpoint.is_null();
        let endpoint = if dynamic {
            let guid = super::super::new_guid();
            format!(
                "LRPC-{}",
                super::super::guid_string(guid.as_ptr()).trim_matches(['{', '}'])
            )
        } else {
            let name = T::read_text(endpoint)?;
            if name.is_empty() {
                return Err(1706);
            }
            name
        };
        register(vec![Peer::local(address, endpoint, dynamic)?])
    })();
    result.err().unwrap_or(OK)
}

pub(super) unsafe fn use_all(security: *const c_void, policy: *const u8) -> i32 {
    use_endpoint(
        ptr::null(),
        b"ncalrpc\0".as_ptr(),
        ptr::null(),
        security,
        policy,
    )
}

pub(super) unsafe fn use_interface<T: Text>(
    protocol: Option<*const T>,
    spec: *const u8,
    security: *const c_void,
    policy: *const u8,
) -> i32 {
    let result = (|| {
        if let Some(name) = protocol {
            protocol_name(&T::read_text(name)?)?;
        }
        options(security, policy)?;
        endpoint::interface(spec)?;
        let count = spec.add(56).cast::<u32>().read_unaligned() as usize;
        let entries = spec.add(64).cast::<usize>().read_unaligned();
        if count == 0 {
            return Err(NO_ENDPOINT);
        }
        if count > MAX_ENDPOINTS || !accessible(entries, count * 16, false) {
            return Err(INVALID_ARG);
        }
        let mut peers = Vec::new();
        peers.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
        for i in 0..count {
            let [proto, address] = ((entries + i * 16) as *const [*const u8; 2]).read_unaligned();
            if u8::read_text(proto)? != "ncalrpc" {
                continue;
            }
            let name = u8::read_text(address)?;
            if name.is_empty() {
                return Err(1706);
            }
            peers.push(Peer::local(String::new(), name, false)?);
        }
        if peers.is_empty() {
            return Err(NO_ENDPOINT);
        }
        register(peers)
    })();
    result.err().unwrap_or(OK)
}

// RPC_BINDING_VECTOR and RPC_IF_ID_VECTOR have the same Win64 header.
// Materialize each member before publishing any pointer. All of the
// existing vector-free APIs can then consume these exact allocations.
unsafe fn vector<T>(
    out: *mut *mut u8,
    items: &[T],
    empty: i32,
    create: impl Fn(&T) -> Result<usize, i32>,
    release: impl Fn(usize),
) -> i32 {
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    if items.is_empty() {
        out.write_unaligned(ptr::null_mut());
        return empty;
    }
    if items.len() >= ndr::LIMIT / 8 {
        return OUT_OF_MEMORY;
    }
    let data = crate::heap::alloc(8 + 8 * items.len(), true).cast::<usize>();
    if data.is_null() {
        return OUT_OF_MEMORY;
    }
    data.cast::<u32>().write_unaligned(items.len() as u32);
    for (i, item) in items.iter().enumerate() {
        match create(item) {
            Ok(value) => data.add(i + 1).write_unaligned(value),
            Err(e) => {
                for n in 1..=i {
                    release(data.add(n).read_unaligned());
                }
                crate::heap::free(data.cast());
                return e;
            }
        }
    }
    out.write_unaligned(data.cast());
    OK
}

pub(super) fn local_peers() -> Result<Vec<Peer>, i32> {
    let state = defer_lock(&SERVER);
    if state.listeners.is_empty() {
        return Err(NO_BINDINGS);
    }
    Ok(state.listeners.clone())
}

pub(super) unsafe fn bindings(out: *mut *mut u8) -> i32 {
    let peers = defer_lock(&SERVER).listeners.clone();
    vector(
        out,
        &peers,
        NO_BINDINGS,
        |peer| binding::local(peer, false, [0; 16]),
        |id| {
            binding::discard(id);
        },
    )
}

pub(super) fn listen(minimum: u32, maximum: u32, immediate: u32) -> i32 {
    {
        let mut state = defer_lock(&SERVER);
        if state.listeners.is_empty() {
            return NO_PROTSEQS_REGISTERED;
        }
        if state.waiting {
            return ALREADY_LISTENING;
        }
        if maximum == 0 || maximum < minimum {
            return TOO_FEW_CALLS;
        }
        state.max_calls = maximum;
        state.generation = state.generation.wrapping_add(1);
        state.running = true;
        state.waiting = true;
    }
    if immediate != 0 {
        OK
    } else {
        wait()
    }
}

pub(super) fn wait() -> i32 {
    // Wait for the same generation only. Permit another waiter to consume
    // the stopped state before this thread wakes up.
    let generation = {
        let state = defer_lock(&SERVER);
        if !state.waiting {
            return NOT_LISTENING;
        }
        state.generation
    };
    if unsafe { I_RpcGetCurrentCallHandle() } != 0 {
        return 1791;
    }
    loop {
        let _defer = TerminateDeferGuard::enter();
        let mut state = SERVER.lock().unwrap_or_else(|e| e.into_inner());
        if state.generation != generation || !state.waiting {
            return OK;
        }
        if !state.running && state.active == 0 {
            state.waiting = false;
            CHANGED.notify_all();
            return OK;
        }
        // A short timed sleep lets a pending thread termination take effect.
        drop(
            CHANGED
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
}

pub(super) fn available(peer: &Peer) -> bool {
    let state = defer_lock(&SERVER);
    state.running
        && state
            .listeners
            .iter()
            .any(|p| p.endpoint.eq_ignore_ascii_case(&peer.endpoint))
}

pub(super) fn set_authorization(callback: usize) -> i32 {
    if callback != 0 && !guest_callback(callback) {
        return INVALID_ARG;
    }
    defer_lock(&SERVER).authorize = callback;
    OK
}

pub(super) unsafe fn authorize(binding: usize, op: u32) -> Result<(), i32> {
    if binding == 0 {
        return Ok(());
    }
    let peer = binding::peer(binding)?;
    if binding::auth(binding)?.is_some() {
        return Err(CANNOT_SUPPORT);
    }
    if !available(&peer) {
        return Err(NOT_AVAILABLE);
    }
    let callback = defer_lock(&SERVER).authorize;
    if callback == 0 {
        return if op == 4 { Err(ACCESS_DENIED) } else { Ok(()) };
    }
    if !guest_callback(callback) {
        return Err(ACCESS_DENIED);
    }
    let incoming = binding::local(&peer, true, binding::object(binding)?)?;
    let mut status: i32 = ACCESS_DENIED;
    let result = crate::call_guest8(
        callback,
        incoming as u64,
        op as u64,
        ptr::addr_of_mut!(status) as u64,
        0,
        0,
        0,
        0,
        0,
    );
    binding::discard(incoming);
    if result as u32 == 0 {
        return Err(if status == OK { ACCESS_DENIED } else { status });
    }
    if binding::auth(binding)?.is_some() || !available(&peer) {
        return Err(NOT_AVAILABLE);
    }
    Ok(())
}

pub(super) unsafe fn listening(binding: usize) -> i32 {
    if let Err(e) = authorize(binding, 3) {
        return e;
    }
    if defer_lock(&SERVER).running {
        OK
    } else {
        NOT_LISTENING
    }
}

pub(super) unsafe fn stop(binding: usize) -> i32 {
    if let Err(e) = authorize(binding, 4) {
        return e;
    }
    let mut state = defer_lock(&SERVER);
    if !state.waiting {
        return NOT_LISTENING;
    }
    state.running = false;
    CHANGED.notify_all();
    OK
}

pub(super) unsafe fn interfaces(binding: usize, out: *mut *mut u8) -> i32 {
    if let Err(e) = authorize(binding, 0) {
        return e;
    }
    let ids = match managers::interfaces() {
        Ok(ids) => ids,
        Err(e) => return e,
    };
    vector(
        out,
        &ids,
        1817,
        |id| {
            let item = crate::heap::alloc(size_of::<endpoint::Interface>(), false)
                .cast::<endpoint::Interface>();
            if item.is_null() {
                return Err(OUT_OF_MEMORY);
            }
            item.write_unaligned(*id);
            Ok(item as usize)
        },
        |item| {
            crate::heap::free(item as _);
        },
    )
}

pub(super) unsafe fn stats(binding: usize, out: *mut *mut u8) -> i32 {
    if let Err(e) = authorize(binding, 2) {
        return e;
    }
    if !writable_slot(out) {
        return INVALID_ARG;
    }
    let data = crate::heap::alloc(20, false).cast::<u32>();
    if data.is_null() {
        return OUT_OF_MEMORY;
    }
    data.write_unaligned(4);
    data.add(1)
        .cast::<[u32; 4]>()
        .write_unaligned(defer_lock(&SERVER).stats);
    out.write_unaligned(data.cast());
    OK
}

fn stack_capacity() -> usize {
    let teb = crate::teb::current();
    unsafe {
        let top = crate::teb::field::<usize>(teb, crate::teb::off::STACK_BASE);
        let low = crate::teb::field::<usize>(teb, crate::teb::off::STACK_LIMIT);
        top.saturating_sub(low)
    }
}

pub(super) fn stack_size(size: u32) -> i32 {
    // Dispatches use the caller's Windows thread, not a worker we can
    // resize. Enforce the requested lower bound for subsequent calls.
    if size as usize > stack_capacity() {
        return CANNOT_SUPPORT;
    }
    defer_lock(&SERVER).stack = size as usize;
    OK
}

pub(super) fn enable_cleanup() -> i32 {
    defer_lock(&SERVER).idle_cleanup = true;
    binding::trim();
    OK
}

// Each complete local request and reply contributes one packet in each
// direction. Include only admitted calls in the in/out counters.
pub(super) struct Permit;

pub(super) fn enter(peer: &Peer) -> Result<Permit, i32> {
    let capacity = stack_capacity();
    let mut state = defer_lock(&SERVER);
    if !state.running
        || !state
            .listeners
            .iter()
            .any(|p| p.endpoint.eq_ignore_ascii_case(&peer.endpoint))
    {
        return Err(NOT_AVAILABLE);
    }
    if state.active >= state.max_calls {
        return Err(TOO_BUSY);
    }
    if capacity < state.stack {
        return Err(CANNOT_SUPPORT);
    }
    state.active += 1;
    for stat in &mut state.stats {
        *stat = stat.wrapping_add(1);
    }
    Ok(Permit)
}

impl Permit {
    pub fn replied(&self) {
        let mut state = defer_lock(&SERVER);
        state.stats[2] = state.stats[2].wrapping_add(1);
        state.stats[3] = state.stats[3].wrapping_add(1);
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = defer_lock(&SERVER);
        state.active -= 1;
        if state.active == 0 {
            let cleanup = state.idle_cleanup;
            CHANGED.notify_all();
            drop(state);
            if cleanup {
                binding::trim();
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) struct Reset(Server);
    impl Reset {
        pub(in super::super) fn new() -> Self {
            Self(std::mem::take(&mut *defer_lock(&SERVER)))
        }
    }
    impl Drop for Reset {
        fn drop(&mut self) {
            *defer_lock(&SERVER) = std::mem::take(&mut self.0);
            CHANGED.notify_all();
        }
    }

    #[test]
    fn registration_and_listen_have_distinct_lifetimes() {
        unsafe {
            let _reset = Reset::new();
            assert_eq!(RpcMgmtIsServerListening(0), NOT_LISTENING);
            assert_eq!(RpcMgmtStopServerListening(0), NOT_LISTENING);
            assert_eq!(RpcMgmtWaitServerListen(), NOT_LISTENING);
            assert_eq!(RpcServerListen(1, 20, 0), NO_PROTSEQS_REGISTERED);
            let mut output = ptr::dangling_mut();
            assert_eq!(RpcServerInqBindings(&mut output), NO_BINDINGS);
            assert!(output.is_null());
            let proto = b"ncalrpc\0".as_ptr();
            let ep = b"registered\0".as_ptr();
            let none = ptr::null();
            assert_eq!(RpcServerUseProtseqA(b"unknown\0".as_ptr(), 1, none), 1704);
            assert_eq!(
                RpcServerUseProtseqA(b"ncacn_ip_tcp\0".as_ptr(), 1, none),
                1703
            );
            assert_eq!(
                RpcServerUseProtseqEpA(proto, 0, ep, ptr::dangling()),
                CANNOT_SUPPORT
            );
            assert_eq!(
                RpcServerUseProtseqEpA(proto, 0, b"bad name\0".as_ptr(), none),
                1706
            );
            assert_eq!(
                RpcServerUseProtseqEpExA(proto, 0, ep, none, [8u32, 0, 0].as_ptr().cast()),
                INVALID_ARG
            );
            assert_eq!(
                RpcServerUseProtseqEpExA(proto, 0, ep, none, [12u32, 1, 0].as_ptr().cast()),
                CANNOT_SUPPORT
            );
            assert_eq!(RpcServerInqBindings(&mut output), NO_BINDINGS);
            assert_eq!(RpcServerUseProtseqEpA(proto, 0, ep, none), OK);
            assert_eq!(RpcServerUseProtseqEpA(proto, 0, ep, none), OK);
            assert_eq!(RpcServerUseAllProtseqs(0, none), OK);
            assert_eq!(RpcServerInqBindings(&mut output), OK);
            assert_eq!(output.cast::<u32>().read_unaligned(), 1);
            let id = output.add(8).cast::<usize>().read_unaligned();
            assert_eq!(binding::render(id).unwrap(), "ncalrpc:[registered]");
            assert_eq!(RpcMgmtIsServerListening(id), NOT_AVAILABLE);
            assert_eq!(RpcServerListen(11, 10, 1), TOO_FEW_CALLS);
            assert_eq!(RpcServerListen(1, 10, 1), OK);
            assert_eq!(RpcServerListen(1, 10, 1), ALREADY_LISTENING);
            assert_eq!(RpcMgmtIsServerListening(id), OK);
            assert_eq!(RpcMgmtSetAuthorizationFn(1), INVALID_ARG);
            assert_eq!(RpcMgmtStopServerListening(id), ACCESS_DENIED);
            assert_eq!(RpcMgmtStopServerListening(0), OK);
            assert_eq!(RpcMgmtStopServerListening(0), OK);
            assert_eq!(RpcMgmtIsServerListening(0), NOT_LISTENING);
            assert_eq!(RpcMgmtWaitServerListen(), OK);
            assert_eq!(RpcMgmtWaitServerListen(), NOT_LISTENING);
            assert_eq!(RpcBindingVectorFree(&mut output), OK);
            assert_eq!(RpcMgmtIsServerListening(id), INVALID_BINDING);
            assert_eq!(I_RpcServerStartListening(1), CANNOT_SUPPORT);
            assert_eq!(I_RpcServerStartListening(0), OK);
            assert_eq!(I_RpcServerStopListening(), OK);
            assert_eq!(RpcMgmtWaitServerListen(), OK);
        }
    }

    #[test]
    fn explicit_protocol_table_and_dynamic_endpoint_return_owned_snapshots() {
        unsafe {
            let _reset = Reset::new();
            let proto = b"ncalrpc\0".as_ptr();
            let pairs = [
                b"ncacn_np\0".as_ptr(),
                b"ignored\0".as_ptr(),
                proto,
                b"named\0".as_ptr(),
            ];
            let mut spec = [0u8; 96];
            spec[..4].copy_from_slice(&96u32.to_le_bytes());
            spec[24..44].copy_from_slice(&ndr::convert::NDR32);
            spec[56..60].copy_from_slice(&2u32.to_le_bytes());
            spec[64..72].copy_from_slice(&(pairs.as_ptr() as usize).to_le_bytes());
            assert_eq!(
                RpcServerUseProtseqW(
                    crate::strings::to_wide_z("ncalrpc").as_ptr(),
                    0,
                    ptr::null()
                ),
                OK
            );
            assert_eq!(
                RpcServerUseProtseqIfA(proto, 10, spec.as_ptr(), ptr::null()),
                OK
            );
            assert_eq!(RpcServerUseAllProtseqsIf(0, spec.as_ptr(), ptr::null()), OK);
            let mut out = ptr::null_mut();
            assert_eq!(RpcServerInqBindings(&mut out), OK);
            assert_eq!(out.cast::<u32>().read_unaligned(), 2);
            let [dynamic, explicit] = out.add(8).cast::<[usize; 2]>().read_unaligned();
            let mut name = ptr::null_mut();
            assert_eq!(I_RpcBindingInqDynamicEndPointA(dynamic, &mut name), OK);
            assert!(binding::component(name).unwrap().starts_with(b"LRPC-"));
            assert_eq!(RpcStringFreeA(&mut name), OK);
            assert_eq!(I_RpcBindingInqDynamicEndPointA(explicit, &mut name), OK);
            assert!(name.is_null());
            assert_eq!(binding::render(explicit).unwrap(), "ncalrpc:[named]");
            assert_eq!(RpcBindingVectorFree(&mut out), OK);
            assert_eq!(RpcMgmtInqStats(0, &mut out), OK);
            assert_eq!(out.cast::<[u32; 5]>().read_unaligned(), [4, 0, 0, 0, 0]);
            assert_eq!(RpcMgmtStatsVectorFree(&mut out), OK);
            assert_eq!(RpcMgmtEnableIdleCleanup(), OK);
            assert_eq!(RpcMgmtSetServerStackSize(0), OK);
            assert_eq!(RpcMgmtSetServerStackSize(u32::MAX), CANNOT_SUPPORT);
            assert_eq!(I_RpcServerRegisterForwardFunction(1), INVALID_ARG);
            assert_eq!(I_RpcServerRegisterForwardFunction(0), OK);
            assert_eq!(forward_function(), 0);
        }
    }
}
