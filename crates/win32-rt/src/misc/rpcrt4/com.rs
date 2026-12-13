//! Local COM proxy and stub calls. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/{cproxy.c,cstub.c,cpsf.h,ndr_ole.c}, Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2009 Alexandre Julliard, include/rpcproxy.h,
//! Copyright 2001 Ove Kaaven, and dlls/rpcrt4/tests/cstub.c,
//! Copyright 2006 Huw Davies. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

pub(super) mod factory;
pub(super) mod interface;
pub(super) mod interpreter;
pub(super) mod typeinfo;

use super::ndr::{
    convert::Format,
    stub::{release_ref, set, window},
};
use super::{guest_callback as guest_code, Uuid, BAD_STUB_DATA as BAD, OUT_OF_MEMORY};
use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, S_OK};
use std::ptr;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};

// Win64 offsets relative to the exposed interface. The generated proxy's
// IUnknown points at StdProxyImpl.PVtbl, one word after IRpcProxyBuffer.
const PROXY_IID: usize = 16;
const PROXY_OUTER: usize = 24;
const PROXY_CHANNEL: usize = 64;
const STUB_SERVER: usize = 16;
const STUB_HEADER_SIZE: usize = 32;
const STUB_SIZE: usize = 48;
const DELEGATING_PREFIX: usize = 16;

// GetProcAddress and PE imports can expose synthetic builtin thunk VAs.
// Resolve only the exact named export of our live rpcrt4 image. Never make
// all builtin pages (or arbitrary native text) guest-callable.
fn export_address(name: &str, native: usize) -> usize {
    super::builtin_thunk("rpcrt4.dll", name).unwrap_or(native)
}

fn matches_export(target: usize, name: &str, native: usize) -> bool {
    target != 0 && (target == native || target == export_address(name, native))
}

// In addition to page protections, honor the requested heap allocation
// size for descriptors, object fields and output slots at an allocation base.
fn access(base: usize, bytes: usize, write: bool) -> Result<(), i32> {
    super::ndr::stub::access(base, bytes, write)?;
    if write && bytes != 0 {
        // These small structures span at most two pages. Keep mutable
        // COM metadata and out parameters off executable guest pages.
        let last = base.checked_add(bytes - 1).ok_or(BAD)?;
        if crate::unwind::is_validated_guest_callback_target(base)
            || crate::unwind::is_validated_guest_callback_target(last)
        {
            return Err(BAD);
        }
    }
    Ok(())
}

fn writable_slot<T>(slot: *mut T) -> bool {
    access(slot as usize, size_of::<T>(), true).is_ok()
}

unsafe fn read<T: Copy>(base: usize, offset: usize) -> Result<T, i32> {
    Format::new(base)?.get(offset)
}

// WIDL points dispatch, thunk and format-offset arrays three slots before
// their actual start. That prefix can fall on an inaccessible page.
unsafe fn biased<T: Copy>(base: usize, index: usize) -> Result<T, i32> {
    if base == 0 || index < 3 {
        return Err(BAD);
    }
    let width = size_of::<T>();
    let offset = index.checked_mul(width).ok_or(BAD)?;
    let end = offset.checked_add(width).ok_or(BAD)?;
    // Some callers supply the three IUnknown entries explicitly. Honor
    // the declared allocation at either possible array start.
    if super::ndr::stub::access(base, 1, false).is_ok()
        && crate::heap::size(base as *mut _).is_some_and(|n| n < end)
    {
        return Err(BAD);
    }
    let first = base.checked_add(3 * width).ok_or(BAD)?;
    read(first, offset - 3 * width)
}

unsafe fn method(object: usize, slot: usize) -> Result<usize, i32> {
    read(read(object, 0)?, slot.checked_mul(8).ok_or(BAD)?)
}

// Only the low DWORD is part of the Win64 return value of these methods.
// Channel, factory and IUnknown calls can all reenter the proxy or stub.
pub(super) unsafe fn call_method(mut object: usize, slot: usize, arg2: usize, arg3: usize) -> Result<u32, i32> {
    let offset = slot.checked_mul(8).ok_or(BAD)?;
    // Generated interfaces may name the native proxy exports directly or
    // use x64 import thunks. Bound malformed aggregation cycles.
    for _ in 0..64 {
        let table = read::<usize>(object, 0)?;
        if let Some(result) = factory::local_unknown(table, object, slot, arg2, arg3) {
            return Ok(result);
        }
        let target = read(table, offset)?;
        if factory::is_proxy_method(slot, target) {
            object = factory::outer(object, slot)?;
            continue;
        }
        if !guest_code(target) {
            return Err(BAD);
        }
        return Ok(crate::call_guest8(target, object as u64, arg2 as u64, arg3 as u64, 0, 0, 0, 0, 0) as u32);
    }
    Err(BAD)
}

pub(super) unsafe fn interface_free(memory: *mut u8) -> Result<(), i32> {
    if !memory.is_null() {
        call_method(memory as usize, 2, 0, 0)?;
    }
    Ok(())
}

// Wine ndr_ole.c consumes the length-prefixed opaque stream at Buffer.
// Only its DWORD length field contributes to the NDR32 MemorySize total.
pub(super) unsafe fn interface_memory_size(stub: *mut u8) -> Result<u32, i32> {
    const MEMORY_SIZE: usize = 44;
    let stub = stub as usize;
    access(stub, 232, true)?;
    let size = read::<u32>(stub, MEMORY_SIZE)?.checked_add(4).ok_or(BAD)?;
    let prefix = window(stub, 1, 4, false)?;
    let length = read::<u32>(prefix.cursor, 0)? as usize;
    let end = prefix.next.checked_add(length).ok_or(BAD)?;
    if end > prefix.limit {
        return Err(BAD);
    }
    access(prefix.cursor, 4 + length, false)?;
    set(stub, 8, end);
    set(stub, MEMORY_SIZE, size);
    Ok(size)
}

unsafe fn drop_reference(object: usize) {
    if object != 0 && call_method(object, 2, 0, 0).is_err() {
        log::warn!("rpcrt4: invalid IUnknown::Release target");
    }
}

unsafe fn checked_iid(base: usize, offset: usize) -> Result<usize, i32> {
    let iid = read(base, offset)?;
    access(iid, size_of::<Uuid>(), false)?;
    Ok(iid)
}

unsafe fn stub_header(stub: usize) -> Result<usize, i32> {
    let _owner = typeinfo::retain(stub)?;
    read::<usize>(stub, 0)?.checked_sub(STUB_HEADER_SIZE).ok_or(BAD)
}

pub(super) unsafe fn stub_iid(stub: usize) -> Result<usize, i32> {
    checked_iid(stub_header(stub)?, 0)
}

pub(super) unsafe fn proxy_iid(iface: usize) -> Result<usize, i32> {
    factory::proxy_iid(iface)
}

// Disconnect may run while an AddRef callback is in progress, even on the
// same thread. Defer the corresponding Release until the last AddRef returns.
// No lock is held during a guest call. Only active acquisitions need entries.
struct Pending {
    slot: usize,
    object: usize,
    readers: usize,
    releases: usize,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

unsafe fn acquire(base: usize, offset: usize) -> Result<usize, i32> {
    acquire_tracked(base, offset, None)
}

unsafe fn acquire_tracked(base: usize, offset: usize, retained: Option<&AtomicUsize>) -> Result<usize, i32> {
    let slot = base.checked_add(offset).ok_or(BAD)?;
    let object = {
        let mut pending = crate::thread::defer_lock(&PENDING);
        let object = read(base, offset)?;
        if retained.is_some_and(|saved| saved.load(Ordering::Acquire) != object) {
            return Err(BAD);
        }
        if object == 0 {
            return Ok(0);
        }
        if let Some(p) = pending.iter_mut().find(|p| p.slot == slot && p.object == object) {
            p.readers += 1;
        } else {
            pending.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            pending.push(Pending {
                slot,
                object,
                readers: 1,
                releases: 0,
            });
        }
        object
    };
    let added = call_method(object, 1, 0, 0);
    let deferred = {
        let mut pending = crate::thread::defer_lock(&PENDING);
        let pos = pending
            .iter()
            .position(|p| p.slot == slot && p.object == object)
            .ok_or(BAD)?;
        pending[pos].readers -= 1;
        if pending[pos].readers == 0 {
            pending.swap_remove(pos).releases
        } else {
            0
        }
    };
    for _ in 0..deferred {
        drop_reference(object);
    }
    added.map(|_| object)
}

// Return the displaced reference to release after unlocking. An unaligned
// InterlockedExchangePointer would fault on ARM, so serialize that case too.
unsafe fn exchange_tracked(
    base: usize,
    offset: usize,
    new: usize,
    retained: Option<&AtomicUsize>,
) -> Result<usize, i32> {
    let mut pending = crate::thread::defer_lock(&PENDING);
    access(base, offset + 8, true)?;
    let slot = (base + offset) as *mut usize;
    let old = if slot.is_aligned() {
        AtomicUsize::from_ptr(slot).swap(new, Ordering::SeqCst)
    } else {
        let old = slot.read_unaligned();
        slot.write_unaligned(new);
        old
    };
    // Release only the reference taken by Connect, even if guest code
    // rewrote pChannel or pvServerObject. The same acquisition lock lets
    // a reentrant Disconnect defer the correct Release.
    let old = retained.map_or(old, |saved| saved.swap(new, Ordering::AcqRel));
    if let Some(p) = pending.iter_mut().find(|p| p.slot == slot as usize && p.object == old) {
        p.releases += 1;
        Ok(0)
    } else {
        Ok(old)
    }
}

/// StdProxy_GetChannel returns a retained channel, or null if disconnected.
pub(super) unsafe fn proxy_channel(iface: usize) -> Result<usize, i32> {
    factory::retained_channel(iface)
}

unsafe fn outer_method(iface: *mut u8, slot: usize, arg2: usize, arg3: usize) -> Result<u32, i32> {
    let outer = factory::outer(iface as usize, slot)?;
    if outer == iface as usize {
        return Err(BAD);
    }
    call_method(outer, slot, arg2, arg3)
}

pub(super) unsafe fn proxy_query_interface(iface: *mut u8, iid: *const u8, out: *mut *mut u8) -> i32 {
    if !writable_slot(out) {
        return E_POINTER;
    }
    out.write_unaligned(ptr::null_mut());
    if access(iid as usize, size_of::<Uuid>(), false).is_err() {
        return E_POINTER;
    }
    outer_method(iface, 0, iid as usize, out as usize).map_or(E_POINTER, |hr| hr as i32)
}

pub(super) unsafe fn proxy_add_ref(iface: *mut u8) -> u32 {
    outer_method(iface, 1, 0, 0).unwrap_or(0)
}

pub(super) unsafe fn proxy_release(iface: *mut u8) -> u32 {
    outer_method(iface, 2, 0, 0).unwrap_or(0)
}

unsafe fn query_server(server: usize, iid: usize) -> Result<(i32, usize), i32> {
    let mut new = 0usize;
    let hr = call_method(server, 0, iid, ptr::addr_of_mut!(new) as usize)?;
    Ok((hr as i32, new))
}

pub(super) unsafe fn connect(stub: *mut u8, server: *mut u8) -> i32 {
    let stub = stub as usize;
    if access(stub, STUB_SERVER + 8, true).is_err() {
        return E_POINTER;
    }
    // Keep any generated metadata alive throughout the server's callback.
    let Ok(owner) = typeinfo::retain(stub) else {
        return E_POINTER;
    };
    let Ok(iid) = stub_iid(stub) else {
        return E_POINTER;
    };
    let Ok((hr, new)) = query_server(server as usize, iid) else {
        return E_POINTER;
    };
    let previous = match &owner {
        // Failed QI conveys no owning reference to our generated stub.
        Some(_) if hr >= 0 && new == 0 => return E_FAIL,
        Some(owner) => owner.replace_server(if hr < 0 { 0 } else { new }),
        // Wine tests/cstub.c:test_Connect observes the actual QI output
        // replacing pvServerObject even on E_NOINTERFACE for raw stubs.
        None => exchange_tracked(stub, STUB_SERVER, new, None),
    };
    let Ok(old) = previous else {
        if hr >= 0 {
            drop_reference(new);
        }
        return E_POINTER;
    };
    drop_reference(old);
    hr
}

pub(super) unsafe fn disconnect(stub: *mut u8) {
    // A generated stub reaches Disconnect during its final Release, with a
    // zero reference count. The retained server still needs to be released.
    let owner = typeinfo::owner(stub as usize);
    let tracked = owner.as_ref().map(|o| &o.server);
    if let Ok(old) = exchange_tracked(stub as usize, STUB_SERVER, 0, tracked) {
        drop_reference(old);
    }
}

unsafe fn acquire_server(stub: usize) -> Result<usize, i32> {
    let owner = typeinfo::retain(stub)?;
    let object = acquire_tracked(stub, STUB_SERVER, owner.as_ref().map(|o| &o.server))?;
    if let Some(owner) = owner {
        // AddRef can have reentered the stub and retired the metadata.
        if let Err(error) = owner.validate() {
            drop_reference(object);
            return Err(error);
        }
    }
    Ok(object)
}

// Microsoft Learn's IRpcStubBuffer::DebugServerQueryInterface and
// DebugServerRelease specify a retained interface on the connected server.
// The Wine debug methods leave the output untouched.
pub(super) unsafe fn debug_query_interface(stub: *mut u8, out: *mut *mut u8) -> i32 {
    if !writable_slot(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    match acquire_server(stub as usize) {
        Ok(0) => E_FAIL,
        Err(OUT_OF_MEMORY) => crate::types::E_OUTOFMEMORY,
        Err(_) => E_INVALIDARG,
        Ok(object) if writable_slot(out) => {
            out.write_unaligned(object as *mut u8);
            S_OK
        }
        Ok(object) => {
            drop_reference(object);
            E_INVALIDARG
        }
    }
}

pub(super) unsafe fn debug_release(_stub: *mut u8, object: *mut u8) {
    // The stub may have reconnected since the caller obtained this pointer.
    drop_reference(object as usize);
}

unsafe fn base_stub(stub: usize) -> Result<usize, i32> {
    let base = read(stub.checked_sub(8).ok_or(BAD)?, 0)?;
    if base == 0 || base == stub {
        return Err(BAD);
    }
    Ok(base)
}

pub(super) unsafe fn release(stub: *mut u8, factory: *mut u8, delegating: bool) -> u32 {
    let address = stub as usize;
    if let Some(count) = typeinfo::release_owned(address) {
        return count;
    }
    if access(address, 12, true).is_err() {
        return 0;
    }
    let Ok(refs) = release_ref(address) else {
        return 0;
    };
    if refs != 0 {
        return refs;
    }
    // Native Windows as measured by Wine tests/cstub.c:test_Release uses
    // the explicit factory and leaves Disconnect to the owner of the stub.
    let prefix = if delegating { DELEGATING_PREFIX } else { 0 };
    let allocation = address.checked_sub(prefix).unwrap_or(0) as *mut std::ffi::c_void;
    let owned = crate::heap::size(allocation).is_some_and(|size| size >= prefix + STUB_SIZE);
    if delegating {
        if let Ok(base) = base_stub(address) {
            drop_reference(base);
        }
    }
    drop_reference(factory as usize);
    // A caller may supply a borrowed struct. Never free a foreign pointer
    // or the interior stub pointer from a delegating allocation.
    if owned && crate::heap::size(allocation).is_some_and(|size| size >= prefix + STUB_SIZE) {
        crate::heap::free(allocation);
    }
    0
}

unsafe fn dispatch_target(stub: usize, message: usize) -> Result<usize, i32> {
    let index = read::<u32>(message, 28)?;
    let header = stub_header(stub)?;
    let count = read::<u32>(header, 16)?;
    // MIDL biases the dispatch pointer by -3 for the IUnknown slots.
    if index < 3 || index >= count {
        return Err(E_INVALIDARG);
    }
    let table = read::<usize>(header, 24)?;
    if table == 0 {
        // No explicit dispatch selects pure interpreted mode. NdrStubCall2
        // validates the required server metadata through Procedure::load.
        return Ok(super::NdrStubCall2 as *const () as usize);
    }
    biased(table, index as usize)
}

// Generated stubs take (stub, channel, message, phase). A delegated Invoke
// takes (base, message, channel). Follow direct builtin forwarding entries
// iteratively, bounding malformed delegating chains and avoiding raw host
// calls. Guest callbacks stay behind call_guest8's exception barrier.
unsafe fn dispatch(mut stub: usize, message: usize, channel: usize, mut forwarding: bool) -> Result<(), i32> {
    access(message, 80, true)?; // Win64 RPCOLEMESSAGE / RPC_MESSAGE
    for _ in 0..64 {
        if forwarding {
            stub = base_stub(stub)?;
            let target = method(stub, 5)?;
            if !matches_export(
                target,
                "CStdStubBuffer_Invoke",
                super::CStdStubBuffer_Invoke as *const () as usize,
            ) {
                if !guest_code(target) {
                    return Err(BAD);
                }
                let hr =
                    crate::call_guest8(target, stub as u64, message as u64, channel as u64, 0, 0, 0, 0, 0) as i32;
                return if hr < 0 { Err(hr) } else { Ok(()) };
            }
        }
        let target = dispatch_target(stub, message)?;
        if matches_export(
            target,
            "NdrStubForwardingFunction",
            super::NdrStubForwardingFunction as *const () as usize,
        ) {
            forwarding = true;
            continue;
        }
        let mut phase = 0u32; // STUB_UNMARSHAL
        if interpreter::builtin(target) {
            return interpreter::call(stub as *mut u8, channel as *mut u8, message as *mut u8, &mut phase)
                .map(|_| ());
        }
        if !guest_code(target) {
            return Err(BAD);
        }
        crate::call_guest8(
            target,
            stub as u64,
            channel as u64,
            message as u64,
            ptr::addr_of_mut!(phase) as u64,
            0,
            0,
            0,
            0,
        );
        return Ok(());
    }
    Err(BAD)
}

pub(super) unsafe fn invoke(stub: *mut u8, message: *mut u8, channel: *mut u8) -> i32 {
    match dispatch(stub as usize, message as usize, channel as usize, false) {
        Ok(()) => S_OK,
        Err(code) => {
            if code == super::CANNOT_SUPPORT {
                log::warn!("rpcrt4 CStdStubBuffer_Invoke unsupported Oi2 object method or transfer syntax");
            }
            super::NdrProxyErrorHandler(code as u32)
        }
    }
}

pub(super) unsafe fn forward(stub: *mut u8, channel: *mut u8, message: *mut u8) -> Result<(), i32> {
    dispatch(stub as usize, message as usize, channel as usize, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
    };
    use crate::types::E_NOINTERFACE;

    // The scoped dispatcher handles virtual addresses in a real guest RX
    // mapping. No test makes host text or a data page guest-callable.
    pub(super) struct Guest {
        pub(super) code: usize,
        _dispatcher: crate::tests::ScopedGuestDispatcherGuard,
    }

    impl Guest {
        pub(super) unsafe fn new() -> Self {
            Self::with_dispatcher(callback)
        }

        pub(super) unsafe fn with_dispatcher(handler: crate::GuestDispatcherFn) -> Self {
            Self {
                code: virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap(),
                _dispatcher: crate::tests::install_test_guest_dispatcher(Some(handler)),
            }
        }

        pub(super) fn unknown(&self) -> [usize; 3] {
            [self.code + 0x10, self.code + 0x20, self.code + 0x30]
        }
    }

    impl Drop for Guest {
        fn drop(&mut self) {
            unsafe { virtual_free(self.code, 0, MEM_RELEASE).unwrap() }
        }
    }

    unsafe fn callback(target: u64, this: u64, b: u64, c: u64, d: u64, _e: u64, _f: u64, _g: u64, _h: u64) -> u64 {
        let object = this as *mut usize;
        let low = match target & 4095 {
            0x10 => {
                // QueryInterface validates the IID address and can return a
                // distinct pointer even on failure, as in Wine's test_Connect.
                assert_eq!(object.add(2).read_unaligned(), b as usize);
                let hr = object.add(3).read_unaligned();
                if hr == 0 {
                    let refs = object.add(1).read_unaligned();
                    object.add(1).write_unaligned(refs + 1);
                    (c as *mut usize).write_unaligned(this as usize);
                } else {
                    (c as *mut usize).write_unaligned(0xdead_beef);
                }
                hr as u32
            }
            0x20 => {
                let refs = object.add(1).read_unaligned();
                let reconnect = object.add(4).read_unaligned();
                if reconnect != 0 {
                    disconnect(reconnect as *mut u8);
                    assert_eq!(object.add(1).read_unaligned(), refs);
                }
                object.add(1).write_unaligned(refs + 1);
                (refs + 1) as u32
            }
            0x30 => {
                let refs = object.add(1).read_unaligned() - 1;
                object.add(1).write_unaligned(refs);
                refs as u32
            }
            0x40 => {
                assert_eq!((d as *const u32).read_unaligned(), 0);
                (d as *mut u32).write_unaligned(2);
                (c as *mut [u64; 2]).write_unaligned([this, b]);
                E_FAIL as u32 // PRPC_STUB_FUNCTION is void.
            }
            0x50 => {
                assert_eq!((b, c), (object.add(2).read_unaligned() as u64, 0xdead_beef));
                object.add(1).read_unaligned() as u32
            }
            0x60 => {
                let index = match (this as *const u8).read_unaligned() {
                    0x42 => 0i32,
                    0x43 => -1, // malformed successful IID lookup
                    0x44 => 1,
                    _ => return 0,
                };
                (b as *mut i32).write_unaligned(index);
                1
            }
            0x70 => release(this as *mut u8, object.add(5).read_unaligned() as *mut u8, false),
            0x90 => {
                // A server QI or aggregated AddRef can invalidate a table
                // between IID selection and factory publication.
                (object.add(4).read_unaligned() as *mut usize).write_unaligned(0);
                let refs = object.add(1).read_unaligned() + 1;
                object.add(1).write_unaligned(refs);
                if c != 0 {
                    (c as *mut usize).write_unaligned(this as usize);
                    S_OK as u32
                } else {
                    refs as u32
                }
            }
            0xa0 => {
                let proxy = object.add(2).read_unaligned();
                object
                    .add(3)
                    .write_unaligned(call_method(proxy, 1, 0, 0).unwrap() as usize);
                let refs = object.add(1).read_unaligned() - 1;
                object.add(1).write_unaligned(refs);
                refs as u32
            }
            0xb0 => {
                assert_eq!(read::<u32>(b as usize, 24), Ok(4));
                set(b as usize, 16, object.add(2).read_unaligned());
                0
            }
            0xc0 => {
                let input = read::<u32>(object.add(2).read_unaligned(), 0).unwrap();
                let op = read::<u32>(b as usize, 28).unwrap() & 0x7fff;
                let reply = object.add(3).read_unaligned();
                set(reply, 0, 2 * input + op);
                set(b as usize, 16, reply);
                set(c as usize, 0, 0u32);
                0
            }
            0xd0 => {
                let frees = object.add(5).read_unaligned();
                object.add(5).write_unaligned(frees + 1);
                0
            }
            0xe0 => {
                set(b as usize, 0, 3u32);
                set(c as usize, 0, this);
                0
            }
            _ => panic!("unexpected callback {target:#x}"),
        };
        0x1234_5678_0000_0000 | u64::from(low)
    }

    #[test]
    fn connected_server_exchange_handles_failure_and_reentrant_disconnect() {
        unsafe {
            let guest = Guest::new();
            let iid = [3u8; 16];
            let header = [iid.as_ptr() as usize, 0, 4, 0, 0];
            let table = guest.unknown();
            let mut old = [table.as_ptr() as usize, 1];
            let mut server = [table.as_ptr() as usize, 1, iid.as_ptr() as usize, 0, 0];
            let mut bytes = [0x55u8; 50];
            let stub = bytes.as_mut_ptr().add(1);
            stub.cast::<usize>().write_unaligned(header.as_ptr().add(4) as usize);
            let slot = stub.add(STUB_SERVER).cast::<usize>();
            slot.write_unaligned(old.as_mut_ptr() as usize);
            assert_eq!(connect(stub, server.as_mut_ptr().cast()), S_OK);
            assert_eq!((old[1], server[1]), (0, 2));
            assert_eq!(slot.read_unaligned(), server.as_ptr() as usize);

            let mut result = [0xa5u8; 10];
            let out = result.as_mut_ptr().add(1).cast::<*mut u8>();
            server[4] = stub as usize;
            assert_eq!(debug_query_interface(stub, out), S_OK);
            assert_eq!(out.read_unaligned(), server.as_mut_ptr().cast());
            assert_eq!((server[1], slot.read_unaligned()), (2, 0));
            debug_release(stub, out.read_unaligned());
            assert_eq!(server[1], 1);
            disconnect(stub);
            assert_eq!(debug_query_interface(stub, out), E_FAIL);
            assert!(out.read_unaligned().is_null());
            assert_eq!((result[0], result[9]), (0xa5, 0xa5));

            old[1] = 1;
            slot.write_unaligned(old.as_mut_ptr() as usize);
            server[3] = E_NOINTERFACE as usize;
            assert_eq!(connect(stub, server.as_mut_ptr().cast()), E_NOINTERFACE);
            assert_eq!((old[1], slot.read_unaligned()), (0, 0xdead_beef));
            assert_eq!((bytes[0], bytes[49]), (0x55, 0x55));
        }
    }

    #[test]
    fn proxy_delegates_to_outer_and_retains_the_channel() {
        unsafe {
            let guest = Guest::new();
            let table = guest.unknown();
            let iid = [1u8; 16];
            let mut outer = [table.as_ptr() as usize, 1, iid.as_ptr() as usize, 0, 0];
            let mut proxy = [0usize; 10];
            let iface = proxy.as_mut_ptr().add(1).cast();
            proxy[3] = iid.as_ptr() as usize;
            proxy[4] = outer.as_mut_ptr() as usize;
            assert_eq!(proxy_iid(iface as usize), Ok(proxy[3]));
            let mut out = ptr::null_mut();
            assert_eq!(proxy_query_interface(iface, iid.as_ptr(), &mut out), S_OK);
            assert_eq!(out, outer.as_mut_ptr().cast());
            assert_eq!(proxy_add_ref(iface), 3);
            assert_eq!(proxy_release(iface), 2);
            assert_eq!(proxy_channel(iface as usize), Ok(0));
            proxy[9] = outer.as_mut_ptr() as usize;
            assert_eq!(proxy_channel(iface as usize), Ok(proxy[9]));
            assert_eq!(outer[1], 3);
            drop_reference(out as usize);
            drop_reference(proxy[9]);
            assert_eq!(outer[1], 1);
        }
    }

    #[test]
    fn final_release_uses_explicit_factory_and_delegating_base_only_once() {
        unsafe {
            let guest = Guest::new();
            let table = guest.unknown();
            for delegating in [false, true] {
                let mut factory = [table.as_ptr() as usize, 2];
                let mut other = [table.as_ptr() as usize, 2];
                let mut base = [table.as_ptr() as usize, 2];
                let mut bytes = [0u8; 65];
                let stub = bytes.as_mut_ptr().add(17);
                stub.sub(8).cast::<usize>().write_unaligned(base.as_mut_ptr() as usize);
                stub.add(8).cast::<u32>().write_unaligned(2);
                for offset in [STUB_SERVER, 40] {
                    stub.add(offset)
                        .cast::<usize>()
                        .write_unaligned(other.as_mut_ptr() as usize);
                }
                let psf = factory.as_mut_ptr().cast();
                assert_eq!(release(stub, psf, delegating), 1);
                assert_eq!((factory[1], other[1], base[1]), (2, 2, 2));
                assert_eq!(release(stub, psf, delegating), 0);
                assert_eq!(release(stub, psf, delegating), 0);
                assert_eq!((factory[1], other[1], base[1]), (1, 2, if delegating { 1 } else { 2 }));
            }
        }
    }

    #[test]
    fn invoke_checks_method_range_and_forward_preserves_arguments_and_hresult() {
        unsafe {
            let guest = Guest::new();
            let mut dispatch = [0, 0, 0, guest.code + 0x40];
            let iid = [0x42u8; 16];
            let mut header = [iid.as_ptr() as usize, 0, 4, dispatch.as_mut_ptr() as usize, 0];
            let base_table = [0, 0, 0, 0, 0, guest.code + 0x50];
            let mut base = [base_table.as_ptr() as usize, 0, 0];
            let mut object = [base.as_mut_ptr() as usize, header.as_ptr().add(4) as usize];
            let stub = object.as_mut_ptr().add(1).cast();
            let mut input = [0u8; 81];
            let message = input.as_mut_ptr().add(1);
            let method = message.add(28).cast::<u32>();
            let channel = 0xdead_beefusize as *mut u8;
            base[2] = message as usize;
            method.write_unaligned(3);
            assert_eq!(invoke(stub, message, channel), S_OK);
            assert_eq!(
                message.cast::<[usize; 2]>().read_unaligned(),
                [stub as usize, channel as usize]
            );
            for bad in [0, 2, 4, u32::MAX] {
                method.write_unaligned(bad);
                assert_eq!(invoke(stub, message, channel), E_INVALIDARG);
            }
            method.write_unaligned(3);
            dispatch.as_mut_ptr().add(3).write_unaligned(1);
            assert!(invoke(stub, message, channel) < 0);
            header.as_mut_ptr().add(3).write_unaligned(0);
            let saved = input;
            assert_eq!(
                super::super::CStdStubBuffer_Invoke(stub, message, channel),
                super::super::NdrProxyErrorHandler(BAD as u32)
            );
            assert_eq!(input, saved);
            assert_eq!(forward(stub, channel, (usize::MAX - 5) as *mut u8), Err(BAD));
            assert_eq!(forward(stub, channel, message), Ok(()));
            base.as_mut_ptr().add(1).write_unaligned(E_FAIL as usize);
            assert_eq!(forward(stub, channel, message), Err(E_FAIL));
        }
    }

    #[test]
    fn interface_stream_skip_validates_the_entire_record_before_advancing() {
        unsafe {
            let mut data = [0u8; 13];
            let start = data.as_mut_ptr().add(1) as usize;
            let mut storage = [0u8; 321];
            let stub = storage.as_mut_ptr().add(1);
            let address = stub as usize;
            set(address, 8, [start, start, start + 12]);
            set(address, 44, 17u32);
            set(start, 0, 9u32);
            assert_eq!(interface_memory_size(stub), Err(BAD));
            assert_eq!(read::<usize>(address, 8), Ok(start));
            assert_eq!(read::<u32>(address, 44), Ok(17));
            set(start, 0, 4u32);
            assert_eq!(interface_memory_size(stub), Ok(21));
            assert_eq!(read::<usize>(address, 8), Ok(start + 8));
            set(address, 44, u32::MAX);
            assert_eq!(interface_memory_size(stub), Err(BAD));
            assert_eq!(read::<usize>(address, 8), Ok(start + 8));
            set(address, 44, 21u32);
            assert_eq!(interface_memory_size(stub), Ok(25));
            assert_eq!(read::<usize>(address, 8), Ok(start + 12));

            let guest = Guest::new();
            let table = guest.unknown();
            let mut object = [table.as_ptr() as usize, 2];
            assert_eq!(interface_free(ptr::null_mut()), Ok(()));
            assert_eq!(interface_free(object.as_mut_ptr().cast()), Ok(()));
            assert_eq!(object[1], 1);
            assert_eq!(interface_free(1usize as *mut u8), Err(BAD));
        }
    }

    #[test]
    fn biased_method_arrays_skip_unmapped_iunknown_slots_and_check_the_real_extent() {
        use crate::kernel32::memory::{VirtualProtect, PAGE_NOACCESS, PAGE_READWRITE};
        unsafe {
            let base = virtual_alloc(0, 32768, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).unwrap();
            let first = base + 16384;
            set(first, 0, [19usize, 41]);
            let mut old = 0;
            assert_eq!(VirtualProtect(base as *mut _, 16384, PAGE_NOACCESS, &mut old), 1);
            assert_eq!(old, PAGE_READWRITE);
            assert_eq!(access(first - 1, 1, false), Err(BAD));
            assert_eq!(biased::<u16>(first - 6, 3), Ok(19));
            assert_eq!(biased::<usize>(first - 24, 4), Ok(41));
            assert_eq!(biased::<usize>(first - 24, 2), Err(BAD));
            virtual_free(base, 0, MEM_RELEASE).unwrap();

            let short = crate::heap::alloc(2, true);
            assert!(!short.is_null());
            set(short as usize, 0, 27u16);
            assert_eq!(biased::<u16>(short as usize - 6, 3), Ok(27));
            assert_eq!(biased::<u16>(short as usize - 6, 4), Err(BAD));
            assert!(crate::heap::free(short));
            assert_eq!(biased::<usize>(0, 5), Err(BAD));
            assert_eq!(biased::<u16>(usize::MAX - 3, 3), Err(BAD));
        }
    }

    #[test]
    fn malformed_addresses_and_non_code_methods_fail_closed() {
        unsafe {
            let bad = (usize::MAX - 5) as *mut u8;
            let mut out = bad;
            assert_eq!(proxy_query_interface(bad, ptr::null(), &mut out), E_POINTER);
            assert!(out.is_null());
            assert_eq!(proxy_add_ref(bad), 0);
            assert_eq!(proxy_release(ptr::null_mut()), 0);
            assert_eq!(debug_query_interface(bad, ptr::null_mut()), E_INVALIDARG);
            assert_eq!(connect(bad, bad), E_POINTER);
            assert_eq!(forward(1usize as *mut u8, bad, bad), Err(BAD));
            assert!(invoke(bad, bad, bad) < 0);
            let data = [proxy_release as *const () as usize];
            let object = [data.as_ptr() as usize];
            assert_eq!(call_method(object.as_ptr() as usize, 0, 0, 0), Err(BAD));
            assert_eq!(call_method(object.as_ptr() as usize, usize::MAX, 0, 0), Err(BAD));
            assert_eq!(call_method(0, 0, 0, 0), Err(BAD));
        }
    }

    #[test]
    fn com_exports_match_the_win64_abi() {
        type Input = *const u8;
        type Object = *mut u8;
        type Output = *mut Object;
        macro_rules! check {
            ($name:ident, $ty:ty) => {{
                let entry: $ty = super::super::$name;
                assert_eq!(
                    crate::lookup("rpcrt4.dll", stringify!($name)),
                    Some(entry as *const ()),
                    "wrong binding for {}",
                    stringify!($name)
                );
            }};
        }
        check!(
            CreateProxyFromTypeInfo,
            unsafe extern "win64" fn(Object, Object, Input, Output, Output) -> i32
        );
        check!(
            CreateStubFromTypeInfo,
            unsafe extern "win64" fn(Object, Input, Object, Output) -> i32
        );
        check!(
            NdrpClientCall2,
            unsafe extern "win64" fn(Input, Input, *const u64, u8) -> isize
        );
        // The native x64 variadic export is naked. On ARM the adapter
        // takes a twelve-slot window and returns the full register.
        #[cfg(target_arch = "x86_64")]
        check!(NdrClientCall2, unsafe extern "win64" fn());
        #[cfg(not(target_arch = "x86_64"))]
        check!(
            NdrClientCall2,
            unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> isize
        );
        check!(
            NdrStubCall,
            unsafe extern "win64" fn(Object, Object, Object, *mut u32) -> i32
        );
        check!(
            NdrStubCall2,
            unsafe extern "win64" fn(Object, Object, Object, *mut u32) -> i32
        );
        check!(CStdStubBuffer_Connect, unsafe extern "win64" fn(Object, Object) -> i32);
        check!(CStdStubBuffer_Disconnect, unsafe extern "win64" fn(Object));
        check!(
            CStdStubBuffer_Invoke,
            unsafe extern "win64" fn(Object, Object, Object) -> i32
        );
        check!(
            CStdStubBuffer_DebugServerQueryInterface,
            unsafe extern "win64" fn(Object, Output) -> i32
        );
        check!(
            CStdStubBuffer_DebugServerRelease,
            unsafe extern "win64" fn(Object, Object)
        );
        check!(
            NdrCStdStubBuffer_Release,
            unsafe extern "win64" fn(Object, Object) -> u32
        );
        check!(
            NdrCStdStubBuffer2_Release,
            unsafe extern "win64" fn(Object, Object) -> u32
        );
        check!(
            NdrStubForwardingFunction,
            unsafe extern "win64" fn(Object, Object, Object, *mut u32)
        );
        check!(
            IUnknown_QueryInterface_Proxy,
            unsafe extern "win64" fn(Object, Input, Output) -> i32
        );
        check!(IUnknown_AddRef_Proxy, unsafe extern "win64" fn(Object) -> u32);
        check!(IUnknown_Release_Proxy, unsafe extern "win64" fn(Object) -> u32);
        check!(
            NdrDllGetClassObject,
            unsafe extern "win64" fn(Input, Input, Output, *const Input, Input, Object) -> i32
        );
        check!(
            NdrInterfacePointerBufferSize,
            unsafe extern "win64" fn(Object, Object, Input)
        );
        check!(
            NdrInterfacePointerMarshall,
            unsafe extern "win64" fn(Object, Object, Input) -> Object
        );
        check!(
            NdrInterfacePointerUnmarshall,
            unsafe extern "win64" fn(Object, Output, Input, u8) -> Object
        );
        check!(NdrInterfacePointerFree, unsafe extern "win64" fn(Object, Object, Input));
        check!(
            NdrInterfacePointerMemorySize,
            unsafe extern "win64" fn(Object, Input) -> u32
        );
    }
}
