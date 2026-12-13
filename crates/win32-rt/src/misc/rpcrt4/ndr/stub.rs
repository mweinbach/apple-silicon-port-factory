//! Local NDR32 stub operations. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_clientserver.c, Copyright 2002 Ove Kåven, TransGaming
//! Technologies, and ndr_marshall.c, Copyright 2002 Greg Turner and
//! 2003-2006 CodeWeavers. LGPL-2.1-or-later.

use super::super::{guest_callback, ss, INVALID_ARG, OUT_OF_MEMORY};
use super::{message, ptr, read, Result, BAD, UNSUPPORTED};

pub(in super::super) mod channel;
pub(in super::super) mod clear;
pub(in super::super) mod complex;
pub(in super::super) mod correlation;
pub(in super::super) mod hard;
pub(in super::super) mod pointers;
pub(in super::super) mod unions;
pub(in super::super) mod values;

// Win64 MIDL_STUB_MESSAGE in include/rpcndr.h, RPC_MESSAGE in rpcdcep.h.
// The caller can place either structure at any byte alignment.
const RPC_MSG: usize = 0;
const BUFFER: usize = 8;
const START: usize = 16;
const END: usize = 24;
const LENGTH: usize = 40;
const IS_CLIENT: usize = 56;
const ALLOC: usize = 120;
const FLAGS: usize = 192;
const BUFFER_VALID: u16 = 1 << 9;
const CHANNEL: usize = 224;
const MEMORY_LIST: usize = 312;
const MSG_BUFFER: usize = 16;
const MSG_LENGTH: usize = 24;
const INVALID_BUFFER: i32 = 1784;

pub(in super::super) fn access(base: usize, bytes: usize, write: bool) -> Result<()> {
    if !super::super::accessible(base, bytes, write) {
        return Err(BAD);
    }
    Ok(())
}

// Check the entire affected range with access() before writing any field.
pub(in super::super) unsafe fn set<T: Copy>(base: usize, offset: usize, value: T) {
    ((base + offset) as *mut T).write_unaligned(value);
}

fn separate_descriptors(stub: usize, msg: usize) -> Result<()> {
    if stub < msg.checked_add(80).ok_or(BAD)?
        && msg < stub.checked_add(MEMORY_LIST + 8).ok_or(BAD)?
    {
        return Err(BAD);
    }
    Ok(())
}

pub(in super::super) unsafe fn initialize(msg: usize, stub: usize, desc: usize, op: Option<u32>) -> Result<()> {
    access(stub, MEMORY_LIST + 8, true)?;
    access(msg, 80, op.is_some())?;
    separate_descriptors(stub, msg)?;
    let [interface, allocate, free] = read::<[usize; 3]>(desc, 0)?;
    if let Some(op) = op {
        set(msg, 0, 0usize); // Handle
        set(msg, 8, 0x10u32); // NDR_LOCAL_DATA_REPRESENTATION
        set(msg, 28, op | 0x8000); // RPC_FLAGS_VALID_BIT
        set(msg, 40, interface);
        set(msg, 48, 0usize); // ReservedForRuntime
        set(msg, 72, 0u32); // RpcFlags
        set(stub, START, 0usize);
        set(stub, END, 0usize);
    } else {
        let start = read::<usize>(msg, MSG_BUFFER)?;
        let length = read::<u32>(msg, MSG_LENGTH)? as usize;
        let end = start.checked_add(length).ok_or(BAD)?;
        if length > 0 {
            access(start, length, false)?;
        }
        set(stub, BUFFER, start);
        set(stub, START, start);
        set(stub, END, end);
        set(stub, 176, 0usize); // FullPtrXlatTables
    }
    correlation::reset(stub);
    set(stub, RPC_MSG, msg);
    // As observed by Wine's test_server_init, the server input's bounds
    // live in BufferStart/End. BufferLength starts at zero for the reply.
    set(stub, LENGTH, 0u32);
    set(stub, IS_CLIENT, u8::from(op.is_some()));
    set(stub, 60, 0u32); // ReuseBuffer
    set(stub, 64, [0usize; 2]); // Allocation and pointer-queue state
    set(stub, 80, 0u32); // IgnoreEmbeddedPointers
    set(stub, 88, 0usize); // PointerBufferMark
    set(stub, 96, 0u32); // CorrDespIncrement, uFlags and UniquePtrCount
    set(stub, ALLOC, [allocate, free, 0]); // pfnAllocate, pfnFree, StackTop
    set(stub, 168, desc);
    set(stub, 184, [0u32; 2]); // FullPtrRefId, PointerLength
    set(stub, FLAGS, 0u16); // Leave the high, reserved half untouched.
    set(stub, 196, 2u32); // MSHCTX_DIFFERENTMACHINE
    set(stub, 200, 0usize); // pvDestContext
    set(stub, CHANNEL, [0usize; 2]); // pRpcChannelBuffer, pArrayInfo
    set(stub, 272, 0u32); // dwStubPhase
    set(stub, 288, [0usize; 4]); // pAsyncMsg, pCorrInfo, pCorrMemory, pMemoryList
    Ok(())
}

// If callers narrowed BufferStart/End into a local allocation, dropping it
// must not turn that range into a standalone borrowed window. Preserve
// unrelated input bounds (in particular a server's original request).
unsafe fn explicit_bounds(stub: usize) -> Result<(usize, usize)> {
    let [start, end] = read::<[usize; 2]>(stub, START)?;
    let end = if end == 0 {
        start.saturating_add(read::<u32>(stub, LENGTH)? as usize)
    } else {
        end
    };
    Ok((start, end))
}

unsafe fn forget_retired(stub: usize, (start, end): (usize, usize), (base, limit): (usize, usize)) {
    if (base..limit).contains(&start) || (start < limit && base < end) {
        set(stub, START, [0usize; 2]);
    }
}

pub(in super::super) unsafe fn get_buffer(stub: usize, size: u32, handle: usize) -> Result<*mut u8> {
    access(stub, FLAGS + 2, true)?;
    let msg = read(stub, RPC_MSG)?;
    separate_descriptors(stub, msg)?;
    if read::<usize>(stub, CHANNEL)? != 0 {
        return Err(INVALID_ARG);
    }
    let flags = read::<u16>(stub, FLAGS)?;
    let bounds = explicit_bounds(stub)?;
    let (addr, old) = message::get_for_stub(stub, msg, handle, size)?;
    if let Some(retired) = old {
        forget_retired(stub, bounds, retired);
    }
    set(stub, BUFFER, addr);
    set(stub, LENGTH, size);
    set(stub, FLAGS, flags | BUFFER_VALID);
    Ok(addr as *mut u8)
}

pub(in super::super) unsafe fn free_buffer(stub: usize) -> Result<()> {
    access(stub, FLAGS + 2, true)?;
    let flags = read::<u16>(stub, FLAGS)?;
    if flags & BUFFER_VALID != 0 {
        // Windows leaves the numeric cursor and length fields intact.
        // The ownership bit makes a second NdrFreeBuffer a no-op.
        let bounds = explicit_bounds(stub)?;
        let retired = message::release(stub, read(stub, RPC_MSG)?)?;
        forget_retired(stub, bounds, retired);
        set(stub, FLAGS, flags & !BUFFER_VALID);
    }
    Ok(())
}

// Local proxy/stub metadata queries adapted from Wine 12.0-rc2
// dlls/rpcrt4/cpsf.c and cstub.c, Copyright 2001 Ove Kåven, TransGaming
// Technologies, 2009 Alexandre Julliard. LGPL-2.1-or-later.
enum RefOp {
    Read,
    Add,
    Release,
}

pub(in super::super) unsafe fn refs(object: usize, increment: bool) -> Result<u32> {
    update_refs(object, if increment { RefOp::Add } else { RefOp::Read })
}

pub(in super::super) unsafe fn release_ref(object: usize) -> Result<u32> {
    update_refs(object, RefOp::Release)
}

unsafe fn update_refs(object: usize, op: RefOp) -> Result<u32> {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    static UNALIGNED_REFS: Mutex<()> = Mutex::new(());

    // CStdPSFactoryBuffer and CStdStubBuffer both have RefCount after lpVtbl.
    access(object, 12, !matches!(op, RefOp::Read))?;
    let count = (object + 8) as *mut u32;
    if count.is_aligned() {
        let atomic = AtomicU32::from_ptr(count);
        return Ok(match op {
            RefOp::Add => atomic.fetch_add(1, Ordering::SeqCst).wrapping_add(1),
            RefOp::Read => atomic.load(Ordering::SeqCst),
            RefOp::Release => {
                let old = atomic.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .map_err(|_| BAD)?;
                old - 1
            }
        });
    }
    // An ARM atomic access would trap on an unaligned guest object. Serialize
    // the fallback with other local reference operations on these objects.
    let _guard = crate::thread::defer_lock(&UNALIGNED_REFS);
    let value = count.read_unaligned();
    let next = match op {
        RefOp::Read => return Ok(value),
        RefOp::Add => value.wrapping_add(1),
        RefOp::Release => value.checked_sub(1).ok_or(BAD)?,
    };
    count.write_unaligned(next);
    Ok(next)
}

pub(in super::super) unsafe fn query_interface(object: usize, iid: usize, out: usize) -> Result<i32> {
    // IUnknown and IRpcStubBuffer (Wine include/objidlbase.idl).
    const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
    const STUB: [u8; 16] = [0xfc, 0x6a, 0xf5, 0xd5, 0x3b, 0x59, 0x1a, 0x10, 0xb5, 0x69, 8, 0, 0x2b, 0x2d, 0xbf, 0x7a];
    access(out, size_of::<usize>(), true)?;
    set(out, 0, 0usize);
    let iid = read::<[u8; 16]>(iid, 0)?;
    if !matches!(iid, UNKNOWN | STUB) {
        return Ok(0x8000_4002u32 as i32); // E_NOINTERFACE
    }
    let vtable = read::<usize>(object, 0)?;
    let add_ref = read::<usize>(vtable, 8)?;
    if add_ref == super::super::CStdStubBuffer_AddRef as *const () as usize
        || super::super::builtin_thunk("rpcrt4.dll", "CStdStubBuffer_AddRef") == Some(add_ref)
    {
        refs(object, true)?;
    } else if guest_callback(add_ref) {
        crate::call_guest8(add_ref, object as u64, 0, 0, 0, 0, 0, 0, 0);
        access(out, size_of::<usize>(), true)?;
    } else {
        return Err(BAD);
    }
    set(out, 0, object);
    Ok(0)
}

pub(in super::super) unsafe fn supports_iid(stub: usize, iid: usize) -> Result<bool> {
    let methods = read::<usize>(stub, 0)?;
    // The guest vtable follows its Win64 CInterfaceStubHeader (rpcproxy.h).
    let header = methods.checked_sub(32).ok_or(BAD)?;
    let supported = read::<usize>(header, 0)?;
    Ok(read::<[u8; 16]>(iid, 0)? == read::<[u8; 16]>(supported, 0)?)
}

fn allocation_layout(len: usize) -> Result<(u32, usize)> {
    let aligned = len.checked_next_multiple_of(8).ok_or(BAD)?;
    let stored_size = u32::try_from(aligned).map_err(|_| BAD)?;
    Ok((stored_size, aligned.checked_add(24).ok_or(BAD)?))
}

unsafe fn allocation_node(addr: usize, stored_size: u32, previous: usize) -> usize {
    let node = addr + stored_size as usize;
    set(node, 0, [0x4d45_4d4c_u32, stored_size, 0]); // MEML, size, reserved
    set(node, 16, previous);
    node
}

pub(in super::super) unsafe fn allocate(stub: usize, len: usize) -> Result<*mut u8> {
    let (stored_size, total) = allocation_layout(len)?;
    access(stub, MEMORY_LIST + 8, true)?;
    let allocator = read::<usize>(stub, ALLOC)?;
    let addr = ss::alloc_callback(allocator, total)?;
    if addr == 0 {
        return Err(OUT_OF_MEMORY);
    }
    // The allocator can reenter or update the stub. Link to the latest head.
    access(stub, MEMORY_LIST + 8, true)?;
    access(addr, total, true)?;
    let previous = read::<usize>(stub, MEMORY_LIST)?;
    set(stub, MEMORY_LIST, allocation_node(addr, stored_size, previous));
    Ok(addr as *mut u8)
}

unsafe fn message_bounds(stub: usize) -> Result<(usize, usize)> {
    let msg = read::<usize>(stub, RPC_MSG)?;
    let start = read::<usize>(msg, MSG_BUFFER)?;
    let size = read::<u32>(msg, MSG_LENGTH)? as usize;
    Ok((start, start.checked_add(size).ok_or(INVALID_BUFFER)?))
}

pub(in super::super) unsafe fn marshal_info(callback: usize, level: u32, info: usize) -> Result<()> {
    if level != 1 || callback == 0 || info == 0 {
        return Err(INVALID_ARG);
    }
    access(info, 88, true)?;
    set(info, 0, level);
    set(info, 8, [0usize; 10]); // NDR_USER_MARSHAL_INFO_LEVEL1
    if read::<u32>(callback, 24)? != 0x5553_5243 { // USER_MARSHAL_CB_SIGNATURE
        return Err(INVALID_ARG);
    }
    let stub = read::<usize>(callback, 8)?;
    let functions = read::<[usize; 2]>(stub, ALLOC)?;
    let channel = read::<usize>(stub, CHANNEL)?;
    set(info, 24, functions);
    set(info, 40, channel);
    if matches!(read::<u32>(callback, 28)?, 1 | 2) {
        let (start, end) = message_bounds(stub)?;
        let buffer = read::<usize>(stub, BUFFER)?;
        if !(start..=end).contains(&buffer) {
            return Err(INVALID_BUFFER);
        }
        set(info, 8, buffer);
        set(info, 16, (end - buffer) as u32);
    }
    Ok(())
}

// A server may borrow its request buffer. The caller can describe that
// storage with BufferEnd or with BufferStart and BufferLength alone.
unsafe fn borrowed_bounds(stub: usize) -> Result<std::ops::Range<usize>> {
    let [start, mut end] = read::<[usize; 2]>(stub, START)?;
    if start == 0 {
        return Ok(0..0);
    }
    if end == 0 {
        end = start.checked_add(read::<u32>(stub, LENGTH)? as usize).ok_or(BAD)?;
    }
    if end < start {
        return Err(BAD);
    }
    if let Some(size) = crate::heap::size(start as _) {
        end = end.min(start.saturating_add(size));
    }
    Ok(start..end)
}

pub(in super::super) struct Window {
    pub(in super::super) cursor: usize,
    pub(in super::super) aligned: usize,
    pub(in super::super) next: usize,
    pub(in super::super) limit: usize,
}

// NdrGetBuffer sets BufferValid and owns the active output. On a server
// BufferStart/End still describe borrowed input and must not authorize or
// block access to the separately allocated reply.
pub(in super::super) unsafe fn window(stub: usize, align: usize, len: usize, writing: bool) -> Result<Window> {
    access(stub, BUFFER + 8, true)?;
    let cursor = read::<usize>(stub, BUFFER)?;
    let start = read::<usize>(stub, START)?;
    let end = read::<usize>(stub, END)?;
    let (start, end) = if read::<u16>(stub, FLAGS)? & BUFFER_VALID != 0 {
        let msg = read(stub, RPC_MSG)?;
        let channel = read::<usize>(stub, CHANNEL)?;
        let (base, limit) = if channel != 0 {
            channel::bounds(stub, msg, channel)?
        } else {
            message::owned_bounds(stub, msg)?
        };
        if read::<u8>(stub, IS_CLIENT)? == 0 && start != base {
            (base, limit)
        } else {
            // Explicit client bounds may narrow the message but can never
            // enlarge its allocation, even when the allocator rounded up.
            (base.max(start), if end == 0 { limit } else { end.min(limit) })
        }
    } else if writing && read::<u8>(stub, IS_CLIENT)? == 0 && read::<usize>(stub, CHANNEL)? != 0 {
        // A server's channel supplies its reply without transferring
        // ownership to the stub. BufferStart/End still bound the request.
        let (base, limit) = message_bounds(stub)?;
        let requested = base.checked_add(read::<u32>(stub, LENGTH)? as usize).ok_or(BAD)?;
        (base, limit.min(requested))
    } else if end != 0 {
        (start, end)
    } else if start != 0 {
        (start, start.checked_add(read::<u32>(stub, LENGTH)? as usize).ok_or(BAD)?)
    } else {
        return Err(BAD);
    };
    let aligned = cursor.checked_next_multiple_of(align).ok_or(BAD)?;
    let next = aligned.checked_add(len).ok_or(BAD)?;
    let end = if start == 0 {
        end
    } else {
        crate::heap::size(start as _).map_or(end, |n| end.min(start.saturating_add(n)))
    };
    if cursor < start || next > end {
        return Err(BAD);
    }
    access(cursor, next - cursor, writing)?;
    Ok(Window { cursor, aligned, next, limit: end })
}

pub(in super::super) const fn scalar_layout(format: u8) -> Result<(usize, usize)> {
    Ok(match format {
        0x01..=0x04 => (1, 1),
        0x05..=0x07 => (2, 2),
        0x08..=0x0a | 0x0e | 0x10 => (4, 4),
        0x0b | 0x0c => (8, 8),
        0x0d => (2, 4), // FC_ENUM16
        0xb8 | 0xb9 => (4, 8), // FC_INT3264 and FC_UINT3264
        _ => return Err(UNSUPPORTED),
    })
}

pub(in super::super) unsafe fn simple(stub: usize, memory: usize, format: u8, writing: bool) -> Result<()> {
    if format == 0x0f { // FC_IGNORE
        return Ok(());
    }
    let (wire, native) = scalar_layout(format)?;
    let range = window(stub, wire, wire, writing)?;
    access(memory, native, !writing)?;
    // Stage one scalar to support overlapping input/output and preserve
    // floating-point bit patterns. Validate before changing any destination.
    let mut data = [0u8; 8];
    if writing {
        ptr::copy_nonoverlapping(memory as *const u8, data.as_mut_ptr(), native);
        if format == 0x0d && u64::from_le_bytes(data) > i16::MAX as u64 {
            return Err(1781); // RPC_X_ENUM_VALUE_OUT_OF_RANGE
        }
        ptr::write_bytes(range.cursor as *mut u8, 0, range.aligned - range.cursor);
        ptr::copy_nonoverlapping(data.as_ptr(), range.aligned as *mut u8, wire);
    } else {
        ptr::copy_nonoverlapping(range.aligned as *const u8, data.as_mut_ptr(), wire);
        if format == 0xb8 && data[3] & 0x80 != 0 {
            data[4..].fill(0xff);
        }
        ptr::copy_nonoverlapping(data.as_ptr(), memory as *mut u8, native);
    }
    set(stub, BUFFER, range.next);
    Ok(())
}
