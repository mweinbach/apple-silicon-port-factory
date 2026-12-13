//! Validated in-process RPC_MESSAGE exchanges. Message field usage follows
//! Wine 12.0-rc2 dlls/rpcrt4/rpc_message.c (Copyright 2001-2002 Ove Kåven,
//! TransGaming Technologies, 2004 Filip Navara, 2006 CodeWeavers),
//! ndr_clientserver.c (Copyright 2002 Ove Kåven, TransGaming Technologies),
//! and include/rpcdcep.h (Copyright 2000 Francois Gouget). LGPL-2.1-or-later.
//!
//! Each RPC_MESSAGE has its own opaque token and backing allocation.
//! Incoming dispatch uses a separate message and request copy. No endpoint
//! escapes this process and no mapping or message lock spans guest code.

use super::calls::{self, Active, Frame, Signal};
use super::ndr::{message, read, stub::set};
use super::*;
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const INTERFACE_NOT_FOUND: i32 = 1759;
const UNAVAILABLE: i32 = 1722;
const IN_PROGRESS: i32 = 1791;
const VALID_PROC: u32 = 0x8000;
const LOCAL_CALL: u32 = 0x1000_0000;
const NDR_LOCAL: u32 = 0x10;

type Result<T> = std::result::Result<T, i32>;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Message {
    pub handle: usize,
    pub representation: u32,
    pub buffer: usize,
    pub length: u32,
    pub proc_num: u32,
    pub syntax: usize,
    pub interface: usize,
    pub token: usize,
    pub epv: usize,
    import_context: usize,
    pub flags: u32,
}
const _: () = assert!(size_of::<Message>() == 80);

impl Message {
    pub fn request(handle: usize, interface: usize, op: usize, flags: u32) -> Self {
        Self {
            handle,
            representation: NDR_LOCAL,
            proc_num: op as u32 | VALID_PROC,
            interface,
            flags,
            ..Self::default()
        }
    }

    pub unsafe fn load(address: usize) -> Result<Self> {
        if !writable_slot(address as *mut Self) {
            return Err(INVALID_ARG);
        }
        read(address, 0).map_err(|_| INVALID_ARG)
    }

    pub fn op(&self) -> Result<usize> {
        if self.proc_num > u16::MAX as u32 {
            return Err(1745);
        }
        Ok((self.proc_num & !VALID_PROC) as usize)
    }
}

#[derive(Clone)]
struct Route {
    binding: usize,
    peer: binding::Peer,
    interface: endpoint::Interface,
    object: Uuid,
}

impl Route {
    unsafe fn negotiate(msg: &Message, object: Option<Uuid>) -> Result<Self> {
        if binding::is_server(msg.handle)? {
            return Err(INVALID_BINDING);
        }
        if binding::auth(msg.handle)?.is_some() {
            return Err(CANNOT_SUPPORT);
        }
        if msg.interface == 0 {
            return Err(INTERFACE_NOT_FOUND);
        }
        let interface = endpoint::interface(msg.interface as _)?;
        endpoint::resolve(msg.handle, msg.interface as _)?;
        let peer = binding::peer(msg.handle)?;
        if !server::available(&peer) {
            return Err(UNAVAILABLE);
        }
        if !managers::interfaces()?
            .iter()
            .any(|id| endpoint::matches(id, &interface, 2))
        {
            return Err(1717); // RPC_S_UNKNOWN_IF
        }
        Ok(Self {
            binding: msg.handle,
            peer,
            interface,
            object: object.unwrap_or(binding::object(msg.handle)?),
        })
    }

    unsafe fn validate(&self, msg: &Message) -> Result<()> {
        if msg.handle != self.binding
            || binding::peer(msg.handle)? != self.peer
            || endpoint::interface(msg.interface as _)? != self.interface
        {
            return Err(INVALID_BINDING);
        }
        if binding::auth(msg.handle)?.is_some() {
            return Err(CANNOT_SUPPORT);
        }
        Ok(())
    }

    unsafe fn dispatch(
        &self,
        client: Message,
        mut input: Vec<u8>,
        signal: Arc<Signal>,
    ) -> Result<Vec<u8>> {
        self.validate(&client)?;
        let op = client.op()?;
        if client.representation != NDR_LOCAL {
            return Err(CANNOT_SUPPORT);
        }
        // No pipes, connectionless datagrams or alternate transfer syntax.
        if client.flags & !(0x1000 | 0x8000 | 0x10000 | 0x2000_0000 | 0x4000_0000 | 1) != 0 {
            return Err(CANNOT_SUPPORT);
        }
        signal.result()?;
        let target = managers::route(&self.interface, self.object, op)?;
        // Object type inquiry can run guest code and change the binding.
        self.validate(&client)?;
        let permit = server::enter(&self.peer)?;
        let association = binding::association(client.handle)?;
        let incoming = binding::local(&self.peer, true, self.object)?;
        let mut message = Message {
            handle: incoming,
            representation: NDR_LOCAL,
            buffer: input.as_mut_ptr() as usize,
            length: input.len() as u32,
            proc_num: op as u32,
            syntax: target.spec + 24,
            interface: target.spec,
            epv: target.epv,
            flags: LOCAL_CALL,
            ..Message::default()
        };
        let address = ptr::addr_of_mut!(message) as usize;
        let _active = Active::push(Frame {
            connection: (0, false),
            association,
            service: target.service,
            op,
            server: incoming,
            client: client.handle,
            message: address,
            signal: signal.clone(),
        })
        .inspect_err(|_| {
            binding::discard(incoming);
        })?;
        let mut error_scope = extended::Dispatch::enter();
        let result = if let Some(asynchronous) = managers::interpreter(target.dispatch) {
            // Directly dispatch only the exact validated interpreter entry.
            local::server(address, asynchronous, &mut 0).map(|_| ())
        } else if guest_callback(target.dispatch) {
            crate::call_guest8(target.dispatch, address as u64, 0, 0, 0, 0, 0, 0, 0);
            Ok(())
        } else {
            Err(CANNOT_SUPPORT)
        };
        let reply = message::retire_reply(address);
        result?;
        signal.result()?;
        if message.handle != incoming
            || message.interface != target.spec
            || message.representation != NDR_LOCAL
        {
            return Err(BAD_STUB_DATA);
        }
        let reply = reply?;
        error_scope.succeeded();
        permit.replied();
        Ok(reply)
    }
}

pub(super) unsafe fn exchange(
    msg: Message,
    bytes: Vec<u8>,
    signal: Arc<Signal>,
) -> Result<Vec<u8>> {
    Route::negotiate(&msg, None)?.dispatch(msg, bytes, signal)
}

struct Connection {
    route: Route,
    token: usize,
    busy: bool,
    allocated: bool,
    reply: Option<Result<Vec<u8>>>,
    signal: Arc<Signal>,
    async_state: usize,
}

#[derive(Default)]
struct Connections {
    last: u32,
    live: HashMap<usize, Connection>,
}

static CONNECTIONS: LazyLock<Mutex<Connections>> = LazyLock::new(Default::default);

impl Connections {
    fn get(&mut self, address: usize, msg: &Message) -> Result<&mut Connection> {
        self.live
            .get_mut(&address)
            .filter(|c| c.token == msg.token && c.route.binding == msg.handle)
            .ok_or(INVALID_BINDING)
    }

    fn insert(&mut self, address: usize, route: Route) -> Result<&mut Connection> {
        if self.live.contains_key(&address) {
            return Err(INVALID_BINDING);
        }
        self.live.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.last = self.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        let token = 0x5250_4300_0000_0000usize | self.last as usize;
        Ok(self.live.entry(address).or_insert_with(|| Connection {
            route,
            token,
            busy: false,
            allocated: false,
            reply: None,
            signal: Arc::default(),
            async_state: 0,
        }))
    }
}

pub(super) unsafe fn negotiate(address: usize, allocate: bool, object: *const u8) -> Result<()> {
    let msg = Message::load(address)?;
    if binding::is_server(msg.handle)? {
        if !allocate
            || !object.is_null()
            || !calls::current()
                .is_some_and(|frame| frame.message == address && frame.server == msg.handle)
        {
            return Err(INVALID_BINDING);
        }
        message::get_for_stub(0, address, msg.handle, msg.length)?;
        return Ok(());
    }
    if msg.length as usize > ndr::LIMIT && allocate {
        return Err(OUT_OF_MEMORY);
    }
    let object = if object.is_null() {
        None
    } else {
        Some(read::<Uuid>(object as usize, 0).map_err(|_| INVALID_ARG)?)
    };
    let route = if msg.token == 0 {
        Some(Route::negotiate(&msg, object)?)
    } else {
        None
    };
    let mut table = defer_lock(&CONNECTIONS);
    let connection = match route {
        Some(route) => table.insert(address, route)?,
        None => table.get(address, &msg)?,
    };
    if connection.busy || connection.reply.is_some() {
        return Err(IN_PROGRESS);
    }
    if allocate {
        if let Err(e) = message::get_for_stub(0, address, msg.handle, msg.length) {
            if msg.token == 0 {
                table.live.remove(&address);
            }
            return Err(e);
        }
        if let Some(uuid) = object {
            connection.route.object = uuid;
        }
        connection.allocated = true;
    }
    set(address, 48, connection.token);
    Ok(())
}

pub(super) unsafe fn free(address: usize) -> Result<()> {
    let msg = Message::load(address)?;
    if calls::current().is_some_and(|f| f.server == msg.handle && f.message == address) {
        message::release(0, address)?;
    } else {
        let mut table = defer_lock(&CONNECTIONS);
        let connection = table.get(address, &msg)?;
        if connection.busy {
            return Err(IN_PROGRESS);
        }
        if connection.allocated {
            message::release(0, address)?;
        }
        if connection.async_state != 0 {
            asynchronous::detach(connection.async_state, address);
        }
        table.live.remove(&address);
    }
    set(address, 48, 0usize);
    set(address, 16, 0usize);
    Ok(())
}

pub(super) unsafe fn reallocate(address: usize, bytes: u32) -> Result<()> {
    let msg = Message::load(address)?;
    if bytes as usize > ndr::LIMIT {
        return Err(OUT_OF_MEMORY);
    }
    let mut table = defer_lock(&CONNECTIONS);
    let connection = table.get(address, &msg)?;
    if !connection.allocated || connection.busy || connection.reply.is_some() {
        return Err(IN_PROGRESS);
    }
    let old = message::snapshot(0, address, msg.length.min(bytes) as usize)?;
    let (new, _) = message::get_for_stub(0, address, msg.handle, bytes)?;
    ptr::copy_nonoverlapping(old.as_ptr(), new as *mut u8, old.len());
    Ok(())
}

pub(super) unsafe fn send(address: usize) -> Result<()> {
    let msg = Message::load(address)?;
    let (route, input, signal) = {
        let mut table = defer_lock(&CONNECTIONS);
        let c = table.get(address, &msg)?;
        if !c.allocated {
            return Err(INVALID_BINDING);
        }
        if c.busy || c.reply.is_some() {
            return Err(IN_PROGRESS);
        }
        let input = message::snapshot(0, address, msg.length as usize)?;
        c.busy = true;
        (c.route.clone(), input, c.signal.clone())
    };
    let reply = route.dispatch(msg, input, signal);
    let status = reply.as_ref().err().copied().unwrap_or(OK);
    let async_state = {
        let mut table = defer_lock(&CONNECTIONS);
        let c = table.get(address, &msg)?;
        c.busy = false;
        if Message::load(address)? != msg {
            return Err(BAD_STUB_DATA);
        }
        c.reply = Some(reply);
        c.async_state
    };
    if async_state != 0 {
        asynchronous::finish(async_state, status)?;
    }
    Ok(())
}

pub(super) unsafe fn receive(address: usize) -> Result<()> {
    let msg = Message::load(address)?;
    let mut table = defer_lock(&CONNECTIONS);
    let c = table.get(address, &msg)?;
    if c.busy {
        return Err(IN_PROGRESS);
    }
    let reply = c.reply.take().ok_or(calls::NO_CALL)?;
    c.signal = Arc::default();
    if c.async_state != 0 {
        asynchronous::detach(c.async_state, address);
        c.async_state = 0;
    }
    let reply = reply?;
    let (buffer, _) = message::get_for_stub(0, address, msg.handle, reply.len() as u32)?;
    ptr::copy_nonoverlapping(reply.as_ptr(), buffer as *mut u8, reply.len());
    set(address, 8, NDR_LOCAL);
    Ok(())
}

pub(super) unsafe fn attach(address: usize, state: usize) -> Result<()> {
    let msg = Message::load(address)?;
    let mut table = defer_lock(&CONNECTIONS);
    let c = table.get(address, &msg)?;
    if c.busy || c.reply.is_some() || c.async_state != 0 {
        return Err(IN_PROGRESS);
    }
    if !c.allocated {
        return Err(INVALID_BINDING);
    }
    asynchronous::attach(state, address, c.signal.clone())?;
    c.async_state = state;
    Ok(())
}

pub(super) unsafe fn exchange_stub(stub: usize, end: usize) -> Result<*mut u8> {
    ndr::stub::access(stub, 232, true)?;
    let address = read::<usize>(stub, 0)?;
    let msg = Message::load(address)?;
    if msg.token != 0
        || read::<usize>(stub, 224)? != 0
        || read::<u8>(stub, 56)? == 0
        || read::<u16>(stub, 192)? & (1 << 9) == 0
    {
        return Err(BAD_STUB_DATA);
    }
    let (base, limit) = message::owned_bounds(stub, address)?;
    if !(base..=limit).contains(&end) {
        return Err(BAD_STUB_DATA);
    }
    let input = message::snapshot(stub, address, end - base)?;
    let route = Route::negotiate(&msg, None)?;
    let reply = route.dispatch(msg, input, Arc::default())?;
    ndr::stub::access(stub, 232, true)?;
    if Message::load(address)? != msg
        || read::<usize>(stub, 0)? != address
        || message::owned_bounds(stub, address)? != (base, limit)
    {
        return Err(BAD_STUB_DATA);
    }
    let length = reply.len() as u32;
    let (new, _) = message::get_for_stub(stub, address, msg.handle, length)?;
    ptr::copy_nonoverlapping(reply.as_ptr(), new as *mut u8, reply.len());
    set(address, 8, NDR_LOCAL);
    set(stub, 8, [new, new, new + reply.len()]);
    set(stub, 40, length);
    Ok(ptr::null_mut())
}
