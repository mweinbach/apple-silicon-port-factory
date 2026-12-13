//! MIDL encoding services handle lifecycle. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_es.c and include/midles.h. Copyright 2007 Robert Shearman
//! for CodeWeavers. LGPL-2.1-or-later.
//!
//! The handle is an actual MIDL_ES_MESSAGE, including the MIDL_STUB_MESSAGE
//! prefix. Its buffers, callbacks and encoded-size output belong to the caller.
//! Constructors and resets do not perform any encoding or invoke callbacks.

use super::ndr::{
    read,
    stub::{self, access, set},
    LIMIT,
};
use super::{BAD_STUB_DATA as BAD, CANNOT_SUPPORT as UNSUPPORTED, INVALID_ARG, OK, OUT_OF_MEMORY};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

mod codec;
pub(super) mod procedure;
mod stream;

pub(super) use stream::procedure_id;

pub(super) use codec::{
    align_size, align_size2, decode, decode2, encode, encode2, free2, simple_align_size, simple_decode, simple_encode,
};

pub(super) const ENCODE: i32 = 0;
pub(super) const DECODE: i32 = 1;
const ENCODE_NDR64: i32 = 2;
const INVALID_BUFFER: i32 = 1784;
const IN_PROGRESS: i32 = 1791;
const INVALID_ACTION: i32 = 1827;
const WRONG_ES_VERSION: i32 = 1828;
const WRONG_STUB_VERSION: i32 = 1829;
const INVALID_BOUND: i32 = 1734;
const INCREMENTAL: u8 = 0;
const FIXED: u8 = 1;
const DYNAMIC: u8 = 2;

#[derive(Clone, Copy)]
#[repr(C)]
pub(super) struct Message {
    stub: [u8; 400],
    operation: i32,
    pad0: u32,
    user: usize,
    version: u8,
    style: u8,
    flags: u8,
    reserved: u8,
    pad1: u32,
    alloc: usize,
    write: usize,
    read: usize,
    buffer: usize,
    size: u32,
    pad2: u32,
    dynamic: usize,
    encoded: usize,
    interface: [u8; 20],
    proc_number: u32,
    alien_data_rep: u32,
    incremental_size: u32,
    byte_count: u32,
    pad3: u32,
}

const _: () = {
    assert!(size_of::<Message>() == 520);
    assert!(std::mem::offset_of!(Message, version) == 416);
    assert!(std::mem::offset_of!(Message, buffer) == 448);
    assert!(std::mem::offset_of!(Message, encoded) == 472);
};

type MesResult<T> = Result<T, i32>;
type Setup = MesResult<Message>;

// An accessible page may hold more than one allocation. At a guest heap
// block's start also enforce the allocator's length. Other callers (static
// data, stacks, custom allocators) still require the normal access check.
unsafe fn check_capacity(address: usize, bytes: usize) -> MesResult<()> {
    if crate::heap::size(address as *mut _).is_some_and(|n| n < bytes) {
        return Err(INVALID_BUFFER);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IncrementalInput {
    Ready,
    Requested,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcedureState {
    None,
    Pending,
    Complete,
}

// The handle is public. Never use its mutable fields as authority for a
// callback target, buffer bound or intermediate allocation to release.
#[derive(Clone, Copy)]
struct Stream {
    message: Message,
    release: usize,
    procedure: ProcedureState,
    input: IncrementalInput,
}

impl Stream {
    fn new(message: Message) -> Self {
        Self {
            message,
            release: 0,
            procedure: ProcedureState::None,
            input: IncrementalInput::Ready,
        }
    }
}

struct Handle {
    public: Box<Message>,
    stream: Stream,
    busy: bool,
}

static HANDLES: LazyLock<Mutex<HashMap<usize, Handle>>> = LazyLock::new(Default::default);

// Reserve the handle, then drop the registry lock before any guest call.
// Only commit the cursor and cumulative size after the whole record succeeds.
fn with_handle<T>(handle: usize, action: i32, f: impl FnOnce(&mut Stream) -> MesResult<T>) -> MesResult<T> {
    with_operation(handle, Some(action), f)
}

// A procedure uses the operation selected by the handle creator. Read
// that selection under the reservation, never from the mutable public copy.
fn with_operation<T>(
    handle: usize,
    action: Option<i32>,
    f: impl FnOnce(&mut Stream) -> MesResult<T>,
) -> MesResult<T> {
    let mut stream = {
        let mut handles = crate::thread::defer_lock(&HANDLES);
        let entry = handles.get_mut(&handle).ok_or(INVALID_ARG)?;
        if entry.busy {
            return Err(IN_PROGRESS);
        }
        match entry.stream.message.operation {
            ENCODE_NDR64 => return Err(UNSUPPORTED),
            op if action.is_some_and(|requested| op != requested) => return Err(INVALID_ACTION),
            _ => (),
        }
        entry.busy = true;
        entry.stream
    };
    let result = f(&mut stream);
    let mut handles = crate::thread::defer_lock(&HANDLES);
    let entry = handles.get_mut(&handle).ok_or(INVALID_ARG)?;
    entry.busy = false;
    if result.is_ok() {
        if stream.input == IncrementalInput::Requested {
            stream.input = IncrementalInput::Ready;
        }
        entry.stream = stream;
        *entry.public = stream.message;
    } else if stream.input == IncrementalInput::Requested {
        // A Read callback may have released its previous buffer. Do not
        // roll back to that address or assume we can rewind external I/O.
        // A handle reset can provide fresh input. Free2 still works.
        entry.stream.input = IncrementalInput::Failed;
        entry.stream.message.buffer = 0;
        entry.stream.message.size = 0;
        *entry.public = entry.stream.message;
    }
    result
}

fn initialize(operation: i32, style: u8) -> Setup {
    if !matches!(operation, ENCODE | DECODE | ENCODE_NDR64) {
        return Err(INVALID_ARG);
    }
    // All fields are integer values or byte arrays. Every reset also
    // clears old stream positions and callback pointers.
    let mut message: Message = unsafe { std::mem::zeroed() };
    message.stub[56] = 1; // IsClient, including while decoding
    message.operation = operation;
    message.version = 1;
    message.style = style;
    Ok(message)
}

pub(super) fn fixed(operation: i32, buffer: usize, size: u32, encoded: usize) -> Setup {
    if buffer == 0 {
        return Err(INVALID_ARG);
    }
    let mask = if operation == ENCODE_NDR64 { 15 } else { 7 };
    if buffer & mask != 0 || (size as usize) & mask != 0 {
        return Err(INVALID_BUFFER);
    }
    if size == 0 || (operation != DECODE && encoded == 0) || buffer.checked_add(size as usize).is_none() {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, FIXED)?;
    message.buffer = buffer;
    message.size = size;
    message.encoded = encoded;
    Ok(message)
}

pub(super) fn dynamic(operation: i32, slot: usize, size: u32, encoded: usize) -> Setup {
    if slot == 0 || (operation != DECODE && encoded == 0) {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, DYNAMIC)?;
    message.dynamic = slot;
    message.size = size;
    message.encoded = encoded;
    Ok(message)
}

pub(super) fn incremental(operation: i32, user: usize, alloc: usize, write: usize, read: usize) -> Setup {
    if (operation == DECODE && read == 0) || (operation != DECODE && (alloc == 0 || write == 0)) {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, INCREMENTAL)?;
    message.user = user;
    message.alloc = alloc;
    message.write = write;
    message.read = read;
    Ok(message)
}

pub(super) unsafe fn create(setup: Setup, out: *mut usize) -> i32 {
    if !super::writable_slot(out) {
        return INVALID_ARG;
    }
    out.write_unaligned(0);
    let mut message = match setup {
        Ok(message) => Box::new(message),
        Err(e) => return e,
    };
    let handle = (&mut *message as *mut Message) as usize;
    let mut handles = crate::thread::defer_lock(&HANDLES);
    if handles.try_reserve(1).is_err() {
        return OUT_OF_MEMORY;
    }
    handles.insert(
        handle,
        Handle {
            stream: Stream::new(*message),
            public: message,
            busy: false,
        },
    );
    out.write_unaligned(handle);
    OK
}

fn replace(handle: usize, setup: impl FnOnce(Message) -> Setup) -> i32 {
    let mut handles = crate::thread::defer_lock(&HANDLES);
    let Some(entry) = handles.get_mut(&handle) else {
        return INVALID_ARG;
    };
    if entry.busy {
        return IN_PROGRESS;
    }
    match setup(entry.stream.message) {
        Ok(message) => {
            *entry.public = message;
            entry.stream = Stream::new(message);
            OK
        }
        Err(e) => e,
    }
}

pub(super) fn reset(handle: usize, setup: Setup) -> i32 {
    replace(handle, |_| setup)
}

pub(super) fn reset_incremental(
    handle: usize,
    operation: i32,
    user: usize,
    alloc: usize,
    write: usize,
    read: usize,
) -> i32 {
    // Microsoft Learn, Incremental Serialization. A null argument keeps
    // the corresponding state or callback previously installed on the handle.
    replace(handle, |old| {
        let retain = |arg, previous| if arg == 0 { previous } else { arg };
        incremental(
            operation,
            retain(user, old.user),
            retain(alloc, old.alloc),
            retain(write, old.write),
            retain(read, old.read),
        )
    })
}

pub(super) fn free(handle: usize) -> i32 {
    if handle == 0 {
        return OK;
    }
    let mut handles = crate::thread::defer_lock(&HANDLES);
    if handles.get(&handle).is_some_and(|entry| entry.busy) {
        return IN_PROGRESS;
    }
    if handles.remove(&handle).is_some() {
        OK
    } else {
        INVALID_ARG
    }
}

#[cfg(test)]
mod tests;
