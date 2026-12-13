//! Server-side NDR32 context handles. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_contexthandle.c (Copyright 2006 Mike McCormack,
//! 2006-2007 Robert Shearman for CodeWeavers), rpc_assoc.c (Copyright
//! 2007 Robert Shearman for CodeWeavers), ndr_marshall.c (Copyright
//! 2002 Greg Turner and 2003-2006 CodeWeavers), and include/ndrtypes.h.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Each incoming call borrows a 24-byte NDR_SCONTEXT. Only the guest's
//! userContext word crosses the call boundary, through a guarded 20-byte
//! wire identifier. Abandoned borrows never publish partially updated data.

use super::super::{
    calls::{self, Frame},
    endpoint, guest_callback, Uuid, BAD_STUB_DATA as BAD, CANNOT_SUPPORT, INVALID_ARG,
    INVALID_BINDING, OK, OUT_OF_MEMORY,
};
use super::{read, stub, Wire, FC_BIND_CONTEXT, MISMATCH};
use crate::thread::defer_lock;
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ptr;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    LazyLock, Mutex,
};

const SERIALIZE: u32 = 0x1000_0000;
const SHARED: u32 = 0x2000_0000;
const BUSY: i32 = 1791;
const LIMIT: usize = 65536;
type Result<T> = std::result::Result<T, i32>;
type Service = (endpoint::Interface, Uuid);

/// All copies of a client descriptor retain the same local association.
/// The address is an internal comparison key and is never sent on the wire.
#[derive(Default)]
pub(in super::super) struct Association {
    has_contexts: AtomicBool,
    connection: AtomicUsize,
}

impl Association {
    pub(in super::super) fn begin_call(&self) -> (usize, bool) {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = self.connection.load(Ordering::Relaxed);
        if id != 0 {
            return (id, false);
        }
        let fresh = NEXT.fetch_add(1, Ordering::Relaxed);
        match self.connection.compare_exchange(0, fresh, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => (fresh, true),
            Err(existing) => (existing, false),
        }
    }

    fn key(&self) -> usize {
        self as *const _ as usize
    }
}

impl Drop for Association {
    fn drop(&mut self) {
        if self.has_contexts.load(Ordering::Relaxed) {
            retire(|record| record.association == self.key());
        }
    }
}

struct Record {
    association: usize,
    service: Service,
    guard: usize,
    user: usize,
    rundown: usize,
    retiring: bool,
}

struct Borrow {
    // The caller can modify userContext through NDRSContextValue.
    public: Box<UnsafeCell<[usize; 3]>>,
    server: usize,
    uuid: Uuid,
    guard: usize,
    exclusive: bool,
}

impl Borrow {
    fn address(&self) -> usize {
        self.public.get() as usize
    }

    fn user(&self) -> usize {
        unsafe { (self.address() as *const usize).add(2).read_unaligned() }
    }
}

#[derive(Default)]
struct State {
    records: HashMap<Uuid, Record>,
    active: HashMap<usize, Borrow>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
static UNSERIALIZED: AtomicBool = AtomicBool::new(false);

pub(in super::super) fn dont_serialize() {
    UNSERIALIZED.store(true, Ordering::Release);
}

impl State {
    fn conflict(&self, uuid: Uuid, exclusive: bool, own: usize) -> bool {
        uuid != [0; 16]
            && self.active.iter().any(|(&handle, other)| {
                handle != own && uuid == other.uuid && (exclusive || other.exclusive)
            })
    }

    fn collect(&mut self) -> Vec<Record> {
        let active = &self.active;
        self.records
            .extract_if(|key, entry| entry.retiring && !active.values().any(|b| b.uuid == *key))
            .map(|(_, record)| record)
            .collect()
    }
}

fn rundown(entries: Vec<Record>) {
    for entry in entries {
        if entry.user != 0 && entry.rundown != 0 && guest_callback(entry.rundown) {
            // Neither the context registry nor the binding table is locked.
            unsafe {
                crate::call_guest8(entry.rundown, entry.user as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

fn retire(matches: impl Fn(&Record) -> bool) {
    let mut state = defer_lock(&STATE);
    for record in state.records.values_mut() {
        record.retiring |= matches(record);
    }
    let entries = state.collect();
    drop(state);
    rundown(entries);
}

pub(in super::super) fn unregister(id: Option<endpoint::Interface>, ty: Option<Uuid>) {
    retire(|r| {
        id.is_none_or(|value| value == r.service.0) && ty.is_none_or(|value| value == r.service.1)
    });
}

pub(in super::super) fn release(server: usize) {
    let mut state = defer_lock(&STATE);
    state.active.retain(|_, b| b.server != server);
    let entries = state.collect();
    drop(state);
    rundown(entries);
}

fn current(binding: usize) -> Result<Frame> {
    calls::current()
        .filter(|f| f.server == binding)
        .ok_or(INVALID_BINDING)
}

fn exclusive(flags: u32) -> Result<bool> {
    match flags {
        0 => Ok(!UNSERIALIZED.load(Ordering::Acquire)),
        SERIALIZE => Ok(true),
        SHARED => Ok(false),
        _ => Err(INVALID_ARG),
    }
}

pub(in super::super) unsafe fn unmarshal(
    binding: usize,
    wire: usize,
    representation: u32,
    guard: usize,
    flags: u32,
) -> Result<usize> {
    let frame = current(binding)?;
    let exclusive = exclusive(flags)?;
    let input = if wire == 0 {
        Wire::default()
    } else {
        if representation != 0x10 {
            return Err(CANNOT_SUPPORT);
        }
        read::<Wire>(wire, 0)?
    };
    if input.attributes != 0 {
        return Err(MISMATCH);
    }
    let mut state = defer_lock(&STATE);
    let user = if input.uuid == [0; 16] {
        0
    } else {
        let record = state
            .records
            .get(&input.uuid)
            .filter(|r| !r.retiring && r.association == frame.association.key() && r.guard == guard)
            .ok_or(MISMATCH)?;
        if state.conflict(input.uuid, exclusive, 0) {
            return Err(BUSY);
        }
        record.user
    };
    if state.active.len() >= LIMIT {
        return Err(OUT_OF_MEMORY);
    }
    state.active.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    let borrow = Borrow {
        public: Box::new(UnsafeCell::new([0, 0, user])),
        server: binding,
        uuid: input.uuid,
        guard,
        exclusive,
    };
    let handle = borrow.address();
    state.active.insert(handle, borrow);
    Ok(handle)
}

pub(in super::super) unsafe fn marshal(
    binding: usize,
    handle: usize,
    wire: usize,
    rundown: usize,
    guard: usize,
    flags: u32,
) -> Result<()> {
    let frame = current(binding)?;
    exclusive(flags)?;
    stub::access(wire, size_of::<Wire>(), true)?;
    if wire < handle.saturating_add(24) && handle < wire.saturating_add(size_of::<Wire>()) {
        return Err(BAD);
    }
    if rundown != 0 && !guest_callback(rundown) {
        return Err(INVALID_ARG);
    }
    let mut state = defer_lock(&STATE);
    let borrowed = state
        .active
        .get(&handle)
        .filter(|b| b.server == binding && b.guard == guard)
        .ok_or(MISMATCH)?;
    let user = borrowed.user();
    let mut uuid = borrowed.uuid;
    if uuid != [0; 16] {
        let record = state.records.get(&uuid).ok_or(MISMATCH)?;
        if record.retiring || record.association != frame.association.key() || record.guard != guard
        {
            return Err(MISMATCH);
        }
        if record.user != user && state.conflict(uuid, true, handle) {
            return Err(BUSY);
        }
        if user == 0 {
            state.records.remove(&uuid);
            uuid = [0; 16];
        } else if let Some(record) = state.records.get_mut(&uuid) {
            record.user = user;
        }
    } else if user != 0 {
        if state.records.len() >= LIMIT {
            return Err(OUT_OF_MEMORY);
        }
        state.records.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        uuid = crate::misc::new_guid();
        if state.records.contains_key(&uuid) {
            return Err(1824);
        }
        frame.association.has_contexts.store(true, Ordering::Relaxed);
        state.records.insert(
            uuid,
            Record {
                association: frame.association.key(),
                service: frame.service,
                guard,
                user,
                rundown,
                retiring: false,
            },
        );
    }
    (wire as *mut Wire).write_unaligned(Wire {
        attributes: 0,
        uuid,
    });
    state.active.remove(&handle);
    Ok(())
}

pub(in super::super) fn lock(binding: usize, user: usize, exclusive: bool) -> i32 {
    if current(binding).is_err() {
        return INVALID_BINDING;
    }
    if user == 0 {
        return INVALID_ARG;
    }
    let mut state = defer_lock(&STATE);
    let mut candidates = state
        .active
        .iter()
        .filter(|(_, b)| b.server == binding && b.user() == user);
    let Some((&handle, b)) = candidates.next() else {
        return MISMATCH;
    };
    if candidates.next().is_some() {
        return MISMATCH;
    }
    if state.conflict(b.uuid, exclusive, handle) {
        return BUSY;
    }
    state.active.get_mut(&handle).unwrap().exclusive = exclusive;
    OK
}

struct Stub {
    message: usize,
    binding: usize,
    guard: usize,
    flags: u32,
    representation: u32,
}

impl Stub {
    unsafe fn load(stub: usize, format: Option<usize>) -> Result<Self> {
        let message = read::<usize>(stub, 0)?;
        let binding = read::<usize>(message, 0)?;
        let frame = current(binding)?;
        if frame.message != message || read::<u8>(stub, 56)? != 0 {
            return Err(BAD);
        }
        let representation = read(message, 8)?;
        let mut guard = 0;
        let mut flags = 0;
        if let Some(format) = format {
            let [kind, attrs] = read::<[u8; 2]>(format, 0)?;
            if kind != FC_BIND_CONTEXT {
                return Err(BAD);
            }
            if attrs & 0x02 != 0 {
                flags |= SERIALIZE;
            }
            if attrs & 0x04 != 0 {
                flags |= SHARED;
            }
            if attrs & 0x08 != 0 {
                let desc = read::<usize>(stub, 168)?;
                let spec = read::<usize>(desc, 0)?;
                if spec != read::<usize>(message, 40)?
                    || endpoint::interface(spec as _)? != frame.service.0
                {
                    return Err(MISMATCH);
                }
                guard = spec + 4;
            }
        }
        Ok(Self {
            message,
            binding,
            guard,
            flags,
            representation,
        })
    }
}

pub(in super::super) unsafe fn read_stub(
    stub: usize,
    format: Option<usize>,
    initialize: bool,
) -> Result<usize> {
    let s = Stub::load(stub, format)?;
    if initialize {
        return unmarshal(s.binding, 0, s.representation, s.guard, s.flags);
    }
    let range = stub::window(stub, 4, size_of::<Wire>(), false)?;
    let start = read::<usize>(s.message, 16)?;
    let end = start
        .checked_add(read::<u32>(s.message, 24)? as usize)
        .ok_or(BAD)?;
    if range.cursor < start || range.next > end {
        return Err(BAD);
    }
    let handle = unmarshal(s.binding, range.aligned, s.representation, s.guard, s.flags)?;
    stub::set(stub, 8, range.next);
    Ok(handle)
}

pub(in super::super) unsafe fn write_stub(
    stub: usize,
    handle: usize,
    rundown: usize,
    format: Option<usize>,
) -> Result<()> {
    let s = Stub::load(stub, format)?;
    let range = stub::window(stub, 4, size_of::<Wire>(), true)?;
    let start = read::<usize>(s.message, 16)?;
    let end = start
        .checked_add(read::<u32>(stub, 40)? as usize)
        .ok_or(BAD)?;
    if range.cursor < start || range.next > end {
        return Err(BAD);
    }
    marshal(s.binding, handle, range.aligned, rundown, s.guard, s.flags)?;
    ptr::write_bytes(range.cursor as *mut u8, 0, range.aligned - range.cursor);
    stub::set(stub, 8, range.next);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super as rpc;
    use super::*;
    use rpc::{
        binding,
        calls::{Active, Frame},
        ndr,
    };

    fn client() -> usize {
        let mut id = 0;
        let name = "ncalrpc:[context-service]".to_owned();
        assert_eq!(unsafe { binding::create(Ok(name), &mut id) }, OK);
        id
    }

    fn frame(client: usize, message: usize, id: endpoint::Interface) -> (Active, usize) {
        let server = binding::local(&binding::peer(client).unwrap(), true, [0; 16]).unwrap();
        let frame = Active::push(Frame {
            connection: (0, false),
            server,
            client,
            message,
            service: (id, [0; 16]),
            op: 0,
            association: binding::association(client).unwrap(),
            signal: Default::default(),
        })
        .unwrap();
        (frame, server)
    }

    #[test]
    fn descriptor_copies_share_wire_identity_but_unrelated_clients_cannot_borrow_it() {
        unsafe {
            let owner = client();
            let mut other = client();
            let mut bytes = [0x77u8; 22];
            let wire = bytes.as_mut_ptr().add(1) as usize;
            assert_eq!(unmarshal(owner, 0, 0, 0, 0), Err(INVALID_BINDING));
            let (first, handle) = frame(owner, 0, [3; 20]);
            let descriptor = unmarshal(handle, 0, 0, 44, 0).unwrap();
            stub::set(descriptor, 16, 0x9988usize);
            assert_eq!(marshal(handle, descriptor, wire, 0, 45, 0), Err(MISMATCH));
            assert_eq!(bytes, [0x77; 22]);
            marshal(handle, descriptor, wire, 0, 44, 0).unwrap();
            assert_eq!((bytes[0], bytes[21]), (0x77, 0x77));
            assert_ne!(read::<Wire>(wire, 0).unwrap().uuid, [0; 16]);
            assert_eq!(marshal(handle, descriptor, wire, 0, 44, 0), Err(MISMATCH));
            drop(first);
            let mut cc = 0;
            rpc::context::unmarshal(&mut cc, owner, wire as _, 0x10).unwrap();
            let mut kept = 0;
            assert_eq!(rpc::RpcSsGetContextBinding(cc, &mut kept), OK);
            assert_ne!(kept, owner);
            assert!(binding::discard(owner));
            let (unrelated, handle) = frame(other, 0, [3; 20]);
            assert_eq!(unmarshal(handle, wire, 0x10, 44, 0), Err(MISMATCH));
            drop(unrelated);
            let (last, handle) = frame(kept, 0, [3; 20]);
            assert_eq!(unmarshal(handle, wire, 0x10, 45, 0), Err(MISMATCH));
            assert_eq!(
                unmarshal(handle, wire, 0x10, 44, SERIALIZE | SHARED),
                Err(INVALID_ARG)
            );
            let descriptor = unmarshal(handle, wire, 0x10, 44, SERIALIZE).unwrap();
            assert_eq!(read::<usize>(descriptor, 16).unwrap(), 0x9988);
            assert_eq!(unmarshal(handle, wire, 0x10, 44, SHARED), Err(BUSY));
            assert_eq!(lock(handle, 0x9988, false), OK);
            let second = unmarshal(handle, wire, 0x10, 44, SHARED).unwrap();
            stub::set(descriptor, 16, 0usize);
            assert_eq!(marshal(handle, descriptor, wire, 0, 44, SHARED), Err(BUSY));
            marshal(handle, second, wire, 0, 44, SHARED).unwrap();
            marshal(handle, descriptor, wire, 0, 44, SHARED).unwrap();
            assert_eq!(bytes[1..21], [0; 20]);
            drop(last);
            rpc::context::destroy(&mut cc).unwrap();
            assert_eq!(rpc::RpcBindingFree(&mut other), OK);
        }
    }

    #[test]
    fn strict_stub_uses_interface_guard_and_commits_only_after_bounds_checks() {
        unsafe {
            let id = client();
            let mut message = [0usize; 10];
            let address = message.as_mut_ptr() as usize;
            let mut spec = [0u8; 96];
            spec[0] = 96;
            spec[4..24].fill(3);
            spec[24..44].copy_from_slice(&ndr::convert::NDR32);
            let (active, handle) = frame(id, address, [3; 20]);
            let mut data = [0u64; 3];
            let wire = data.as_mut_ptr() as usize;
            let mut stub_mem = [0u64; 44];
            let stub = stub_mem.as_mut_ptr() as usize;
            let format = [0x30u8, 0xaa, 0, 0];
            let desc = [spec.as_ptr() as usize, 0, 0];
            stub::set(address, 0, handle);
            stub::set(address, 8, 0x10u32);
            stub::set(address, 16, wire);
            stub::set(address, 24, 24u32);
            stub::set(address, 40, desc[0]);
            stub::initialize(address, stub, desc.as_ptr() as usize, None).unwrap();
            let fmt = Some(format.as_ptr() as usize);
            let descriptor = read_stub(stub, fmt, true).unwrap();
            stub::set(descriptor, 16, 789usize);
            stub::set(stub, 8, wire + 1);
            stub::set(stub, 40, 23u32);
            assert_eq!(write_stub(stub, descriptor, 0, fmt), Err(BAD));
            assert_eq!(data, [0; 3]);
            stub::set(stub, 40, 24u32);
            write_stub(stub, descriptor, 0, fmt).unwrap();
            assert_eq!(read::<usize>(stub, 8), Ok(wire + 24));
            stub::set(stub, 8, wire + 1);
            assert_eq!(read_stub(stub, None, false), Err(MISMATCH));
            let reused = read_stub(stub, fmt, false).unwrap();
            assert_eq!(read::<usize>(reused, 16), Ok(789));
            drop(active);
            assert!(binding::discard(id));
        }
    }
}
