//! MIDL encoding services handle lifecycle. Adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_es.c and include/midles.h. Copyright 2007 Robert Shearman
//! for CodeWeavers. LGPL-2.1-or-later.
//!
//! The handle is an actual MIDL_ES_MESSAGE, including the MIDL_STUB_MESSAGE
//! prefix. Its buffers, callbacks and encoded-size output belong to the caller.
//! Constructors and resets do not perform any encoding or invoke callbacks.

use super::{INVALID_ARG, OK, OUT_OF_MEMORY};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub(super) const ENCODE: i32 = 0;
pub(super) const DECODE: i32 = 1;
const ENCODE_NDR64: i32 = 2;
const INVALID_BUFFER: i32 = 1784;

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

type Setup = Result<Message, i32>;
static HANDLES: LazyLock<Mutex<HashMap<usize, Box<Message>>>> = LazyLock::new(Default::default);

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
    if buffer & 7 != 0 {
        return Err(INVALID_BUFFER);
    }
    if size == 0 || (operation != DECODE && encoded == 0) || buffer.checked_add(size as usize).is_none() {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, 1)?;
    message.buffer = buffer;
    message.size = size;
    message.encoded = encoded;
    Ok(message)
}

pub(super) fn dynamic(operation: i32, slot: usize, size: u32, encoded: usize) -> Setup {
    if slot == 0 || encoded == 0 {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, 2)?;
    message.dynamic = slot;
    message.size = size;
    message.encoded = encoded;
    Ok(message)
}

pub(super) fn incremental(operation: i32, user: usize, alloc: usize, write: usize, read: usize) -> Setup {
    if (operation == DECODE && read == 0) || (operation != DECODE && (alloc == 0 || write == 0)) {
        return Err(INVALID_ARG);
    }
    let mut message = initialize(operation, 0)?;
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
    handles.insert(handle, message);
    out.write_unaligned(handle);
    OK
}

pub(super) fn reset(handle: usize, setup: Setup) -> i32 {
    let mut handles = crate::thread::defer_lock(&HANDLES);
    let Some(slot) = handles.get_mut(&handle) else {
        return INVALID_ARG;
    };
    match setup {
        Ok(message) => {
            **slot = message;
            OK
        }
        Err(e) => e,
    }
}

pub(super) fn free(handle: usize) -> i32 {
    if handle == 0 || crate::thread::defer_lock(&HANDLES).remove(&handle).is_some() {
        OK
    } else {
        INVALID_ARG
    }
}
