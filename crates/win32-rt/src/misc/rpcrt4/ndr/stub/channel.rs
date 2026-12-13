//! In-process MIDL channel calls. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/{cproxy.c,cstub.c,cpsf.h}, Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2009 Alexandre Julliard. LGPL-2.1-or-later.
//!
//! The caller supplies IRpcChannelBuffer. Only validated guest methods are
//! invoked. No channel is created here and no RPC transport is selected.

use super::super::super::com;
use super::*;
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

// Win64 MIDL_STUB_MESSAGE (rpcndr.h), IRpcChannelBuffer (objidlbase.idl).
const DEST_CONTEXT: usize = 196;
const DEST_DATA: usize = 200;
const PHASE: usize = 272;
const RELEASE: usize = 2;
const GET_BUFFER: usize = 3;
const SEND_RECEIVE: usize = 4;
const FREE_BUFFER: usize = 5;
const GET_DEST_CTX: usize = 6;
const NOT_CONNECTED: i32 = 0x8004_01fdu32 as i32; // CO_E_OBJNOTCONNECTED
const DISCONNECTED: i32 = 0x8001_0108u32 as i32; // RPC_E_DISCONNECTED
const CALL_FAILED: i32 = 1726;
const CALL_IN_PROGRESS: i32 = 1791;

#[derive(Clone, Copy)]
struct Buffer {
    start: usize,
    end: usize,
    reported_len: u32,
}

impl Buffer {
    unsafe fn from_message(stub: usize, msg: usize, requested: Option<u32>) -> Result<Self> {
        let start = read::<usize>(msg, MSG_BUFFER)?;
        let available = read::<u32>(msg, MSG_LENGTH)?;
        let len = requested.unwrap_or(available);
        if available < len {
            return Err(BAD);
        }
        let end = start.checked_add(len as usize).ok_or(BAD)?;
        if len != 0 {
            // Neither descriptor may be the backing store. Publishing the
            // cursor or status into that same range would corrupt the data.
            if (start < msg.checked_add(80).ok_or(BAD)? && msg < end)
                || (start < stub.checked_add(MEMORY_LIST + 8).ok_or(BAD)? && stub < end)
            {
                return Err(BAD);
            }
            access(start, len as usize, requested.is_some())?;
        }
        Ok(Self {
            start,
            end,
            reported_len: available,
        })
    }

    unsafe fn publish(self, stub: usize) {
        set(stub, BUFFER, self.start);
        set(stub, START, self.start);
        set(stub, END, self.end);
    }
}

#[derive(Clone, Copy)]
struct Client {
    msg: usize,
    channel: usize,
    buffer: Option<Buffer>,
    replied: bool,
}

// Each NdrProxyInitialize owns one channel reference, even if the proxy
// disconnects during SendReceive. Keep that ownership and the maximum
// buffer extent outside the guest descriptor. A None entry marks a call
// whose callback is in progress. No lock crosses a guest call.
static CLIENTS: LazyLock<Mutex<HashMap<usize, Option<Client>>>> = LazyLock::new(Default::default);

struct Lease {
    stub: usize,
    next: Option<Client>,
}

impl Lease {
    fn reserve(stub: usize) -> Result<Self> {
        let mut clients = defer_lock(&CLIENTS);
        if clients.contains_key(&stub) {
            return Err(CALL_IN_PROGRESS);
        }
        clients.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        clients.insert(stub, None);
        Ok(Self { stub, next: None })
    }

    unsafe fn take(stub: usize) -> Result<(Self, Client)> {
        let call = {
            let mut clients = defer_lock(&CLIENTS);
            clients
                .get_mut(&stub)
                .ok_or(DISCONNECTED)?
                .take()
                .ok_or(CALL_IN_PROGRESS)?
        };
        let guard = Self {
            stub,
            next: Some(call),
        };
        attached(stub, call.msg, call.channel)?;
        Ok((guard, call))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut clients = defer_lock(&CLIENTS);
        if let Some(call) = self.next {
            clients.insert(self.stub, Some(call));
        } else {
            clients.remove(&self.stub);
        }
    }
}

unsafe fn attached(stub: usize, msg: usize, channel: usize) -> Result<()> {
    access(stub, PHASE + 4, true)?;
    if read::<usize>(stub, RPC_MSG)? != msg || read::<usize>(stub, CHANNEL)? != channel {
        return Err(BAD);
    }
    Ok(())
}

// NdrGetBuffer storage is tracked by message::owned_bounds. This branch
// validates the independently owned IRpcChannelBuffer storage instead.
pub(super) unsafe fn bounds(stub: usize, msg: usize, channel: usize) -> Result<(usize, usize)> {
    let call = defer_lock(&CLIENTS)
        .get(&stub)
        .copied()
        .flatten()
        .ok_or(BAD)?;
    let buffer = call.buffer.ok_or(BAD)?;
    if call.msg != msg || call.channel != channel || read::<usize>(msg, MSG_BUFFER)? != buffer.start
    {
        return Err(BAD);
    }
    let current = buffer
        .start
        .checked_add(read::<u32>(msg, MSG_LENGTH)? as usize)
        .ok_or(BAD)?;
    Ok((buffer.start, buffer.end.min(current)))
}

// Client channels carry a lease from NdrProxyInitialize. Server channels
// are borrowed and must still have the guest GetDestCtx method that was
// used when the stub was initialized. This query never invokes guest code.
pub(in super::super) unsafe fn local_protocol(stub: usize) -> Result<()> {
    if !matches!(read::<u32>(stub, DEST_CONTEXT)?, 0 | 3) {
        return Err(UNSUPPORTED);
    }
    let msg = read::<usize>(stub, RPC_MSG)?;
    access(msg, 80, false)?;
    let channel = read::<usize>(stub, CHANNEL)?;
    let table = read::<usize>(channel, 0)?;
    if !guest_callback(read(table, GET_DEST_CTX * 8)?) {
        return Err(BAD);
    }
    match read::<u8>(stub, IS_CLIENT)? {
        0 => Ok(()),
        1 if defer_lock(&CLIENTS)
            .get(&stub)
            .copied()
            .flatten()
            .is_some_and(|c| c.msg == msg && c.channel == channel) => Ok(()),
        _ => Err(BAD),
    }
}

unsafe fn destination(stub: usize, msg: usize, channel: usize) -> Result<()> {
    access(stub, PHASE + 4, true)?;
    if read::<usize>(stub, RPC_MSG)? != msg {
        return Err(BAD);
    }
    set(stub, CHANNEL, channel);
    // Wine ignores the method HRESULT here. A missing callback is still
    // an error. The stub starts with MSHCTX_DIFFERENTMACHINE and null.
    com::call_method(channel, GET_DEST_CTX, stub + DEST_CONTEXT, stub + DEST_DATA)?;
    attached(stub, msg, channel)
}

pub(in super::super::super) unsafe fn proxy_initialize(
    iface: usize,
    msg: usize,
    stub: usize,
    desc: usize,
    op: u32,
) -> Result<()> {
    let mut lease = Lease::reserve(stub)?;
    initialize(msg, stub, desc, Some(op))?;
    let channel = com::proxy_channel(iface)?;
    if channel == 0 {
        return Err(NOT_CONNECTED);
    }
    if let Err(code) = destination(stub, msg, channel) {
        if access(stub, CHANNEL + 8, true).is_ok() {
            set(stub, CHANNEL, 0usize);
        }
        let _ = com::call_method(channel, RELEASE, 0, 0);
        return Err(code);
    }
    lease.next = Some(Client {
        msg,
        channel,
        buffer: None,
        replied: false,
    });
    Ok(())
}

pub(in super::super::super) unsafe fn stub_initialize(
    msg: usize,
    stub: usize,
    desc: usize,
    channel: usize,
) -> Result<()> {
    initialize(msg, stub, desc, None)?;
    // A server stub borrows the channel for the duration of Invoke.
    destination(stub, msg, channel)
}

unsafe fn obtain(
    stub: usize,
    msg: usize,
    channel: usize,
    iid: usize,
    client: bool,
) -> Result<Buffer> {
    attached(stub, msg, channel)?;
    access(msg, 80, true)?;
    let length = read::<u32>(stub, LENGTH)?;
    set(msg, MSG_LENGTH, length);
    if client {
        set(stub, PHASE, 1u32); // PROXY_GETBUFFER
    }
    let hr = com::call_method(channel, GET_BUFFER, msg, iid)? as i32;
    if hr < 0 {
        return Err(hr);
    }
    // GetBuffer owns any storage it returned. Balance a successful call
    // even when its result cannot safely be handed to the NDR engine.
    let result =
        attached(stub, msg, channel).and_then(|_| Buffer::from_message(stub, msg, Some(length)));
    if result.is_err() && access(msg, 80, true).is_ok() {
        let _ = com::call_method(channel, FREE_BUFFER, msg, 0);
    }
    result
}

pub(in super::super::super) unsafe fn proxy_get(iface: usize, stub: usize) -> Result<()> {
    let (mut lease, mut call) = Lease::take(stub)?;
    if call.replied {
        return Err(BAD);
    }
    if call.buffer.is_some() {
        return Err(CALL_IN_PROGRESS);
    }
    let iid = com::proxy_iid(iface)?;
    let buffer = obtain(stub, call.msg, call.channel, iid, true)?;
    call.buffer = Some(buffer);
    lease.next = Some(call);
    let flags = read::<u16>(stub, FLAGS)?;
    set(stub, FLAGS, flags | BUFFER_VALID);
    buffer.publish(stub);
    set(stub, PHASE, 2u32); // PROXY_MARSHAL
    Ok(())
}

pub(in super::super::super) unsafe fn stub_get(
    iface: usize,
    channel: usize,
    stub: usize,
) -> Result<()> {
    let msg = read(stub, RPC_MSG)?;
    let iid = com::stub_iid(iface)?;
    let buffer = obtain(stub, msg, channel, iid, false)?;
    // Server BufferStart/End continue to describe the borrowed input.
    // RpcMsg->Buffer and BufferLength govern the separately supplied reply.
    set(stub, BUFFER, buffer.start);
    Ok(())
}

pub(in super::super::super) unsafe fn proxy_exchange(stub: usize) -> Result<()> {
    let (mut lease, mut call) = Lease::take(stub)?;
    let msg = call.msg;
    let request = call.buffer.ok_or(BAD)?;
    let cursor = read::<usize>(stub, BUFFER)?;
    let flags = read::<u16>(stub, FLAGS)?;
    if call.replied
        || flags & BUFFER_VALID == 0
        || read::<usize>(msg, MSG_BUFFER)? != request.start
        || read::<usize>(stub, START)? != request.start
        || cursor < request.start
        || cursor > request.end
        || cursor > read::<usize>(stub, END)?
    {
        return Err(BAD);
    }
    // Only the bytes the generated proxy actually marshalled may be sent.
    let used = (cursor - request.start) as u32;
    if used > read::<u32>(stub, LENGTH)? || used > read::<u32>(msg, MSG_LENGTH)? {
        return Err(BAD);
    }
    if used != 0 {
        access(request.start, used as usize, false)?;
    }
    access(msg, 80, true)?;
    set(stub, PHASE, 3u32); // PROXY_SENDRECEIVE
    set(msg, MSG_LENGTH, used);
    let mut status = 0u32;
    let hr = com::call_method(
        call.channel,
        SEND_RECEIVE,
        msg,
        ptr::addr_of_mut!(status) as usize,
    )? as i32;
    // SendReceive can replace or free the request, including on an error.
    // Never expose the old span after the callback.
    call.replied = true;
    call.buffer = None;
    lease.next = Some(call);
    let reply =
        attached(stub, msg, call.channel).and_then(|_| Buffer::from_message(stub, msg, None));
    let reply = match reply {
        Ok(reply) => reply,
        Err(code) => {
            if access(msg, 80, true).is_ok() {
                let _ = com::call_method(call.channel, FREE_BUFFER, msg, 0);
            }
            return Err(if hr < 0 { hr } else { code });
        }
    };
    call.buffer = Some(reply);
    lease.next = Some(call);
    set(stub, PHASE, 4u32); // PROXY_UNMARSHAL
    set(stub, LENGTH, (reply.end - reply.start) as u32);
    reply.publish(stub);
    if hr == CALL_FAILED {
        if reply.end - reply.start < 4 {
            return Err(BAD);
        }
        return Err(read::<i32>(reply.start, 0)?);
    }
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

pub(in super::super::super) unsafe fn proxy_free(stub: usize) -> Result<()> {
    // The proxy itself may already have been released. Never dereference
    // it here, even if no GetBuffer took place (Wine tests/cstub.c).
    let (mut lease, call) = match Lease::take(stub) {
        Err(DISCONNECTED) if read::<usize>(stub, CHANNEL)? == 0 => return Ok(()),
        other => other?,
    };
    if let Some(buffer) = call.buffer {
        access(call.msg, 80, true)?;
        if read::<usize>(call.msg, MSG_BUFFER)? != buffer.start {
            return Err(BAD);
        }
        // Do not forward a substituted size to the allocator on release.
        set(call.msg, MSG_LENGTH, buffer.reported_len);
    }
    let flags = read::<u16>(stub, FLAGS)?;
    set(stub, FLAGS, flags & !BUFFER_VALID);
    if call.buffer.is_some() || call.replied {
        // A later NDR operation must not mistake stale channel bounds
        // for a standalone caller-supplied buffer.
        set(stub, BUFFER, [0usize; 3]);
        set(stub, LENGTH, 0u32);
    }
    set(stub, CHANNEL, 0usize);
    lease.next = None;
    let free = if call.buffer.is_some() {
        com::call_method(call.channel, FREE_BUFFER, call.msg, 0).map(|_| ())
    } else {
        Ok(())
    };
    let release = com::call_method(call.channel, RELEASE, 0, 0);
    free?;
    release?;
    Ok(())
}

#[cfg(test)]
mod tests;
