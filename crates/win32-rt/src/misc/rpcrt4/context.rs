//! Local NDR32 client context handles. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_contexthandle.c, Copyright 2006 Mike McCormack and
//! 2006-2007 Robert Shearman for CodeWeavers, and ndr_marshall.c,
//! Copyright 2002 Greg Turner and 2003-2006 CodeWeavers.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Client contexts retain a binding copy, including the local association.
//! The server module handles guarded borrows and association rundown.

pub(super) mod server;

use super::ndr::{read, stub};
use super::{
    binding as bindings, readable_slot, writable_slot, Uuid, BAD_STUB_DATA, OK, OUT_OF_MEMORY,
};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ptr;
use std::sync::{LazyLock, Mutex};

const MISMATCH: i32 = 6; // RPC_X_SS_CONTEXT_MISMATCH = ERROR_INVALID_HANDLE (rpcnterr.h)
const INTERNAL_ERROR: i32 = 1766;
const FC_BIND_CONTEXT: u8 = 0x30;

// MIDL_STUB_MESSAGE in rpcndr.h, RPC_MESSAGE in rpcdcep.h (Win64).
const BUFFER: usize = 8;
const END: usize = 24;
const LENGTH: usize = 40;
const MSG_REPRESENTATION: usize = 8;
const MSG_BUFFER: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Wire {
    attributes: u32,
    uuid: Uuid,
}

const _: () = assert!(size_of::<Wire>() == 20); // cbNDRContext

struct Entry {
    binding: usize,
    wire: Wire,
}

#[derive(Default)]
struct Contexts {
    last: u32,
    entries: HashMap<usize, Entry>,
    by_uuid: HashMap<Uuid, usize>,
}

static CONTEXTS: LazyLock<Mutex<Contexts>> = LazyLock::new(Default::default);

impl Contexts {
    fn entry(&self, handle: usize) -> Result<&Entry, i32> {
        let entry = self.entries.get(&handle).ok_or(MISMATCH)?;
        // NDRCContextBinding lends this descriptor to the caller. Do not
        // return a stale binding if the caller has freed it independently.
        bindings::validate(entry.binding).map_err(|_| MISMATCH)?;
        Ok(entry)
    }

    fn obtain(&mut self, source: usize, wire: Wire) -> Result<usize, i32> {
        // Wine interns by UUID. All aliases share the original attributes,
        // binding and lifetime, with no additional reference on a match.
        if let Some(&handle) = self.by_uuid.get(&wire.uuid) {
            self.entry(handle)?;
            return Ok(handle);
        }
        // Tag the opaque ID with Wine's NDRC magic. A guest-supplied handle
        // is never dereferenced and a destroyed ID is never issued again.
        let next = self.last.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        let handle = 0x4352_444e_0000_0000usize | next as usize;
        self.entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.by_uuid.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let mut binding = 0;
        let status = unsafe { bindings::duplicate(source, &mut binding) };
        if status != OK {
            return Err(status);
        }
        self.last = next;
        self.entries.insert(handle, Entry { binding, wire });
        self.by_uuid.insert(wire.uuid, handle);
        Ok(handle)
    }

    fn remove(&mut self, handle: usize) -> Result<usize, i32> {
        let entry = self.entries.remove(&handle).ok_or(MISMATCH)?;
        self.by_uuid.remove(&entry.wire.uuid);
        Ok(entry.binding)
    }
}

pub(super) unsafe fn binding(handle: usize) -> Result<usize, i32> {
    Ok(defer_lock(&CONTEXTS).entry(handle)?.binding)
}

pub(super) unsafe fn marshal(handle: usize, wire: *mut u8) -> Result<(), i32> {
    let out = wire.cast::<Wire>();
    if !writable_slot(out) {
        return Err(BAD_STUB_DATA);
    }
    let value = if handle == 0 {
        Wire::default()
    } else {
        defer_lock(&CONTEXTS).entry(handle)?.wire
    };
    out.write_unaligned(value);
    Ok(())
}

pub(super) unsafe fn unmarshal(
    slot: *mut usize,
    binding: usize,
    wire: *const u8,
    _representation: u32,
) -> Result<(), i32> {
    if !writable_slot(slot) {
        return Err(BAD_STUB_DATA);
    }
    // Like NDRCContextUnmarshall, preserve the supplied wire bytes verbatim.
    // The representation argument does not request a local NdrConvert pass.
    let value = read::<Wire>(wire as usize, 0)?;
    let mut contexts = defer_lock(&CONTEXTS);
    let mut release = None;
    let handle = if value.uuid == [0; 16] {
        // Only a nil UUID consumes an old handle. Out-only slots need not
        // hold an initialized value on the new-context path.
        let old = read::<usize>(slot as usize, 0)?;
        if old != 0 {
            release = Some(contexts.remove(old)?);
        }
        0
    } else {
        contexts.obtain(binding, value)?
    };
    slot.write_unaligned(handle);
    drop(contexts);
    if let Some(id) = release {
        bindings::discard(id);
    }
    Ok(())
}

pub(super) unsafe fn destroy(slot: *mut usize) -> Result<(), i32> {
    if !readable_slot(slot) || !writable_slot(slot) {
        return Err(MISMATCH);
    }
    let mut contexts = defer_lock(&CONTEXTS);
    let handle = slot.read_unaligned();
    // Both destroy APIs clear a supplied slot even on a handle mismatch.
    slot.write_unaligned(0);
    let id = contexts.remove(handle)?;
    drop(contexts);
    bindings::discard(id);
    Ok(())
}

pub(super) unsafe fn client_marshal(stub: *mut u8, handle: usize, _check: i32) -> Result<(), i32> {
    let s = stub as usize;
    let range = stub::window(s, 4, size_of::<Wire>(), true)?;
    // A client can shorten BufferLength without changing the allocation.
    let message = read::<usize>(s, 0)?;
    let base = read::<usize>(message, MSG_BUFFER)?;
    let end = base
        .checked_add(read::<u32>(s, LENGTH)? as usize)
        .ok_or(BAD_STUB_DATA)?;
    if base == 0 || range.cursor < base || range.next > end {
        return Err(BAD_STUB_DATA);
    }
    // Wine marshals the same wire data for either fCheck value. Commit
    // padding and cursor only once both the handle and the range are valid.
    marshal(handle, range.aligned as *mut u8)?;
    ptr::write_bytes(range.cursor as *mut u8, 0, range.aligned - range.cursor);
    stub::set(s, BUFFER, range.next);
    Ok(())
}

pub(super) unsafe fn client_unmarshal(
    stub: *mut u8,
    slot: *mut usize,
    binding: usize,
) -> Result<(), i32> {
    let s = stub as usize;
    let range = stub::window(s, 4, size_of::<Wire>(), false)?;
    // Unmarshalling requires a received buffer. Allocation capacity alone
    // does not establish that the response contains a complete context.
    if range.next > read::<usize>(s, END)? {
        return Err(BAD_STUB_DATA);
    }
    let message = read::<usize>(s, 0)?;
    let representation = read::<u32>(message, MSG_REPRESENTATION)?;
    // Overlapping outputs would immediately overwrite a new context ID.
    if (slot as usize).abs_diff(s + BUFFER) < size_of::<usize>() {
        return Err(BAD_STUB_DATA);
    }
    unmarshal(slot, binding, range.aligned as *const u8, representation)?;
    stub::set(s, BUFFER, range.next);
    Ok(())
}

// Microsoft Learn (rpcndr.h, NdrContextHandleSize) specifies BufferLength
// as the result. Use Wine's NdrContextHandleBufferSize sizing operation,
// since its exported NdrContextHandleSize is an unimplemented placeholder.
pub(super) unsafe fn size(stub: *mut u8, _memory: *const u8, format: *const u8) -> Result<(), i32> {
    if read::<u8>(format as usize, 0)? != FC_BIND_CONTEXT {
        return Err(INTERNAL_ERROR);
    }
    let s = stub as usize;
    stub::access(s, LENGTH + size_of::<u32>(), true)?;
    let next = read::<u32>(s, LENGTH)?
        .checked_next_multiple_of(4)
        .and_then(|n| n.checked_add(size_of::<Wire>() as u32))
        .ok_or(BAD_STUB_DATA)?;
    stub::set(s, LENGTH, next);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{
        NDRCContextBinding, NDRCContextMarshall, NDRCContextUnmarshall, NdrClientContextMarshall,
        NdrClientContextUnmarshall, NdrClientInitializeNew, NdrContextHandleSize, NdrFreeBuffer,
        NdrGetBuffer, RpcBindingFree, RpcBindingFromStringBindingA, RpcBindingReset,
        RpcSmDestroyClientContext, RpcSsDestroyClientContext, INVALID_BINDING,
    };
    use super::*;

    unsafe fn local_binding() -> usize {
        let mut handle = 0;
        assert_eq!(
            RpcBindingFromStringBindingA(b"ncalrpc:[context-test]\0".as_ptr(), &mut handle),
            OK
        );
        handle
    }

    #[test]
    fn client_context_exports_resolve_to_their_handlers() {
        for (name, entry) in [
            ("NDRCContextBinding", NDRCContextBinding as *const ()),
            ("NDRCContextMarshall", NDRCContextMarshall as *const ()),
            ("NDRCContextUnmarshall", NDRCContextUnmarshall as *const ()),
            (
                "NdrClientContextMarshall",
                NdrClientContextMarshall as *const (),
            ),
            (
                "NdrClientContextUnmarshall",
                NdrClientContextUnmarshall as *const (),
            ),
            ("NdrContextHandleSize", NdrContextHandleSize as *const ()),
            (
                "RpcSmDestroyClientContext",
                RpcSmDestroyClientContext as *const (),
            ),
            (
                "RpcSsDestroyClientContext",
                RpcSsDestroyClientContext as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("rpcrt4.dll", name), Some(entry), "{name}");
        }
    }

    #[test]
    fn uuid_identity_owns_one_binding_and_invalidates_all_aliases() {
        unsafe {
            let mut source = local_binding();
            let mut raw_slot = [0xccu8; 10];
            let slot = raw_slot.as_mut_ptr().add(1).cast::<usize>();
            slot.write_unaligned(0);
            let mut raw_wire = [0u8; 22];
            let wire = raw_wire.as_mut_ptr().add(1);
            wire.cast::<[u8; 20]>()
                .write_unaligned(std::array::from_fn(|i| i as u8 + 1));
            NDRCContextUnmarshall(slot, source, wire, 0x10);
            let handle = slot.read_unaligned();
            assert_ne!(handle, 0);
            let copy = NDRCContextBinding(handle);
            assert_ne!(copy, source);
            assert_eq!(RpcBindingReset(source), OK);

            let mut alias = 0;
            let mut changed_attributes = raw_wire;
            changed_attributes[1] ^= 0xff;
            NDRCContextUnmarshall(&mut alias, source, changed_attributes.as_ptr().add(1), 0x10);
            assert_eq!(alias, handle);
            assert_eq!(RpcBindingFree(&mut source), OK);
            assert_eq!(NDRCContextBinding(alias), copy);
            assert_eq!(bindings::render(copy).unwrap(), "ncalrpc:[context-test]");

            let mut out = [0xa5u8; 22];
            let dest = out.as_mut_ptr().add(1);
            NDRCContextMarshall(alias, dest);
            assert_eq!(&out[1..21], &raw_wire[1..21]);
            assert_eq!((out[0], out[21]), (0xa5, 0xa5));
            assert_eq!(RpcSmDestroyClientContext(slot), OK);
            assert_eq!(slot.read_unaligned(), 0);
            assert_eq!((raw_slot[0], raw_slot[9]), (0xcc, 0xcc));
            assert_eq!(bindings::validate(copy), Err(INVALID_BINDING));
            assert_eq!(binding(alias), Err(MISMATCH));
            assert_eq!(marshal(alias, dest), Err(MISMATCH));
            assert_eq!(&out[1..21], &raw_wire[1..21]);
            assert_eq!(RpcSmDestroyClientContext(&mut alias), MISMATCH);
            assert_eq!(alias, 0);

            let mut source = local_binding();
            NDRCContextUnmarshall(slot, source, wire, 0x10);
            assert_ne!(slot.read_unaligned(), handle);
            RpcSsDestroyClientContext(slot);
            assert_eq!(slot.read_unaligned(), 0);
            assert_eq!(RpcBindingFree(&mut source), OK);
        }
    }

    #[test]
    fn concurrent_aliases_share_one_entry_and_only_one_destroy_succeeds() {
        unsafe {
            let mut source = local_binding();
            let wire: [u8; 20] = std::array::from_fn(|i| 0xc0 + i as u8);
            let gate = std::sync::Barrier::new(2);
            let obtain = |representation| {
                let mut slot = 0;
                gate.wait();
                NDRCContextUnmarshall(&mut slot, source, wire.as_ptr(), representation);
                slot
            };
            let (first, second) = std::thread::scope(|scope| {
                let other = scope.spawn(|| obtain(0));
                (obtain(0x10), other.join().unwrap())
            });
            assert_eq!(first, second);
            let copy = NDRCContextBinding(first);
            let mut serialized = [0u8; 20];
            NDRCContextMarshall(second, serialized.as_mut_ptr());
            assert_eq!(serialized, wire);

            let release = |mut slot| {
                gate.wait();
                let status = RpcSmDestroyClientContext(&mut slot);
                (status, slot)
            };
            let mut outcomes = std::thread::scope(|scope| {
                let other = scope.spawn(|| release(first));
                [release(second), other.join().unwrap()]
            });
            outcomes.sort_unstable();
            assert_eq!(outcomes, [(OK, 0), (MISMATCH, 0)]);
            assert_eq!(bindings::validate(copy), Err(INVALID_BINDING));
            assert_eq!(RpcBindingFree(&mut source), OK);
        }
    }

    #[test]
    fn nil_uuid_releases_only_live_handles_and_bad_inputs_do_not_publish() {
        unsafe {
            let mut wire = [0xa5u8; 20];
            NDRCContextMarshall(0, wire.as_mut_ptr());
            assert_eq!(wire, [0; 20]);
            wire[0] = 1; // Attributes do not determine whether a context is nil.
            let mut slot = usize::MAX;
            assert_eq!(unmarshal(&mut slot, 0, wire.as_ptr(), 0x10), Err(MISMATCH));
            assert_eq!(slot, usize::MAX);
            assert_eq!(RpcSmDestroyClientContext(&mut slot), MISMATCH);
            assert_eq!(slot, 0);
            assert_eq!(RpcSmDestroyClientContext(ptr::null_mut()), MISMATCH);
            assert_eq!(binding(0), Err(MISMATCH));
            assert_eq!(marshal(0, ptr::null_mut()), Err(BAD_STUB_DATA));
            assert_eq!(
                unmarshal(&mut slot, 0, ptr::null(), 0x10),
                Err(BAD_STUB_DATA)
            );
            assert_eq!(
                unmarshal(ptr::null_mut(), 0, wire.as_ptr(), 0x10),
                Err(BAD_STUB_DATA)
            );
            assert_eq!(marshal(0, (usize::MAX - 8) as *mut u8), Err(BAD_STUB_DATA));

            let mut source = local_binding();
            let live = [0x6du8; 20];
            assert_eq!(
                unmarshal(&mut slot, 0, live.as_ptr(), 0x10),
                Err(INVALID_BINDING)
            );
            assert_eq!(slot, 0);
            NDRCContextUnmarshall(&mut slot, source, live.as_ptr(), 0x10);
            let copy = NDRCContextBinding(slot);
            let handle = slot;
            NDRCContextUnmarshall(&mut slot, source, wire.as_ptr(), 0x10);
            assert_eq!(slot, 0);
            assert_eq!(binding(handle), Err(MISMATCH));
            assert_eq!(bindings::validate(copy), Err(INVALID_BINDING));
            assert_eq!(RpcBindingFree(&mut source), OK);
        }
    }

    #[test]
    fn a_prematurely_freed_binding_cannot_escape_or_block_context_cleanup() {
        unsafe {
            let mut source = local_binding();
            let mut handle = 0;
            let wire = [0x7au8; 20];
            NDRCContextUnmarshall(&mut handle, source, wire.as_ptr(), 0x10);
            let mut copy = NDRCContextBinding(handle);
            assert_eq!(RpcBindingFree(&mut copy), OK);
            assert_eq!(binding(handle), Err(MISMATCH));
            let mut out = [0xccu8; 20];
            assert_eq!(marshal(handle, out.as_mut_ptr()), Err(MISMATCH));
            assert_eq!(out, [0xcc; 20]);
            assert_eq!(RpcSmDestroyClientContext(&mut handle), OK);
            assert_eq!(handle, 0);
            assert_eq!(RpcBindingFree(&mut source), OK);
        }
    }

    #[test]
    fn client_stub_aligns_and_commits_only_inside_both_bounds() {
        unsafe {
            let mut source = local_binding();
            let mut raw_msg = [0u8; 82];
            let mut raw_stub = [0u8; 402];
            let desc = [0usize; 3];
            let msg = raw_msg.as_mut_ptr().add(1);
            let stub = raw_stub.as_mut_ptr().add(1);
            NdrClientInitializeNew(msg, stub, desc.as_ptr().cast(), 1);
            let buffer = NdrGetBuffer(stub, 25, source);
            assert!(!buffer.is_null());
            ptr::write_bytes(buffer, 0xa5, 25);
            let cursor = stub.add(BUFFER).cast::<*mut u8>();
            let length = stub.add(LENGTH).cast::<u32>();
            let end = stub.add(END).cast::<*mut u8>();
            cursor.write_unaligned(buffer.add(1));
            let wire = [0x3fu8; 20];
            let mut handle = 0;
            NDRCContextUnmarshall(&mut handle, source, wire.as_ptr(), 0x10);

            length.write_unaligned(23);
            assert_eq!(client_marshal(stub, handle, 1), Err(BAD_STUB_DATA));
            length.write_unaligned(25);
            assert_eq!(client_marshal(stub, usize::MAX, 1), Err(MISMATCH));
            assert_eq!(cursor.read_unaligned(), buffer.add(1));
            assert_eq!(buffer.cast::<[u8; 25]>().read_unaligned(), [0xa5; 25]);

            NdrClientContextMarshall(stub, handle, 1);
            assert_eq!(cursor.read_unaligned(), buffer.add(24));
            assert_eq!(buffer.cast::<[u8; 4]>().read_unaligned(), [0xa5, 0, 0, 0]);
            assert_eq!(buffer.add(4).cast::<[u8; 20]>().read_unaligned(), wire);
            assert_eq!(buffer.add(24).read(), 0xa5);
            RpcSsDestroyClientContext(&mut handle);

            cursor.write_unaligned(buffer.add(1));
            for incomplete in [ptr::null_mut(), buffer.add(23)] {
                end.write_unaligned(incomplete);
                assert_eq!(
                    client_unmarshal(stub, &mut handle, source),
                    Err(BAD_STUB_DATA)
                );
            }
            end.write_unaligned(buffer.add(24));
            assert_eq!(
                client_unmarshal(stub, cursor.cast(), source),
                Err(BAD_STUB_DATA)
            );
            assert_eq!(client_unmarshal(stub, &mut handle, 0), Err(INVALID_BINDING));
            assert_eq!(cursor.read_unaligned(), buffer.add(1));
            assert_eq!(handle, 0);

            NdrClientContextUnmarshall(stub, &mut handle, source);
            assert_eq!(cursor.read_unaligned(), buffer.add(24));
            let mut round_trip = [0u8; 20];
            NDRCContextMarshall(handle, round_trip.as_mut_ptr());
            assert_eq!(round_trip, wire);
            assert_eq!(RpcSmDestroyClientContext(&mut handle), OK);

            // A narrowed response window expires with its owned buffer.
            cursor.write_unaligned(buffer.add(1));
            NdrFreeBuffer(stub);
            assert_eq!(end.read_unaligned(), ptr::null_mut());
            assert_eq!(client_marshal(stub, 0, 0), Err(BAD_STUB_DATA));
            assert_eq!(
                client_unmarshal(stub, &mut handle, source),
                Err(BAD_STUB_DATA)
            );
            assert_eq!(handle, 0);
            assert_eq!(RpcBindingFree(&mut source), OK);
        }
    }

    #[test]
    fn context_sizing_checks_format_and_both_kinds_of_overflow() {
        unsafe {
            let mut raw = [0xa5u8; 46];
            let stub = raw.as_mut_ptr().add(1);
            let length = stub.add(LENGTH).cast::<u32>();
            let format = [FC_BIND_CONTEXT, 0, 0, 0];
            for (before, expected) in [(0, 20), (1, 24), (4, 24), (5, 28)] {
                length.write_unaligned(before);
                NdrContextHandleSize(stub, ptr::null(), format.as_ptr());
                assert_eq!(length.read_unaligned(), expected);
            }
            assert_eq!(size(stub, ptr::null(), ptr::null()), Err(BAD_STUB_DATA));
            assert_eq!(
                size(stub, ptr::null(), [0x15].as_ptr()),
                Err(INTERNAL_ERROR)
            );
            assert_eq!(length.read_unaligned(), 28);
            for before in [u32::MAX, u32::MAX - 19] {
                length.write_unaligned(before);
                assert_eq!(size(stub, ptr::null(), format.as_ptr()), Err(BAD_STUB_DATA));
                assert_eq!(length.read_unaligned(), before);
            }
            assert_eq!(&raw[..41], &[0xa5; 41]);
            assert_eq!(raw[45], 0xa5);
        }
    }
}
