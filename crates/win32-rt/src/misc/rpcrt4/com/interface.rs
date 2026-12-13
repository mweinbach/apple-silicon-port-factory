//! In-process FC_IP records. The DWORD prefix, cursor movement and [in,out]
//! ownership follow Wine 12.0-rc2 dlls/rpcrt4/ndr_ole.c, Copyright 2001
//! Ove Kåven, TransGaming Technologies, and include/ndrtypes.h, Copyright
//! 2006 Robert Shearman for CodeWeavers. Pointer-sized correlation follows
//! dlls/rpcrt4/ndr_marshall.c, Copyright 2002 Greg Turner, 2003-2006
//! CodeWeavers, and tools/widl/typegen.c, Copyright 2005-2006 Eric Kohl
//! and Robert Shearman. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! The shared combase standard marshaler owns every live interface transfer.
//! Only the local opaque OBJREF goes on the wire, never a method or object VA.

use super::super::CANNOT_SUPPORT;
use super::{access, drop_reference, factory, guest_code, method, read, set, window, writable_slot, Format, BAD};
use crate::com::{Guid, IID_IUnknown};
use crate::misc::combase::{
    interface::{Incoming, Outgoing, WDTP_BYTES},
    CoGetMarshalSizeMax,
};
use crate::types::{E_INVALIDARG, S_OK};
use std::ptr;

type Result<T> = std::result::Result<T, i32>;

const STUB_FIELDS: usize = 232; // through pRpcChannelBuffer
const LENGTH: usize = 40;
const IS_CLIENT: usize = 56;
const CORR_INCREMENT: usize = 96;
const MAX_COUNT: usize = 104;
const STACK_TOP: usize = 136;
const DEST_CONTEXT: usize = 196;
const DEST_DATA: usize = 200;
const MSHCTX_INPROC: u32 = 3;
const MSHCTX_CROSSCTX: u32 = 4;
// WDTP carries two identical lengths. RpcStream writes only the second.
const RECORD: usize = WDTP_BYTES - 4;
const OBJREF: usize = RECORD - 4;

// Include the IID source in the snapshot to catch substitutions even
// when a replacement pointer happens to name an identical GUID.
#[derive(PartialEq, Eq)]
struct Correlation {
    stack: usize,
    offset: usize,
    pointer: usize,
    flags: Option<u16>,
}

#[derive(PartialEq, Eq)]
struct Description {
    iid: Guid,
    context: u32,
    dynamic: Option<Correlation>,
}

impl Description {
    unsafe fn load(stub: usize, format: *const u8) -> Result<Self> {
        access(stub, DEST_DATA + 8, true)?;
        let context = read(stub, DEST_CONTEXT)?;
        if read::<usize>(stub, DEST_DATA)? != 0 || context > MSHCTX_CROSSCTX {
            return Err(E_INVALIDARG);
        }
        if !matches!(context, MSHCTX_INPROC | MSHCTX_CROSSCTX) {
            return Err(CANNOT_SUPPORT);
        }
        let mut dynamic = None;
        let iid = if format.is_null() {
            IID_IUnknown
        } else {
            let format = Format::new(format as usize)?;
            match format.interface_description(0, stub)? {
                None => format.get(2)?,
                Some(offset) => {
                    // Only FC_TOP_LEVEL_CONFORMANCE | FC_HYPER, no operator.
                    // Non-interpreted stubs can precompute MaxCount.
                    let stack = read(stub, STACK_TOP)?;
                    let pointer = if stack == 0 {
                        read(stub, MAX_COUNT)?
                    } else {
                        read(stack, offset)?
                    };
                    let flags = match read::<u8>(stub, CORR_INCREMENT)? {
                        0 => None,
                        2 => Some(format.get(6)?),
                        _ => return Err(CANNOT_SUPPORT),
                    };
                    dynamic = Some(Correlation {
                        stack,
                        offset,
                        pointer,
                        flags,
                    });
                    if pointer == 0 {
                        IID_IUnknown
                    } else {
                        read(pointer, 0)?
                    }
                }
            }
        };
        Ok(Self { iid, context, dynamic })
    }
}

unsafe fn endpoint(object: usize) -> Result<()> {
    for slot in 0..3 {
        let target = method(object, slot)?;
        if !guest_code(target) && !factory::is_proxy_method(slot, target) {
            return Err(BAD);
        }
    }
    Ok(())
}

fn overlaps(left: usize, len: usize, right: usize, size: usize) -> bool {
    left < right.saturating_add(size) && right < left.saturating_add(len)
}

#[derive(PartialEq, Eq)]
struct Record {
    msg: usize,
    cursor: usize,
    next: usize,
    limit: usize,
    client: bool,
}

impl Record {
    unsafe fn load(stub: usize, size: usize, writing: bool) -> Result<Self> {
        access(stub, STUB_FIELDS, true)?;
        let range = window(stub, 1, size, writing)?;
        access(range.cursor, size, writing)?;
        if overlaps(stub, STUB_FIELDS, range.cursor, size) {
            return Err(BAD);
        }
        let client = read::<u8>(stub, IS_CLIENT)? != 0;
        let mut limit = range.limit;
        let length = read::<u32>(stub, LENGTH)? as usize;
        let msg = read::<usize>(stub, 0)?;
        let start = if msg != 0 {
            let buffer = read::<usize>(msg, 16)?;
            let actual = read::<u32>(msg, 24)? as usize;
            if buffer == 0 || range.cursor < buffer || overlaps(msg, 80, range.cursor, size) {
                return Err(BAD);
            }
            if actual != 0 {
                limit = limit.min(buffer.checked_add(actual).ok_or(BAD)?);
            }
            buffer
        } else {
            read(stub, 16)?
        };
        // A server's BufferLength is zero until the reply is sized. Its
        // incoming data is bounded by BufferStart/End and the RPC message.
        if writing || length != 0 {
            if start == 0 || range.cursor < start {
                return Err(BAD);
            }
            limit = limit.min(start.checked_add(length).ok_or(BAD)?);
        }
        if start != 0 {
            let used = range.next.checked_sub(start).ok_or(BAD)?;
            if crate::heap::size(start as *mut _).is_some_and(|n| used > n) {
                return Err(BAD);
            }
        }
        if range.next > limit {
            return Err(BAD);
        }
        Ok(Self {
            msg,
            cursor: range.cursor,
            next: range.next,
            limit,
            client,
        })
    }

    unsafe fn previous(&self, stub: usize, out: *mut *mut u8) -> Result<usize> {
        if !writable_slot(out)
            || overlaps(stub, STUB_FIELDS, out as usize, 8)
            || self.msg != 0 && overlaps(self.msg, 80, out as usize, 8)
            || overlaps(self.cursor, self.next - self.cursor, out as usize, 8)
        {
            return Err(BAD);
        }
        if !self.client {
            return Ok(0); // A server receives a fresh [out] slot.
        }
        let old = out.read_unaligned() as usize;
        if old != 0 {
            endpoint(old)?;
        }
        Ok(old)
    }
}

pub(in super::super) unsafe fn buffer_size(stub: *mut u8, object: *mut u8, format: *const u8) -> Result<()> {
    let stub = stub as usize;
    let desc = Description::load(stub, format)?;
    let length = read::<u32>(stub, LENGTH)?;
    let mut size = 0u32;
    if !object.is_null() {
        endpoint(object as usize)?;
        let hr = CoGetMarshalSizeMax(&mut size, &desc.iid, object.cast(), desc.context, ptr::null_mut(), 0);
        if hr != S_OK {
            return Err(hr);
        }
        if size as usize != OBJREF {
            return Err(CANNOT_SUPPORT);
        }
        if Description::load(stub, format)? != desc || read::<u32>(stub, LENGTH)? != length {
            return Err(BAD);
        }
    }
    let total = length.checked_add(4 + size).ok_or(BAD)?;
    if let Some(iid) = desc.dynamic {
        set(stub, MAX_COUNT, iid.pointer);
    }
    set(stub, LENGTH, total);
    Ok(())
}

pub(in super::super) unsafe fn marshal(stub: *mut u8, object: *mut u8, format: *const u8) -> Result<*mut u8> {
    let stub = stub as usize;
    let desc = Description::load(stub, format)?;
    let size = if object.is_null() { 4 } else { RECORD };
    let range = Record::load(stub, size, true)?;
    let mut bytes = [0u8; WDTP_BYTES];
    if !object.is_null() {
        endpoint(object as usize)?;
        if overlaps(range.cursor, size, object as usize, 8)
            || overlaps(range.cursor, size, read(object as usize, 0)?, 24)
        {
            return Err(BAD);
        }
        let mut transfer = Outgoing::default();
        transfer
            .queue(object.cast(), desc.iid, bytes.as_mut_ptr())
            .map_err(|e| e as i32)?;
        transfer.prepare(&desc.context).map_err(|e| e as i32)?;
        // QueryInterface can disconnect, retire the apartment, or change
        // the caller's destination. Drop an uncommitted transfer on error.
        if Description::load(stub, format)? != desc || Record::load(stub, size, true)? != range {
            return Err(BAD);
        }
        transfer.publish().map_err(|e| e as i32)?;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr().add(4), range.cursor as *mut u8, size);
    set(stub, MAX_COUNT, 0usize);
    set(stub, 8, range.next);
    Ok(ptr::null_mut())
}

pub(in super::super) unsafe fn unmarshal(
    stub: *mut u8,
    out: *mut *mut u8,
    format: *const u8,
    _must_alloc: u8,
) -> Result<*mut u8> {
    let stub = stub as usize;
    let desc = Description::load(stub, format)?;
    let prefix = Record::load(stub, 4, false)?;
    let length = read::<u32>(prefix.cursor, 0)? as usize;
    if !matches!(length, 0 | OBJREF) {
        return Err(BAD);
    }
    let range = Record::load(stub, 4 + length, false)?;
    let old = range.previous(stub, out)?;
    let mut transfer = Incoming::default();
    let value = if length == 0 {
        ptr::null_mut()
    } else {
        let wire = read::<[u8; RECORD]>(range.cursor, 0)?;
        let mut bytes = [0u8; WDTP_BYTES];
        bytes[..4].copy_from_slice(&wire[..4]);
        bytes[4..].copy_from_slice(&wire);
        // CoUnmarshalInterface(IID_NULL) requests the recorded IID. If the
        // format supplies a constant IID, also require it to match.
        let iid = if format.is_null() {
            read(wire.as_ptr() as usize, 12)?
        } else {
            desc.iid
        };
        let object = transfer
            .receive(&desc.context, bytes.as_ptr(), iid)
            .map_err(|e| e as i32)?;
        endpoint(object.as_usize())?;
        if Description::load(stub, format)? != desc
            || Record::load(stub, RECORD, false)? != range
            || read::<[u8; RECORD]>(range.cursor, 0)? != wire
            || range.previous(stub, out)? != old
        {
            return Err(BAD);
        }
        transfer.validate().map_err(|e| e as i32)?;
        object.into_raw().cast()
    };
    // Publish only after validating all destinations. Committing or
    // releasing the old [in,out] pointer may reenter through Release.
    out.write_unaligned(value);
    set(stub, 8, range.next);
    transfer.commit();
    drop_reference(old);
    Ok(ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::super::{super as rpc, tests::Guest};
    use super::*;
    use crate::com::guid;
    use crate::misc::combase::{CoInitializeEx, CoUninitialize};
    use crate::types::E_NOINTERFACE;

    const FC_IP: u8 = 0x2f;
    const FC_CONSTANT_IID: u8 = 0x5a;
    const OTHER: Guid = guid("12233445-5667-7889-90aa-bbccddeeff00");

    unsafe fn callback(
        target: u64,
        this: u64,
        b: u64,
        c: u64,
        _d: u64,
        _e: u64,
        _f: u64,
        _g: u64,
        _h: u64,
    ) -> u64 {
        let object = this as usize;
        let refs = read::<usize>(object, 8).unwrap();
        match target & 4095 {
            0x10 => {
                let iid = read::<Guid>(b as usize, 0).unwrap();
                if iid != IID_IUnknown && iid != OTHER {
                    set(c as usize, 0, 0usize);
                    return E_NOINTERFACE as u64;
                }
                let mutate = read::<usize>(object, 16).unwrap();
                if mutate != 0 {
                    set(mutate, 8, 0usize);
                    set(object, 16, 0usize);
                }
                set(object, 8, refs + 1);
                set(c as usize, 0, object);
                0
            }
            0x20 | 0x30 => {
                let count = if target & 4095 == 0x20 { refs + 1 } else { refs - 1 };
                set(object, 8, count);
                count as u64
            }
            _ => panic!("unexpected COM transfer callback {target:#x}"),
        }
    }

    #[test]
    fn local_interface_record_retains_transfers_and_releases_one_reference() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(ptr::null_mut(), 0), S_OK);
            let guest = Guest::with_dispatcher(callback);
            let table = guest.unknown();
            let mut owner = [table.as_ptr() as usize, 1, 0];
            let mut previous = [table.as_ptr() as usize, 1, 0];
            let object = owner.as_mut_ptr().cast();
            let old = previous.as_mut_ptr().cast();
            let mut output = [0x55u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut u8>();
            out.write_unaligned(old);
            let mut storage = [0u8; 401];
            let stub = storage.as_mut_ptr().add(1);
            let s = stub as usize;
            let mut format = [0u8; 18];
            format[..2].copy_from_slice(&[FC_IP, FC_CONSTANT_IID]);
            format[2..].copy_from_slice(&OTHER.to_bytes());
            let fmt = format.as_ptr();
            let mut bytes = [0xa5u8; RECORD + 2];
            let at = bytes.as_mut_ptr().add(1) as usize;
            let mut message = [0u64; 10];
            let msg = message.as_mut_ptr() as usize;
            set(msg, 16, at);
            set(msg, 24, RECORD as u32);
            set(s, 0, msg);
            set(s, DEST_CONTEXT, MSHCTX_INPROC);
            set(s, LENGTH, 3u32);
            rpc::NdrInterfacePointerBufferSize(stub, object, fmt);
            assert_eq!(read::<u32>(s, LENGTH), Ok(3 + RECORD as u32));
            assert_eq!(owner[1], 1);
            set(s, LENGTH, RECORD as u32);
            set(s, 8, [at, at, at + RECORD]);
            set(s, MAX_COUNT, usize::MAX);

            // The marshaler's QI can invalidate the destination before
            // publication. The pending identity must be released on error.
            owner[2] = s;
            assert_eq!(marshal(stub, object, fmt), Err(BAD));
            assert_eq!(owner[1..], [1, 0]);
            assert_eq!(bytes, [0xa5; RECORD + 2]);
            set(s, 8, at);
            assert!(rpc::NdrInterfacePointerMarshall(stub, object, fmt).is_null());
            assert_eq!(owner[1], 2);
            assert_eq!(read::<usize>(s, 8), Ok(at + RECORD));
            assert_eq!(read::<usize>(s, MAX_COUNT), Ok(0));
            assert_eq!(read::<u32>(at, 0), Ok(OBJREF as u32));
            assert_eq!(read::<[u8; 4]>(at, 4), Ok(*b"MEOW"));
            assert_eq!(read::<Guid>(at, 12), Ok(OTHER));
            assert_eq!((bytes[0], bytes[RECORD + 1]), (0xa5, 0xa5));

            set(s, IS_CLIENT, 1u8);
            set(s, 8, at);
            let original = bytes;
            bytes[5] ^= 1; // corrupt the signature, leave the IPID intact
            assert!(unmarshal(stub, out, fmt, 1).is_err());
            bytes.copy_from_slice(&original);
            assert_eq!(read::<usize>(s, 8), Ok(at));
            assert_eq!(out.read_unaligned(), old);
            assert_eq!((owner[1], previous[1]), (2, 1));

            owner[2] = s;
            assert_eq!(unmarshal(stub, out, fmt, 1), Err(BAD));
            assert_eq!(owner[1..], [2, 0]);
            assert_eq!(out.read_unaligned(), old);
            assert_eq!(previous[1], 1);
            set(s, 8, at);
            assert!(rpc::NdrInterfacePointerUnmarshall(stub, out, fmt, 1).is_null());
            assert_eq!(out.read_unaligned(), object);
            assert_eq!((output[0], output[9]), (0x55, 0x55));
            assert_eq!((owner[1], previous[1]), (2, 0));
            assert_eq!(read::<usize>(s, 8), Ok(at + RECORD));
            set(s, 8, at);
            assert!(unmarshal(stub, out, fmt, 0).is_err()); // normal transfer is single-use
            assert_eq!(out.read_unaligned(), object);
            assert_eq!(owner[1], 2);
            rpc::NdrInterfacePointerFree(stub, object, fmt);
            assert_eq!(owner[1], 1);

            // Swap the StackTop IID argument during a successful guest QI.
            // Neither a live IPID nor a changed buffer may survive the error.
            let dynamic = [FC_IP, 0x5c, 0x2b, 0, 8, 0, 5, 0];
            let iid = OTHER;
            let mut slots = [0, ptr::addr_of!(iid) as usize];
            let stack = slots.as_mut_ptr() as usize;
            set(s, CORR_INCREMENT, 2u8);
            set(s, STACK_TOP, stack);
            owner[2] = stack;
            assert_eq!(marshal(stub, object, dynamic.as_ptr()), Err(BAD));
            assert_eq!(slots[1], 0);
            assert_eq!(owner[1..], [1, 0]);
            assert_eq!(bytes, original);
            assert_eq!(read::<usize>(s, 8), Ok(at));
            drop(guest);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn iid_is_reads_only_a_checked_win64_pointer_slot_or_precomputed_count() {
        unsafe {
            let mut storage = [0u64; 50];
            let stub = storage.as_mut_ptr().cast::<u8>();
            let s = stub as usize;
            let iid = OTHER;
            let mut slots = [0u8; 17];
            let stack = slots.as_mut_ptr().add(1) as usize;
            let mut format = [FC_IP, 0x5c, 0x2b, 0, 8, 0, 5, 0];
            let fmt = format.as_ptr();
            set(s, DEST_CONTEXT, MSHCTX_INPROC);
            set(s, STACK_TOP, stack);
            set(stack, 8, ptr::addr_of!(iid) as usize);
            for increment in [0u8, 2] {
                set(s, CORR_INCREMENT, increment);
                set(s, MAX_COUNT, usize::MAX);
                set(s, LENGTH, 0u32);
                let desc = Description::load(s, fmt).unwrap();
                assert_eq!(desc.iid, OTHER);
                assert_eq!(buffer_size(stub, ptr::null_mut(), fmt), Ok(()));
                assert_eq!(read::<usize>(s, MAX_COUNT), Ok(ptr::addr_of!(iid) as usize));
                assert_eq!(read::<u32>(s, LENGTH), Ok(4));
            }
            for (position, value) in [(2, 0x29), (3, 0x54), (4, 4), (5, 0x80), (6, 0x10)] {
                let saved = std::mem::replace(&mut format[position], value);
                assert!(Description::load(s, fmt).is_err());
                format[position] = saved;
            }
            let short = crate::heap::alloc(15, true);
            assert!(!short.is_null());
            set(s, STACK_TOP, short as usize);
            assert_eq!(buffer_size(stub, ptr::null_mut(), fmt), Err(BAD));
            set(s, STACK_TOP, stack);
            set(stack, 8, short as usize);
            assert_eq!(buffer_size(stub, ptr::null_mut(), fmt), Err(BAD));
            assert!(crate::heap::free(short));
            set(s, STACK_TOP, 0usize);
            assert_eq!(Description::load(s, fmt).unwrap().iid, OTHER);
            set(s, MAX_COUNT, 0usize);
            assert_eq!(Description::load(s, fmt).unwrap().iid, IID_IUnknown);
        }
    }

    #[test]
    fn empty_records_and_invalid_contexts_are_bounded_before_com_calls() {
        unsafe {
            let mut stub = [0u64; 50];
            let base = stub.as_mut_ptr().cast();
            let s = base as usize;
            let mut bytes = [0xccu8; 6];
            let at = bytes.as_mut_ptr().add(1) as usize;
            let mut out = 1usize as *mut u8;
            let null = ptr::null();
            let empty = ptr::null_mut();
            set(s, 8, [at, at, at + 4]);
            for (context, data, error) in [(0, 0, CANNOT_SUPPORT), (5, 0, E_INVALIDARG), (3, 1, E_INVALIDARG)] {
                set(s, DEST_CONTEXT, context as u32);
                set(s, DEST_DATA, data as usize);
                assert_eq!(buffer_size(base, empty, null), Err(error));
                assert_eq!(marshal(base, empty, null), Err(error));
                assert_eq!(unmarshal(base, &mut out, null, 0), Err(error));
            }
            set(s, DEST_CONTEXT, MSHCTX_CROSSCTX);
            set(s, DEST_DATA, 0usize);
            let dynamic = [FC_IP, 0];
            assert_eq!(buffer_size(base, empty, dynamic.as_ptr()), Err(CANNOT_SUPPORT));
            assert_eq!(marshal(base, empty, [0u8; 2].as_ptr()), Err(BAD));
            let short = crate::heap::alloc(17, true);
            assert!(!short.is_null());
            set(short as usize, 0, [FC_IP, FC_CONSTANT_IID]);
            assert_eq!(buffer_size(base, empty, short.cast()), Err(BAD));
            assert!(crate::heap::free(short));
            set(s, LENGTH, u32::MAX);
            assert_eq!(buffer_size(base, empty, null), Err(BAD));
            set(s, LENGTH, 3u32);
            assert_eq!(marshal(base, empty, null), Err(BAD));
            assert_eq!(bytes, [0xcc; 6]);
            set(s, LENGTH, 0u32);
            assert_eq!(buffer_size(base, empty, null), Ok(()));
            assert_eq!(read::<u32>(s, LENGTH), Ok(4));
            assert_eq!(marshal(base, empty, null), Ok(empty));
            assert_eq!(bytes, [0xcc, 0, 0, 0, 0, 0xcc]);
            set(s, 8, at);
            set(at, 0, OBJREF as u32);
            assert_eq!(unmarshal(base, &mut out, null, 0), Err(BAD));
            set(at, 0, 0u32);
            assert_eq!(unmarshal(base, (s + 8) as *mut _, null, 0), Err(BAD));
            assert_eq!(out as usize, 1);
            assert_eq!(unmarshal(base, &mut out, null, 0), Ok(empty));
            assert!(out.is_null());
            assert_eq!(read::<usize>(s, 8), Ok(at + 4));
        }
    }
}
