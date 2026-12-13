//! Local MIDL serialization buffers. Callback ABI and incremental I/O
//! adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_es.c and include/midles.h,
//! Copyright 2007 Robert Shearman for CodeWeavers, LGPL-2.1-or-later.
//! Cumulative sizes and dynamic buffer replacement follow Microsoft Learn,
//! MesEncodeFixedBufferHandleCreate and MesEncodeDynBufferHandleCreate.

use super::super::{guest_callback, ndr::convert::NDR32, ss};
use super::*;
use std::ptr;

fn overlaps(a: usize, len: usize, b: usize, n: usize) -> bool {
    a < b.saturating_add(n) && b < a.saturating_add(len)
}

// MIDL_ES_ALLOC and MIDL_ES_READ both receive State, char ** and UINT *.
// A short response is an allocation/read failure in Wine's es_data_*.
unsafe fn request(callback: usize, state: usize, count: u32) -> MesResult<(usize, u32)> {
    if !guest_callback(callback) {
        return Err(BAD);
    }
    let mut address = 0usize;
    let mut supplied = count;
    crate::call_guest8(
        callback,
        state as u64,
        (&mut address as *mut usize) as u64,
        (&mut supplied as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    );
    if address == 0 || supplied < count {
        return Err(OUT_OF_MEMORY);
    }
    if address & 7 != 0 || address.checked_add(supplied as usize).is_none() {
        return Err(INVALID_BUFFER);
    }
    Ok((address, supplied))
}

impl Stream {
    unsafe fn request_input(&mut self, count: u32) -> MesResult<()> {
        if self.input == IncrementalInput::Failed {
            return Err(INVALID_BUFFER);
        }
        let msg = &mut self.message;
        self.input = IncrementalInput::Requested;
        (msg.buffer, msg.size) = request(msg.read, msg.user, count)?;
        Ok(())
    }

    // Preserve any surplus returned by Read until the next request.
    // Snapshot the record before a guest allocator can release its input.
    pub(super) unsafe fn take(&mut self, words: &mut [u64]) -> MesResult<()> {
        let msg = &mut self.message;
        let len = u32::try_from(std::mem::size_of_val(words)).map_err(|_| INVALID_BOUND)?;
        let next = msg.byte_count.checked_add(len).ok_or(INVALID_BOUND)?;
        if msg.style == DYNAMIC && msg.byte_count == 0 {
            msg.buffer = read(msg.dynamic, 0)?;
            if msg.buffer == 0
                || msg.buffer & 7 != 0
                || msg.size & 7 != 0
                || msg.buffer.checked_add(msg.size as usize).is_none()
            {
                return Err(INVALID_BUFFER);
            }
        }
        if msg.style != INCREMENTAL && msg.size < len {
            return Err(BAD);
        }
        let mut copied = 0;
        while copied < len {
            if self.message.size == 0 {
                self.request_input(len - copied)?;
            }
            let msg = &mut self.message;
            let n = msg.size.min(len - copied);
            if msg.byte_count == 0 || msg.style == INCREMENTAL {
                check_capacity(msg.buffer, msg.size as usize)?;
            }
            access(msg.buffer, n as usize, false)?;
            ptr::copy(
                msg.buffer as *const u8,
                words.as_mut_ptr().cast::<u8>().add(copied as usize),
                n as usize,
            );
            msg.buffer += n as usize;
            msg.size -= n;
            copied += n;
        }
        self.message.byte_count = next;
        Ok(())
    }

    unsafe fn check_dynamic_slots(&self) -> MesResult<()> {
        let msg = &self.message;
        access(msg.dynamic, 8, true)?;
        access(msg.encoded, 4, true)?;
        if overlaps(msg.dynamic, 8, msg.encoded, 4) {
            return Err(INVALID_BUFFER);
        }
        if msg.byte_count != 0 {
            // The pointer returned by an earlier encoding must not have
            // been replaced or released while appending to the stream.
            if read::<usize>(msg.dynamic, 0)? != msg.buffer {
                return Err(INVALID_BUFFER);
            }
            ss::check_block(self.release, msg.buffer, msg.byte_count as usize)?;
            check_capacity(msg.buffer, msg.byte_count as usize)?;
            access(msg.buffer, msg.byte_count as usize, false)?;
        }
        Ok(())
    }

    unsafe fn append_dynamic(&mut self, callbacks: [usize; 2], words: &[u64], total: u32) -> MesResult<()> {
        // Capture the concrete deallocator. Client hooks may change
        // between records, even when both stubs name NdrRpcSmClientFree.
        let [alloc, free] = ss::storage_callbacks(callbacks[0], callbacks[1])?;
        let bytes = total as usize;
        if bytes > LIMIT {
            return Err(INVALID_BOUND);
        }
        self.check_dynamic_slots()?;
        let dst = ss::alloc_callback(alloc, bytes)?;
        if dst == 0 {
            return Err(OUT_OF_MEMORY);
        }
        let msg = &self.message;
        let old = msg.byte_count as usize;
        // Reject forged allocator results without freeing a caller's slot
        // or an existing allocation. Each allocation must be distinct.
        if (old != 0 && overlaps(dst, bytes, msg.buffer, old))
            || overlaps(dst, bytes, msg.dynamic, 8)
            || overlaps(dst, bytes, msg.encoded, 4)
        {
            return Err(INVALID_BUFFER);
        }
        ss::check_block(free, dst, bytes)?;
        check_capacity(dst, bytes)?;
        access(dst, bytes, true)?;
        // Allocation can run guest code. Recheck the caller's slots and
        // the prior allocation before copying or releasing anything.
        let ready = if dst & 7 == 0 {
            self.check_dynamic_slots()
        } else {
            Err(INVALID_BUFFER)
        };
        if let Err(error) = ready {
            ss::free_callback(free, dst)?;
            return Err(error);
        }
        if old != 0 {
            ptr::copy_nonoverlapping(msg.buffer as *const u8, dst as *mut u8, old);
        }
        ptr::copy(words.as_ptr().cast::<u8>(), (dst + old) as *mut u8, bytes - old);
        set(msg.dynamic, 0, dst);
        set(msg.encoded, 0, total);
        // No registry guard crosses either callback. The current buffer
        // belongs to the caller even after reset or MesHandleFree.
        if old != 0 {
            if let Err(error) = ss::free_callback(self.release, msg.buffer) {
                // A native allocator can reject a stale block. Restore
                // the caller's outputs before discarding the new one.
                access(msg.dynamic, 8, true)?;
                access(msg.encoded, 4, true)?;
                set(msg.dynamic, 0, msg.buffer);
                set(msg.encoded, 0, msg.byte_count);
                ss::free_callback(free, dst)?;
                return Err(error);
            }
        }
        self.release = free;
        self.message.buffer = dst;
        self.message.size = total;
        Ok(())
    }

    pub(super) unsafe fn put(&mut self, callbacks: [usize; 2], words: &[u64]) -> MesResult<()> {
        let msg = &mut self.message;
        let len = u32::try_from(std::mem::size_of_val(words)).map_err(|_| INVALID_BOUND)?;
        let total = msg.byte_count.checked_add(len).ok_or(INVALID_BOUND)?;
        match msg.style {
            FIXED => {
                if len > msg.size || overlaps(msg.buffer, msg.size as usize, msg.encoded, 4) {
                    return Err(INVALID_BUFFER);
                }
                access(msg.encoded, 4, true)?;
                if msg.byte_count == 0 {
                    check_capacity(msg.buffer, msg.size as usize)?;
                }
                access(msg.buffer, len as usize, true)?;
                ptr::copy(words.as_ptr().cast::<u8>(), msg.buffer as *mut u8, len as usize);
                set(msg.encoded, 0, total);
                msg.buffer += len as usize;
                msg.size -= len;
            }
            DYNAMIC => self.append_dynamic(callbacks, words, total)?,
            INCREMENTAL => {
                if !guest_callback(msg.write) {
                    return Err(BAD);
                }
                let (address, _) = request(msg.alloc, msg.user, len)?;
                if !guest_callback(msg.write) {
                    return Err(BAD);
                }
                check_capacity(address, len as usize)?;
                access(address, len as usize, true)?;
                ptr::copy(words.as_ptr().cast::<u8>(), address as *mut u8, len as usize);
                crate::call_guest8(msg.write, msg.user as u64, address as u64, len as u64, 0, 0, 0, 0, 0);
            }
            _ => return Err(UNSUPPORTED),
        }
        self.message.byte_count = total;
        Ok(())
    }
}

impl Stream {
    // Wine ndr_es.c, mes_proc_header_unmarshal. Procedure records carry
    // a transfer syntax and interface, unlike type serialization.
    pub(super) unsafe fn peek_procedure(&mut self) -> MesResult<i32> {
        if self.message.operation == ENCODE {
            return Ok(if self.procedure == ProcedureState::Complete { OK } else { INVALID_ACTION });
        }
        if self.procedure == ProcedureState::Pending {
            return Ok(OK);
        }
        if self.procedure == ProcedureState::None && self.message.byte_count != 0 {
            return Ok(INVALID_ACTION); // already decoding type records
        }
        // Keep a callback's first response even when the caller inquires
        // about a type stream by mistake. The type decoder still needs it.
        if self.message.style == INCREMENTAL && self.message.size == 0 {
            self.request_input(8)?;
        }
        let start = *self;
        let mut header = [0u64; 7];
        self.take(&mut header[..1])?;
        match header[0].to_le_bytes() {
            [1, _, 8, 0, ..] => {
                *self = start;
                return Ok(INVALID_ACTION);
            }
            [1, 1, ..] => (),
            _ => {
                *self = start;
                return Ok(WRONG_ES_VERSION);
            }
        }
        self.take(&mut header[1..])?;
        let bytes = header.as_ptr().cast::<u8>();
        if bytes.add(4).cast::<[u8; 20]>().read_unaligned() != NDR32 {
            return Err(1730); // RPC_S_UNSUPPORTED_TRANS_SYN
        }
        let count = bytes.add(52).cast::<u32>().read_unaligned();
        if count.checked_add(56).is_none() || (self.message.style != INCREMENTAL && count > self.message.size) {
            return Err(INVALID_BUFFER);
        }
        self.message.interface = bytes.add(24).cast::<[u8; 20]>().read_unaligned();
        self.message.proc_number = bytes.add(44).cast::<u32>().read_unaligned();
        // For procedure encodings ByteCount is the advertised body
        // length, not the number of header bytes consumed by the peek.
        self.message.byte_count = count;
        self.message.alien_data_rep = bytes.add(48).cast::<u32>().read_unaligned();
        self.procedure = ProcedureState::Pending;
        Ok(OK)
    }
}

pub(in super::super) unsafe fn procedure_id(handle: usize, interface: usize, procedure: usize) -> i32 {
    let valid = || {
        access(interface, 20, true).is_ok()
            && access(procedure, 4, true).is_ok()
            && !overlaps(interface, 20, procedure, 4)
    };
    if !valid() {
        return INVALID_ARG;
    }
    // Encoders report the last successful procedure. Decoders pre-read
    // the next header only once, even across repeated identity queries.
    match with_operation(handle, None, |stream| {
        let status = stream.peek_procedure()?;
        if status == OK {
            if !valid() {
                return Err(INVALID_ARG);
            }
            set(interface, 0, stream.message.interface);
            set(procedure, 0, stream.message.proc_number);
        }
        Ok(status)
    }) {
        Err(BAD) => INVALID_BUFFER,
        Err(code) | Ok(code) => code,
    }
}
