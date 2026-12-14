//! Verified guest-local Windows 10 x64 `rpcrt4.dll` NDR pipe runtime exports
//! replacing Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Retail Win64 static evidence
//! Verified read-only against retail Windows 10 x64 `rpcrt4.dll` (SHA-256
//! `159a1b38ef60eaf292240b91d2ffe9787dd8e62d78c4e5de46021613680db004`) paired
//! with its matching CodeView `S_PUB32` PDB (`rpcrt4.pdb`, GUID/age
//! `441BD359451B82AFBF0374F5081345E31`) and Windows SDK / Wine 12 `rpcndr.h` /
//! `rpcdcep.h` / `ndrtypes.h`:
//!
//! - `NdrGetPartialBuffer` (RVA `0x16cd0`,
//!   `?NdrGetPartialBuffer@@YAXPEAU_MIDL_STUB_MESSAGE@@@Z`):
//!   Clears `RPC_BUFFER_COMPLETE` (`0x1000`), sets `RPC_BUFFER_PARTIAL` (`0x2000`),
//!   rounds `pStubMsg->BufferLength` (`+0x28`) up to 4 bytes (overflow ->
//!   `RPC_S_INVALID_BOUND` `0x6c6`, sign bit -> `ERROR_OUTOFMEMORY` `14`),
//!   reallocates the pipe buffer, sets `pStubMsg->Buffer = pRpcMsg->Buffer +
//!   pPipeDesc->PartialBufferSize` (`+0x2c`), and restores any saved
//!   `PartialElem[0..PartialElemSize]` (`+0x30`, `+0x38`) immediately before
//!   `pStubMsg->Buffer`.
//! - `NdrGetPipeBuffer` (RVA `0xac9d0`,
//!   `?NdrGetPipeBuffer@@YAPEAEPEAU_MIDL_STUB_MESSAGE@@KPEAX@Z`):
//!   Sets `RPC_FLAGS_VALID_BIT` (`0x8000`) on `pRpcMsg->ProcNum` (`+0x1c`),
//!   clears `RPC_BUFFER_COMPLETE`, sets `RPC_BUFFER_PARTIAL` on `pRpcMsg->RpcFlags`
//!   (`+0x48`), and delegates to `NdrGetBuffer`.
//! - `NdrIsAppDoneWithPipes` (RVA `0xaba28`,
//!   `?NdrIsAppDoneWithPipes@@YAXPEAU_NDR_PIPE_DESC@@@Z`):
//!   Re-raises `pPipeDesc->PipeException` (`+0x18`) if non-zero; verifies
//!   `CurrentPipe == -1` (`+0x08`) and every `NDR_PIPE_MESSAGE::PipeStatus`
//!   (`+0x04`) equals `NDR_PIPE_PROCESSED` (`3`), otherwise raises
//!   `RPC_X_PIPE_DISCIPLINE_ERROR` (`0x77d`).
//! - `NdrMarkNextActivePipe` (RVA `0xa9680`,
//!   `?NdrMarkNextActivePipe@@YAXPEAU_NDR_PIPE_DESC@@@Z`):
//!   Transitions active pipe state (`NDR_IN_PIPE = 1`, `NDR_OUT_PIPE = 2`,
//!   `NDR_PIPE_PROCESSED = 3`), resets server dispatch buffer after
//!   `NDR_LAST_IN_PIPE` (`0x04`), initializes the next pipe via
//!   `NDR_PIPE_HELPER::InitPipeStateWithType` (vtable `+0x30`), and allocates
//!   the server's initial 64-byte output pipe buffer via `NdrGetPipeBuffer`.
//! - `NdrPipePull` (RVA `0xca680`, `?NdrPipePull@@YAXPEADPEAXKPEAK@Z`):
//!   Verifies `NDR_PIPE_MESSAGE` signature `0x5667`, active order (`0x727`),
//!   closed-pipe reuse (`RPC_X_PIPE_EMPTY` `0x77e`), non-zero `esize` (`87`),
//!   drives `NdrReadPipeElements` / `NdrpReadPipeElementsFromBuffer` (including
//!   partial-element split reassembly states `0..=4`), enforces MIDL `>= 0x60001`
//!   server completion check (`0x6f7`), and advances via `NdrMarkNextActivePipe`.
//! - `NdrPipePush` (RVA `0xca7c0`, `?NdrPipePush@@YAXPEADPEAXK@Z`):
//!   Verifies pipe state/order/closed status (`RPC_X_PIPE_CLOSED` `0x77c`),
//!   guards against reentrant pushes (`Flags & 0x20`), sizes chunk header +
//!   elements + tail via `NDR_PIPE_HELPER`, acquires partial buffer via
//!   `NdrGetPartialBuffer`, marshals chunk counter and elements (block-copy or
//!   `MarshallType`), sends partial/final chunks, and advances on `ecount == 0`.
//! - `NdrPipeSendReceive` (RVA `0xca9f4`,
//!   `?NdrPipeSendReceive@@YAXPEAU_MIDL_STUB_MESSAGE@@PEAU_NDR_PIPE_DESC@@@Z`):
//!   Pushes all `[in]` pipes via client `alloc`/`pull` callbacks, executes the
//!   authentic local `ncalrpc` RPC exchange through `transport::exchange`, pulls
//!   all `[out]` pipes via client `alloc`/`push` callbacks (including trailing
//!   0-count EOF notification), and completes trailing non-pipe `[out]` receive.
//! - `NdrPipesInitialize` (RVA `0xa761c`,
//!   `?NdrPipesInitialize@@YAXPEAU_MIDL_STUB_MESSAGE@@PEAVNDR_PIPE_HELPER@@PEAU_NDR_ALLOCA_CONTEXT@@@Z`):
//!   Zeroes `NDR_PIPE_DESC[0..0xb0]`, binds `pPipeHelper` (`+0xb0`),
//!   `pAllocContext` (`+0xb8`), and `pStubMsg->pContext->pPipeDesc` (`+0xc8`),
//!   enumerates pipe parameters (rejecting `InPipes > 1 || OutPipes > 1` with
//!   `RPC_S_CANNOT_SUPPORT` `0x6e4`), allocates the 32-byte `NDR_PIPE_MESSAGE`
//!   table (`PipeVersion = 0x3031`) and server `GENERIC_PIPE_TYPE` objects from
//!   `NDR_ALLOCA_CONTEXT`, wires `NdrPipePull`/`NdrPipePush`/`NdrPipeAlloc` (or
//!   async wrappers when `pAsyncMsg != NULL`), and snapshots `DispatchBuffer`.
//!
//! # Intentionally withheld
//! - `NdrPipesDone`: absent from retail Windows 10 x64 `rpcrt4.dll` exports,
//!   `rpcrt4.pdb` public symbols, and Windows SDK headers (`NDR_ALLOCA_CONTEXT`
//!   arena teardown superseded it). Withheld rather than guessed.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::binding;
use super::calls;
use super::ndr::{
    self, message, read,
    stub::{self, access, set},
};
use super::transport::{self, Message};
use super::{
    accessible, builtin_thunk, guest_callback, I_RpcBCacheAllocate, I_RpcBCacheFree, BAD_STUB_DATA,
    CANNOT_SUPPORT, INVALID_ARG, INVALID_BINDING, OK, OUT_OF_MEMORY,
};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ptr;
use std::sync::{Arc, LazyLock, Mutex};

type Result<T> = std::result::Result<T, i32>;

// ---------------------------------------------------------------------------
// Documented RPC / Win32 status & exception codes (verified from retail RVA)
// ---------------------------------------------------------------------------

const ERROR_IO_PENDING: i32 = 997; // 0x3e5
const RPC_S_INVALID_BOUND: i32 = 1734; // 0x6c6
const RPC_S_INTERNAL_ERROR: i32 = 1766; // 0x6e6
const RPC_X_INVALID_BUFFER: i32 = 1784; // 0x6f8
const RPC_X_INVALID_PIPE_OBJECT: i32 = 1830; // 0x726
const RPC_X_WRONG_PIPE_ORDER: i32 = 1831; // 0x727
const RPC_S_SEND_INCOMPLETE: i32 = 1913; // 0x779
const RPC_X_PIPE_CLOSED: i32 = 1916; // 0x77c
const RPC_X_PIPE_DISCIPLINE_ERROR: i32 = 1917; // 0x77d
const RPC_X_PIPE_EMPTY: i32 = 1918; // 0x77e

// ---------------------------------------------------------------------------
// Win64 RPC_MESSAGE / MIDL_STUB_MESSAGE / NDR_PIPE_DESC / NDR_PIPE_MESSAGE
// exact offsets (verified against rpcndr.h, rpcdcep.h & retail rpcrt4.dll)
// ---------------------------------------------------------------------------

const RPC_MSG_SIZE: usize = 0x50;
const RPC_MSG_HANDLE: usize = 0x00;
const RPC_MSG_DATA_REP: usize = 0x08;
const RPC_MSG_BUFFER: usize = 0x10;
const RPC_MSG_BUFFER_LEN: usize = 0x18;
const RPC_MSG_PROC_NUM: usize = 0x1c;
const RPC_MSG_TOKEN: usize = 0x30;
const RPC_MSG_FLAGS: usize = 0x48;

const RPC_FLAGS_VALID_BIT: u32 = 0x8000;
const RPC_BUFFER_COMPLETE: u32 = 0x1000;
const RPC_BUFFER_PARTIAL: u32 = 0x2000;
const RPC_BUFFER_EXTRA: u32 = 0x4000;
const NDR_LOCAL_DATA_REP: u32 = 0x10;

const STUB_MSG_MIN_SIZE: usize = 0x168;
const STUB_RPC_MSG: usize = 0x00;
const STUB_BUFFER: usize = 0x08;
const STUB_BUFFER_START: usize = 0x10;
const STUB_BUFFER_END: usize = 0x18;
const STUB_BUFFER_LENGTH: usize = 0x28;
const STUB_IS_CLIENT: usize = 0x38;
const STUB_SAVED_HANDLE: usize = 0xa0;
const STUB_STUB_DESC: usize = 0xa8;
const STUB_BITFIELDS: usize = 0xc0;
const STUB_ASYNC_MSG: usize = 0x120;
const STUB_CONTEXT: usize = 0x160;

const STUB_FLAG_BUFFER_VALID: u32 = 1 << 9;
const STUB_DESC_MIDL_VERSION: usize = 0x4c;
const ASYNC_MSG_FLAGS: usize = 0x10;
const ASYNC_FLAG_ERROR: u16 = 0x0008;

const PROC_CTX_PIPE_DESC: usize = 0xc8;
const PROC_CTX_MIN_SIZE: usize = PROC_CTX_PIPE_DESC + 8;

const PIPE_DESC_SIZE: usize = 0xc0;
const PIPE_DESC_ZERO_LEN: usize = 0xb0;
const PD_PIPE_MSG: usize = 0x00;
const PD_CURRENT_PIPE: usize = 0x08;
const PD_PREV_PIPE: usize = 0x0a;
const PD_IN_PIPES: usize = 0x0c;
const PD_OUT_PIPES: usize = 0x0e;
const PD_TOTAL_PIPES: usize = 0x10;
const PD_PIPE_VERSION: usize = 0x12;
const PD_FLAGS: usize = 0x14;
const PD_PIPE_EXCEPTION: usize = 0x18;
const PD_DISPATCH_BUF: usize = 0x20;
const PD_DISPATCH_LEN: usize = 0x28;
const PD_PARTIAL_BUF_SIZE: usize = 0x2c;
const PD_PARTIAL_ELEM: usize = 0x30;
const PD_PARTIAL_ELEM_SIZE: usize = 0x38;
const PD_LAST_PARTIAL_BUF: usize = 0x40;
const PD_LAST_PARTIAL_SIZE: usize = 0x48;
// Embedded NDR_PIPE_STATE RuntimeState at +0x50..+0xa0
const PD_STATE_CURRENT: usize = 0x50;
const PD_STATE_ORIG_ELEMS: usize = 0x58;
const PD_STATE_ELEMS_IN_CHUNK: usize = 0x5c;
const PD_STATE_ELEM_ALIGN: usize = 0x60;
const PD_STATE_ELEM_WIRE_SIZE: usize = 0x64;
const PD_STATE_ELEM_MEM_SIZE: usize = 0x68;
const PD_STATE_PARTIAL_BUF_SIZE: usize = 0x6c;
const PD_STATE_PARTIAL_BUF: usize = 0x70;
const PD_STATE_PARTIAL_OFFSET: usize = 0x78;
const PD_STATE_PARTIAL_ALIGN: usize = 0x7c;
const PD_STATE_END_OF_PIPE: usize = 0x80;
const PD_STATE_LOW_LIMIT: usize = 0x84;
const PD_STATE_HIGH_LIMIT: usize = 0x88;
const PD_STATE_BLOCK_COPY: usize = 0x8c;
const PD_STATE_ELEM_PAD: usize = 0x90;
// Tail fields of NDR_PIPE_DESC
const PD_BUFFER_SAVE: usize = 0xa0;
const PD_LENGTH_SAVE: usize = 0xa8;
const PD_PIPE_HELPER: usize = 0xb0;
const PD_ALLOC_CONTEXT: usize = 0xb8;

const NDR_PIPE_VERSION: u16 = 0x3031;
const NDR_PIPE_SIGNATURE: u16 = 0x5667;

// NDR_PIPE_DESC::Flags bits
const PD_FLAG_SERVER_OUT_ALLOCED: u16 = 0x0001;
const PD_FLAG_PARTIAL_RECV_ACTIVE: u16 = 0x0002;
const PD_FLAG_NO_MORE_DATA: u16 = 0x0008;
const PD_FLAG_NO_BUFFER_CALL: u16 = 0x0010;
const PD_FLAG_IN_PUSH: u16 = 0x0020;

// NDR_PIPE_STATE::CurrentState
const STATE_START: u32 = 0;
const STATE_COPY_ELEM: u32 = 1;
const STATE_RETURN_PARTIAL: u32 = 2;
const STATE_READ_PARTIAL: u32 = 3;
const STATE_VERIFY_TAIL: u32 = 4;

// NDR_PIPE_STATE::EndOfPipe flags
const EOP_DONE: u32 = 0x1;
const EOP_PENDING_TAIL: u32 = 0x2;

// NDR_PIPE_MESSAGE (32 bytes)
const PIPE_MSG_SIZE: usize = 0x20;
const PM_SIGNATURE: usize = 0x00;
const PM_PIPE_ID: usize = 0x02;
const PM_PIPE_STATUS: usize = 0x04;
const PM_PIPE_FLAGS: usize = 0x06;
const PM_TYPE_FORMAT: usize = 0x08;
const PM_STUB_MSG: usize = 0x10;
const PM_PIPE_OBJECT: usize = 0x18;

const PIPE_STATUS_NOT_PROCESSED: u16 = 0;
const PIPE_STATUS_IN: u16 = 1;
const PIPE_STATUS_OUT: u16 = 2;
const PIPE_STATUS_PROCESSED: u16 = 3;

const PIPE_FLAG_IN: u16 = 0x0001;
const PIPE_FLAG_OUT: u16 = 0x0002;
const PIPE_FLAG_LAST_IN: u16 = 0x0004;
const PIPE_FLAG_LAST_OUT: u16 = 0x0008;
const PIPE_FLAG_OUT_ALLOCED: u16 = 0x0010;
const PIPE_FLAG_REF: u16 = 0x0020;

// GENERIC_PIPE_TYPE (32 bytes)
const GENERIC_PIPE_SIZE: usize = 0x20;
const GP_PULL: usize = 0x00;
const GP_PUSH: usize = 0x08;
const GP_ALLOC: usize = 0x10;
const GP_STATE: usize = 0x18;

// NDR_ALLOCA_CONTEXT (32 bytes)
const ALLOCA_CTX_SIZE: usize = 0x20;
const ALLOCA_BLOCK_PTR: usize = 0x00;
const ALLOCA_LIST_FLINK: usize = 0x08;
const ALLOCA_BYTES_REM: usize = 0x18;
const ALLOCA_CHUNK_MIN: u32 = 0x1000;

// NDR_PIPE_HELPER vtable slot indices (18 slots, 0x00..=0x88)
const HELPER_VTABLE_SLOTS: usize = 18;
const SLOT_GET_PIPE_DESC: usize = 0;
const SLOT_INIT_PARAM_ENUM: usize = 1;
const SLOT_GOTO_NEXT_PARAM: usize = 2;
const SLOT_GET_PARAM_PIPE_FLAGS: usize = 3;
const SLOT_GET_PARAM_TYPE_FORMAT: usize = 4;
const SLOT_GET_PARAM_ARGUMENT: usize = 5;
const SLOT_INIT_PIPE_STATE_WITH_TYPE: usize = 6;
const SLOT_MARSHALL_TYPE: usize = 7;
const SLOT_UNMARSHALL_TYPE: usize = 8;
const SLOT_BUFFER_SIZE_TYPE: usize = 9;
const SLOT_CONVERT_TYPE: usize = 10;
const SLOT_BUFFER_SIZE_CHUNK_COUNTER: usize = 11;
const SLOT_UNMARSHALL_CHUNK_COUNTER: usize = 12;
const SLOT_MARSHALL_CHUNK_COUNTER: usize = 13;
const SLOT_BUFFER_SIZE_CHUNK_TAIL: usize = 14;
const SLOT_MARSHALL_CHUNK_TAIL: usize = 15;
const SLOT_VERIFY_CHUNK_TAIL: usize = 16;
const SLOT_HAS_CHUNK_TAIL: usize = 17;

const CLIENT_PIPE_CHUNK_HINT: u32 = 0x1388; // 5000 bytes (retail 0xcaaa1 / 0xcb028 / 0xcb1bf)
const MAX_ENUM_PARAMS: usize = 4096;
const MAX_STATE_STEPS: usize = 1 << 20;
const MAX_PIPE_STREAMS: usize = 256;
const MAX_PIPE_SESSIONS: usize = 256;
const MAX_ACTIVE_OPS: usize = 256;
const MAX_STREAM_BYTES: usize = ndr::LIMIT; // 16 MiB per staged stream
const MAX_TOTAL_STAGED_BYTES: usize = 32 << 20; // 32 MiB aggregate staged budget

// ---------------------------------------------------------------------------
// Checked pointer arithmetic, alignment & non-overlapping span helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn check_span(base: usize, len: usize) -> Result<usize> {
    if len == 0 {
        return Ok(base);
    }
    if base == 0 {
        return Err(BAD_STUB_DATA);
    }
    base.checked_add(len).ok_or(BAD_STUB_DATA)
}

fn check_disjoint(spans: &[(usize, usize)]) -> Result<()> {
    for (i, &(a, a_len)) in spans.iter().enumerate() {
        check_span(a, a_len)?;
        for &(b, b_len) in &spans[..i] {
            if ranges_overlap(a, a_len, b, b_len) {
                return Err(BAD_STUB_DATA);
            }
        }
    }
    Ok(())
}

fn check_align_mask(mask: u32) -> Result<u32> {
    if mask <= 15 && (mask & mask.wrapping_add(1)) == 0 {
        Ok(mask)
    } else {
        Err(BAD_STUB_DATA)
    }
}

fn align_up_usize(addr: usize, mask: usize) -> Result<usize> {
    Ok(addr.checked_add(mask).ok_or(BAD_STUB_DATA)? & !mask)
}

fn align_up_u32(val: u32, mask: u32) -> Result<u32> {
    Ok(val.checked_add(mask).ok_or(RPC_S_INVALID_BOUND)? & !mask)
}

fn pipe_msg_at(base: usize, index: i16, total: i16) -> Result<usize> {
    if base == 0 || index < 0 || total <= 0 || index >= total {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let off = (index as usize)
        .checked_mul(PIPE_MSG_SIZE)
        .ok_or(RPC_X_INVALID_PIPE_OBJECT)?;
    let pm = base.checked_add(off).ok_or(RPC_X_INVALID_PIPE_OBJECT)?;
    pm.checked_add(PIPE_MSG_SIZE)
        .ok_or(RPC_X_INVALID_PIPE_OBJECT)?;
    Ok(pm)
}

unsafe fn checked_copy(
    src: usize,
    dst: usize,
    len: usize,
    protected: &[(usize, usize)],
) -> Result<()> {
    if len == 0 {
        return Ok(());
    }
    check_span(src, len)?;
    check_span(dst, len)?;
    if ranges_overlap(src, len, dst, len) {
        return Err(BAD_STUB_DATA);
    }
    for &(p_base, p_len) in protected {
        if ranges_overlap(dst, len, p_base, p_len) {
            return Err(BAD_STUB_DATA);
        }
    }
    access(src, len, false)?;
    access(dst, len, true)?;
    ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, len);
    Ok(())
}

// ---------------------------------------------------------------------------
// Process-local pipe stream staging with strict ownership & aggregate budgets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
struct StreamOwner {
    stub_msg: usize,
    pipe_desc: usize,
    handle: usize,
}

struct PipeStream {
    owner: StreamOwner,
    send_buf: Vec<u8>,
    recv_buf: Option<Vec<u8>>,
    recv_pos: usize,
}

impl PipeStream {
    fn staged_bytes(&self) -> usize {
        self.send_buf.len() + self.recv_buf.as_ref().map_or(0, Vec::len)
    }

    fn matches(&self, owner: StreamOwner) -> bool {
        self.owner.stub_msg == owner.stub_msg
            && self.owner.handle == owner.handle
            && (self.owner.pipe_desc == 0
                || owner.pipe_desc == 0
                || self.owner.pipe_desc == owner.pipe_desc)
    }
}

#[derive(Default)]
struct PipeStreamTable {
    streams: HashMap<usize, PipeStream>,
    total_bytes: usize,
}

impl PipeStreamTable {
    fn remove_entry(&mut self, msg_addr: usize) -> Option<PipeStream> {
        let removed = self.streams.remove(&msg_addr)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.staged_bytes());
        Some(removed)
    }
}

static PIPE_STREAMS: LazyLock<Mutex<PipeStreamTable>> = LazyLock::new(Default::default);

fn check_stream_available_for_stub(msg_addr: usize, stub_msg: usize) -> Result<()> {
    let table = defer_lock(&PIPE_STREAMS);
    if let Some(existing) = table.streams.get(&msg_addr) {
        if existing.owner.stub_msg != stub_msg {
            return Err(INVALID_BINDING);
        }
    }
    Ok(())
}

fn clear_pipe_stream_for_stub(msg_addr: usize, stub_msg: usize) {
    let mut table = defer_lock(&PIPE_STREAMS);
    if table
        .streams
        .get(&msg_addr)
        .is_some_and(|s| s.owner.stub_msg == stub_msg)
    {
        let _ = table.remove_entry(msg_addr);
    }
}

fn cleanup_owned_stream(msg_addr: usize, owner: StreamOwner) {
    let mut table = defer_lock(&PIPE_STREAMS);
    if table
        .streams
        .get(&msg_addr)
        .is_some_and(|s| s.matches(owner))
    {
        let _ = table.remove_entry(msg_addr);
    }
}

fn append_pipe_send(msg_addr: usize, owner: StreamOwner, chunk: &[u8]) -> Result<()> {
    if chunk.len() > MAX_STREAM_BYTES {
        return Err(OUT_OF_MEMORY);
    }
    let mut table = defer_lock(&PIPE_STREAMS);
    if let Some(existing) = table.streams.get(&msg_addr) {
        if !existing.matches(owner) {
            return Err(INVALID_BINDING);
        }
        if existing.recv_buf.is_some() {
            return Err(RPC_X_PIPE_DISCIPLINE_ERROR);
        }
        let stream_total = existing
            .send_buf
            .len()
            .checked_add(chunk.len())
            .ok_or(OUT_OF_MEMORY)?;
        if stream_total > MAX_STREAM_BYTES {
            return Err(OUT_OF_MEMORY);
        }
        let next_total = table
            .total_bytes
            .checked_add(chunk.len())
            .ok_or(OUT_OF_MEMORY)?;
        if next_total > MAX_TOTAL_STAGED_BYTES {
            return Err(OUT_OF_MEMORY);
        }
        let entry = table.streams.get_mut(&msg_addr).ok_or(INVALID_BINDING)?;
        if entry.owner.pipe_desc == 0 && owner.pipe_desc != 0 {
            entry.owner.pipe_desc = owner.pipe_desc;
        }
        entry
            .send_buf
            .try_reserve(chunk.len())
            .map_err(|_| OUT_OF_MEMORY)?;
        entry.send_buf.extend_from_slice(chunk);
        table.total_bytes = next_total;
        return Ok(());
    }

    if table.streams.len() >= MAX_PIPE_STREAMS {
        return Err(OUT_OF_MEMORY);
    }
    let next_total = table
        .total_bytes
        .checked_add(chunk.len())
        .ok_or(OUT_OF_MEMORY)?;
    if next_total > MAX_TOTAL_STAGED_BYTES {
        return Err(OUT_OF_MEMORY);
    }
    table.streams.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    let mut send_buf = Vec::new();
    send_buf
        .try_reserve(chunk.len())
        .map_err(|_| OUT_OF_MEMORY)?;
    send_buf.extend_from_slice(chunk);
    table.streams.insert(
        msg_addr,
        PipeStream {
            owner,
            send_buf,
            recv_buf: None,
            recv_pos: 0,
        },
    );
    table.total_bytes = next_total;
    Ok(())
}

fn take_pipe_send(msg_addr: usize, owner: StreamOwner, tail: &[u8]) -> Result<Vec<u8>> {
    if tail.len() > MAX_STREAM_BYTES {
        cleanup_owned_stream(msg_addr, owner);
        return Err(OUT_OF_MEMORY);
    }
    let mut prefix = {
        let mut table = defer_lock(&PIPE_STREAMS);
        if let Some(existing) = table.streams.get(&msg_addr) {
            if !existing.matches(owner) {
                return Err(INVALID_BINDING);
            }
            if existing.recv_buf.is_some() {
                return Err(RPC_X_PIPE_DISCIPLINE_ERROR);
            }
            table
                .remove_entry(msg_addr)
                .map(|s| s.send_buf)
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    };
    let total = prefix.len().checked_add(tail.len()).ok_or(OUT_OF_MEMORY)?;
    if total > MAX_STREAM_BYTES {
        return Err(OUT_OF_MEMORY);
    }
    prefix
        .try_reserve(tail.len())
        .map_err(|_| OUT_OF_MEMORY)?;
    prefix.extend_from_slice(tail);
    Ok(prefix)
}

fn stage_pipe_reply(msg_addr: usize, owner: StreamOwner, reply: Vec<u8>) -> Result<()> {
    if reply.len() > MAX_STREAM_BYTES {
        return Err(OUT_OF_MEMORY);
    }
    let mut table = defer_lock(&PIPE_STREAMS);
    if let Some(existing) = table.streams.get(&msg_addr) {
        if !existing.matches(owner) {
            return Err(INVALID_BINDING);
        }
        let old_bytes = existing.staged_bytes();
        let next_total = table
            .total_bytes
            .saturating_sub(old_bytes)
            .checked_add(reply.len())
            .ok_or(OUT_OF_MEMORY)?;
        if next_total > MAX_TOTAL_STAGED_BYTES {
            return Err(OUT_OF_MEMORY);
        }
        table.streams.insert(
            msg_addr,
            PipeStream {
                owner,
                send_buf: Vec::new(),
                recv_buf: Some(reply),
                recv_pos: 0,
            },
        );
        table.total_bytes = next_total;
        return Ok(());
    }
    if table.streams.len() >= MAX_PIPE_STREAMS {
        return Err(OUT_OF_MEMORY);
    }
    let next_total = table
        .total_bytes
        .checked_add(reply.len())
        .ok_or(OUT_OF_MEMORY)?;
    if next_total > MAX_TOTAL_STAGED_BYTES {
        return Err(OUT_OF_MEMORY);
    }
    table.streams.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    table.streams.insert(
        msg_addr,
        PipeStream {
            owner,
            send_buf: Vec::new(),
            recv_buf: Some(reply),
            recv_pos: 0,
        },
    );
    table.total_bytes = next_total;
    Ok(())
}

/// Pulls the next slice of a staged reply buffer (`(bytes, complete)`).
fn pull_staged_reply(
    msg_addr: usize,
    owner: StreamOwner,
    requested: u32,
    is_partial: bool,
) -> Option<Result<(Vec<u8>, bool)>> {
    let mut table = defer_lock(&PIPE_STREAMS);
    let stream = table.streams.get_mut(&msg_addr)?;
    if !stream.matches(owner) {
        return Some(Err(INVALID_BINDING));
    }
    let reply = stream.recv_buf.as_ref()?;
    if stream.recv_pos > reply.len() {
        return Some(Err(BAD_STUB_DATA));
    }
    let rem = &reply[stream.recv_pos..];
    let (take, complete) = if is_partial && requested > 0 && (requested as usize) < rem.len() {
        (requested as usize, false)
    } else {
        (rem.len(), true)
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(take).is_err() {
        return Some(Err(OUT_OF_MEMORY));
    }
    out.extend_from_slice(&rem[..take]);
    stream.recv_pos += take;
    if complete {
        let _ = table.remove_entry(msg_addr);
    }
    Some(Ok((out, complete)))
}

// ---------------------------------------------------------------------------
// Host-side operation reentrancy guard (independent of guest-writable flags)
// ---------------------------------------------------------------------------

struct ActiveOp {
    id: u64,
    spans: [(usize, usize); 3],
}

#[derive(Default)]
struct ActiveOpsTable {
    next_id: u64,
    ops: Vec<ActiveOp>,
}

static ACTIVE_OPS: LazyLock<Mutex<ActiveOpsTable>> = LazyLock::new(Default::default);

struct ActiveOpGuard(u64);

impl ActiveOpGuard {
    fn enter(spans: [(usize, usize); 3]) -> Result<Self> {
        let mut table = defer_lock(&ACTIVE_OPS);
        for active in &table.ops {
            for &(a_base, a_len) in &active.spans {
                if a_base == 0 || a_len == 0 {
                    continue;
                }
                for &(b_base, b_len) in &spans {
                    if b_base == 0 || b_len == 0 {
                        continue;
                    }
                    if ranges_overlap(a_base, a_len, b_base, b_len) {
                        return Err(RPC_X_PIPE_DISCIPLINE_ERROR);
                    }
                }
            }
        }
        if table.ops.len() >= MAX_ACTIVE_OPS {
            return Err(OUT_OF_MEMORY);
        }
        table.next_id = table.next_id.wrapping_add(1);
        let id = table.next_id;
        table.ops.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        table.ops.push(ActiveOp { id, spans });
        Ok(Self(id))
    }
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        let mut table = defer_lock(&ACTIVE_OPS);
        if let Some(pos) = table.ops.iter().position(|op| op.id == self.0) {
            table.ops.swap_remove(pos);
        }
    }
}

// ---------------------------------------------------------------------------
// Host-side pipe session registry & callback allowlisting
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct HelperAllowlist {
    helper: usize,
    vtable: usize,
    slots: [usize; HELPER_VTABLE_SLOTS],
}

#[derive(Clone, Copy)]
struct ClientPipeCallbacks {
    pm: usize,
    pipe_obj: usize,
    pull: usize,
    push: usize,
    alloc: usize,
    state: usize,
}

#[derive(Clone)]
struct PipeSession {
    stub_msg: usize,
    msg_addr: usize,
    pipe_desc: usize,
    alloc_ctx: usize,
    pipe_msg_base: usize,
    total_pipes: i16,
    helper: HelperAllowlist,
    client_pipes: Vec<ClientPipeCallbacks>,
    partial_buf: Option<(usize, u32)>,
    buffer_save: Option<(usize, u32)>,
    completed: bool,
}

static PIPE_SESSIONS: LazyLock<Mutex<HashMap<usize, PipeSession>>> =
    LazyLock::new(Default::default);

fn register_pipe_session(session: PipeSession) -> Result<()> {
    let pipe_desc = session.pipe_desc;
    {
        let mut sessions = defer_lock(&PIPE_SESSIONS);
        if sessions.contains_key(&pipe_desc) {
            sessions.insert(pipe_desc, session);
            return Ok(());
        }
        if sessions.len() >= MAX_PIPE_SESSIONS {
            sessions.retain(|_, s| !s.completed);
        }
        if sessions.len() < MAX_PIPE_SESSIONS {
            sessions.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            sessions.insert(pipe_desc, session);
            return Ok(());
        }
    }
    // Outside lock: collect keys whose pipe_desc is no longer accessible.
    let stale: Vec<usize> = {
        let sessions = defer_lock(&PIPE_SESSIONS);
        sessions.keys().copied().collect()
    };
    let dead: Vec<usize> = stale
        .into_iter()
        .filter(|&pd| !accessible(pd, PIPE_DESC_SIZE, true))
        .collect();
    let mut sessions = defer_lock(&PIPE_SESSIONS);
    for pd in dead {
        sessions.remove(&pd);
    }
    if !sessions.contains_key(&pipe_desc) && sessions.len() >= MAX_PIPE_SESSIONS {
        return Err(OUT_OF_MEMORY);
    }
    sessions.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    sessions.insert(pipe_desc, session);
    Ok(())
}

fn unregister_pipe_session(pipe_desc: usize) {
    defer_lock(&PIPE_SESSIONS).remove(&pipe_desc);
}

fn mark_session_completed(pipe_desc: usize) {
    if let Some(session) = defer_lock(&PIPE_SESSIONS).get_mut(&pipe_desc) {
        session.completed = true;
    }
}

fn lookup_pipe_session(pipe_desc: usize, expected_stub: usize) -> Option<PipeSession> {
    let sessions = defer_lock(&PIPE_SESSIONS);
    let session = sessions.get(&pipe_desc)?;
    if expected_stub != 0 && session.stub_msg != expected_stub {
        return None;
    }
    Some(session.clone())
}

fn record_session_partial_buf(pipe_desc: usize, pb: usize, size: u32) {
    if let Some(session) = defer_lock(&PIPE_SESSIONS).get_mut(&pipe_desc) {
        session.partial_buf = Some((pb, size));
    }
}

fn session_matches_partial_buf(pipe_desc: usize, pb: usize, size: u32) -> bool {
    defer_lock(&PIPE_SESSIONS)
        .get(&pipe_desc)
        .is_some_and(|s| s.partial_buf == Some((pb, size)))
}

fn record_session_buffer_save(pipe_desc: usize, save: Option<(usize, u32)>) {
    if let Some(session) = defer_lock(&PIPE_SESSIONS).get_mut(&pipe_desc) {
        session.buffer_save = save;
    }
}

fn is_own_pipe_callback(target: usize) -> bool {
    if target == 0 {
        return false;
    }
    let native_fns = [
        NdrPipePull as *const () as usize,
        NdrPipePush as *const () as usize,
        ndr_pipe_alloc as *const () as usize,
        ndr_async_pipe_pull as *const () as usize,
        ndr_async_pipe_push as *const () as usize,
        ndr_async_pipe_alloc as *const () as usize,
        NdrPipesInitialize as *const () as usize,
        NdrPipeSendReceive as *const () as usize,
        NdrGetPipeBuffer as *const () as usize,
        NdrGetPartialBuffer as *const () as usize,
        NdrMarkNextActivePipe as *const () as usize,
        NdrIsAppDoneWithPipes as *const () as usize,
    ];
    if native_fns.contains(&target) {
        return true;
    }
    const OWN_EXPORTS: &[&str] = &[
        "NdrPipePull",
        "NdrPipePush",
        "NdrPipesInitialize",
        "NdrPipeSendReceive",
        "NdrGetPipeBuffer",
        "NdrGetPartialBuffer",
        "NdrMarkNextActivePipe",
        "NdrIsAppDoneWithPipes",
    ];
    OWN_EXPORTS
        .iter()
        .any(|name| builtin_thunk("rpcrt4.dll", name) == Some(target))
}

fn is_allowed_guest_callback(target: usize) -> bool {
    target != 0 && !is_own_pipe_callback(target) && guest_callback(target)
}

// ---------------------------------------------------------------------------
// Exception raising & RAII guards
// ---------------------------------------------------------------------------

unsafe fn raise_export(entry: usize, name: &'static str, code: i32) {
    crate::unwind::raise_export_exception(entry, "rpcrt4.dll", name, code as u32, &[]);
}

/// Mirrors retail `NdrpRaisePipeException` (`0xa1bf8`): records the first
/// non-`ERROR_IO_PENDING` exception in `pPipeDesc->PipeException` (`+0x18`)
/// and returns that sticky status.
unsafe fn pipe_error(pipe_desc: usize, status: i32) -> i32 {
    if status == ERROR_IO_PENDING || pipe_desc == 0 || !accessible(pipe_desc, PIPE_DESC_SIZE, true)
    {
        return status;
    }
    let existing = read::<i32>(pipe_desc, PD_PIPE_EXCEPTION).unwrap_or(0);
    if existing != 0 {
        existing
    } else {
        set(pipe_desc, PD_PIPE_EXCEPTION, status);
        status
    }
}

unsafe fn mark_async_error(stub_msg: usize) {
    if let Ok(async_msg) = read::<usize>(stub_msg, STUB_ASYNC_MSG) {
        if async_msg != 0 && accessible(async_msg, ASYNC_MSG_FLAGS + 2, true) {
            if let Ok(flags) = read::<u16>(async_msg, ASYNC_MSG_FLAGS) {
                set(async_msg, ASYNC_MSG_FLAGS, flags | ASYNC_FLAG_ERROR);
            }
        }
    }
}

struct InPushGuard(usize);

impl Drop for InPushGuard {
    fn drop(&mut self) {
        unsafe {
            if self.0 != 0 && accessible(self.0, PIPE_DESC_SIZE, true) {
                if let Ok(flags) = read::<u16>(self.0, PD_FLAGS) {
                    set(self.0, PD_FLAGS, flags & !PD_FLAG_IN_PUSH);
                }
            }
        }
    }
}

struct NoBufferCallGuard(usize);

impl Drop for NoBufferCallGuard {
    fn drop(&mut self) {
        unsafe {
            if self.0 != 0 && accessible(self.0, PIPE_DESC_SIZE, true) {
                if let Ok(flags) = read::<u16>(self.0, PD_FLAGS) {
                    set(self.0, PD_FLAGS, flags & !PD_FLAG_NO_BUFFER_CALL);
                }
            }
        }
    }
}

struct PartialRecvActiveGuard {
    pipe_desc: usize,
    armed: bool,
}

impl PartialRecvActiveGuard {
    unsafe fn activate(pipe_desc: usize) -> Result<Self> {
        let flags = read::<u16>(pipe_desc, PD_FLAGS)?;
        set(pipe_desc, PD_FLAGS, flags | PD_FLAG_PARTIAL_RECV_ACTIVE);
        Ok(Self {
            pipe_desc,
            armed: true,
        })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartialRecvActiveGuard {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                if self.pipe_desc != 0 && accessible(self.pipe_desc, PIPE_DESC_SIZE, true) {
                    if let Ok(flags) = read::<u16>(self.pipe_desc, PD_FLAGS) {
                        set(
                            self.pipe_desc,
                            PD_FLAGS,
                            flags & !PD_FLAG_PARTIAL_RECV_ACTIVE,
                        );
                    }
                }
            }
        }
    }
}

struct WirePointerRestoreGuard {
    msg_addr: usize,
    stub_msg: usize,
    saved_rpc_buf: usize,
    saved_rpc_len: u32,
    saved_stub_buf: usize,
    saved_stub_start: usize,
    saved_stub_end: usize,
}

impl Drop for WirePointerRestoreGuard {
    fn drop(&mut self) {
        unsafe {
            if self.msg_addr != 0 && accessible(self.msg_addr, RPC_MSG_SIZE, true) {
                set(self.msg_addr, RPC_MSG_BUFFER, self.saved_rpc_buf);
                set(self.msg_addr, RPC_MSG_BUFFER_LEN, self.saved_rpc_len);
            }
            if self.stub_msg != 0 && accessible(self.stub_msg, STUB_MSG_MIN_SIZE, true) {
                set(self.stub_msg, STUB_BUFFER, self.saved_stub_buf);
                set(self.stub_msg, STUB_BUFFER_START, self.saved_stub_start);
                set(self.stub_msg, STUB_BUFFER_END, self.saved_stub_end);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Guest callback & NDR_PIPE_HELPER vtable dispatch (zero locks held)
// ---------------------------------------------------------------------------

fn resolve_pipe_callback(export_name: Option<&str>, native: usize) -> usize {
    if let Some(name) = export_name {
        if let Some(thunk) = builtin_thunk("rpcrt4.dll", name) {
            return thunk;
        }
    }
    crate::register_native_va(native as u64, native);
    native
}

unsafe fn snapshot_helper_vtable(helper: usize) -> Result<HelperAllowlist> {
    if helper == 0 {
        return Err(BAD_STUB_DATA);
    }
    access(helper, 8, false)?;
    let vtable = read::<usize>(helper, 0)?;
    if vtable == 0 || !accessible(vtable, HELPER_VTABLE_SLOTS * 8, false) {
        return Err(BAD_STUB_DATA);
    }
    let mut slots = [0usize; HELPER_VTABLE_SLOTS];
    for (idx, dst) in slots.iter_mut().enumerate() {
        let target = read::<usize>(vtable, idx * 8)?;
        if target != 0 && !is_allowed_guest_callback(target) {
            return Err(BAD_STUB_DATA);
        }
        *dst = target;
    }
    // Enumeration & descriptor slots are required for NdrPipesInitialize.
    for req in [
        SLOT_GET_PIPE_DESC,
        SLOT_INIT_PARAM_ENUM,
        SLOT_GOTO_NEXT_PARAM,
        SLOT_GET_PARAM_PIPE_FLAGS,
        SLOT_GET_PARAM_TYPE_FORMAT,
        SLOT_GET_PARAM_ARGUMENT,
    ] {
        if slots[req] == 0 {
            return Err(BAD_STUB_DATA);
        }
    }
    Ok(HelperAllowlist {
        helper,
        vtable,
        slots,
    })
}

impl HelperAllowlist {
    unsafe fn verified_slot(&self, slot: usize) -> Result<usize> {
        if slot >= HELPER_VTABLE_SLOTS {
            return Err(BAD_STUB_DATA);
        }
        let target = self.slots[slot];
        if !is_allowed_guest_callback(target) {
            return Err(BAD_STUB_DATA);
        }
        // Reject guest tampering with the helper vptr or vtable entry.
        if read::<usize>(self.helper, 0)? != self.vtable {
            return Err(BAD_STUB_DATA);
        }
        if read::<usize>(self.vtable, slot * 8)? != target {
            return Err(BAD_STUB_DATA);
        }
        Ok(target)
    }

    unsafe fn call0(&self, slot: usize) -> Result<u64> {
        let target = self.verified_slot(slot)?;
        Ok(crate::call_guest8(
            target,
            self.helper as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ))
    }
}

unsafe fn session_helper_slot(
    pipe_desc: usize,
    stub_msg: usize,
    slot: usize,
) -> Result<(usize, usize)> {
    let session = lookup_pipe_session(pipe_desc, stub_msg).ok_or(BAD_STUB_DATA)?;
    let guest_helper = read::<usize>(pipe_desc, PD_PIPE_HELPER)?;
    if guest_helper != session.helper.helper {
        return Err(BAD_STUB_DATA);
    }
    let target = session.helper.verified_slot(slot)?;
    Ok((session.helper.helper, target))
}

unsafe fn call_helper0_for(pipe_desc: usize, stub_msg: usize, slot: usize) -> Result<u64> {
    let (helper, target) = session_helper_slot(pipe_desc, stub_msg, slot)?;
    Ok(crate::call_guest8(target, helper as u64, 0, 0, 0, 0, 0, 0, 0))
}

unsafe fn call_helper1_for(
    pipe_desc: usize,
    stub_msg: usize,
    slot: usize,
    a1: u64,
) -> Result<u64> {
    let (helper, target) = session_helper_slot(pipe_desc, stub_msg, slot)?;
    Ok(crate::call_guest8(
        target,
        helper as u64,
        a1,
        0,
        0,
        0,
        0,
        0,
        0,
    ))
}

unsafe fn call_helper2_for(
    pipe_desc: usize,
    stub_msg: usize,
    slot: usize,
    a1: u64,
    a2: u64,
) -> Result<u64> {
    let (helper, target) = session_helper_slot(pipe_desc, stub_msg, slot)?;
    Ok(crate::call_guest8(
        target,
        helper as u64,
        a1,
        a2,
        0,
        0,
        0,
        0,
        0,
    ))
}

unsafe fn call_helper3_for(
    pipe_desc: usize,
    stub_msg: usize,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
) -> Result<u64> {
    let (helper, target) = session_helper_slot(pipe_desc, stub_msg, slot)?;
    Ok(crate::call_guest8(
        target,
        helper as u64,
        a1,
        a2,
        a3,
        0,
        0,
        0,
        0,
    ))
}

// ---------------------------------------------------------------------------
// NDR_ALLOCA_CONTEXT bump allocator (retail NdrpPrivateAllocate 0xc6564)
// ---------------------------------------------------------------------------

unsafe fn private_allocate(alloc_ctx: usize, size: u32) -> Result<usize> {
    access(alloc_ctx, ALLOCA_CTX_SIZE, true)?;
    let aligned = size.checked_add(15).ok_or(OUT_OF_MEMORY)? & !15u32;
    let aligned_usize = aligned as usize;
    if aligned_usize > ndr::LIMIT {
        return Err(OUT_OF_MEMORY);
    }
    let mut rem = read::<usize>(alloc_ctx, ALLOCA_BYTES_REM)?;
    let cur_block = read::<usize>(alloc_ctx, ALLOCA_BLOCK_PTR)?;
    if aligned_usize > rem || cur_block == 0 {
        let needed = aligned.checked_add(16).ok_or(OUT_OF_MEMORY)?;
        let chunk_size = needed.max(ALLOCA_CHUNK_MIN);
        if (chunk_size as usize) > ndr::LIMIT {
            return Err(OUT_OF_MEMORY);
        }
        let head = alloc_ctx.checked_add(ALLOCA_LIST_FLINK).ok_or(BAD_STUB_DATA)?;
        let flink = read::<usize>(alloc_ctx, ALLOCA_LIST_FLINK)?;
        access(flink, 16, true)?;
        if read::<usize>(flink, 8)? != head {
            return Err(BAD_STUB_DATA);
        }
        let block = I_RpcBCacheAllocate(chunk_size) as usize;
        if block == 0 {
            return Err(OUT_OF_MEMORY);
        }
        let data_ptr = match block
            .checked_add(16)
            .filter(|_| accessible(block, chunk_size as usize, true))
        {
            Some(ptr) => ptr,
            None => {
                I_RpcBCacheFree(block as *mut std::ffi::c_void);
                return Err(OUT_OF_MEMORY);
            }
        };
        set(block, 0, flink);
        set(block, 8, head);
        set(flink, 8, block);
        set(alloc_ctx, ALLOCA_LIST_FLINK, block);
        set(alloc_ctx, ALLOCA_BLOCK_PTR, data_ptr);
        rem = (chunk_size as usize).checked_sub(16).ok_or(OUT_OF_MEMORY)?;
    }
    let ptr_out = read::<usize>(alloc_ctx, ALLOCA_BLOCK_PTR)?;
    if ptr_out == 0 {
        return Err(OUT_OF_MEMORY);
    }
    let next_ptr = ptr_out.checked_add(aligned_usize).ok_or(OUT_OF_MEMORY)?;
    if aligned_usize > 0 {
        access(ptr_out, aligned_usize, true)?;
        if ranges_overlap(ptr_out, aligned_usize, alloc_ctx, ALLOCA_CTX_SIZE) {
            return Err(BAD_STUB_DATA);
        }
    }
    let next_rem = rem.checked_sub(aligned_usize).ok_or(OUT_OF_MEMORY)?;
    set(alloc_ctx, ALLOCA_BLOCK_PTR, next_ptr);
    set(alloc_ctx, ALLOCA_BYTES_REM, next_rem);
    Ok(ptr_out)
}

// ---------------------------------------------------------------------------
// Core helpers: ResetToDispatchBuffer, NdrpVerifyPipe, pipe buffer ops
// ---------------------------------------------------------------------------

unsafe fn stub_pipe_desc(stub_msg: usize) -> Result<usize> {
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    let proc_ctx = read::<usize>(stub_msg, STUB_CONTEXT)?;
    if proc_ctx == 0 {
        return Err(BAD_STUB_DATA);
    }
    access(proc_ctx, PROC_CTX_MIN_SIZE, false)?;
    let pipe_desc = read::<usize>(proc_ctx, PROC_CTX_PIPE_DESC)?;
    if pipe_desc == 0 {
        return Err(BAD_STUB_DATA);
    }
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    Ok(pipe_desc)
}

unsafe fn reset_to_dispatch_buffer(pipe_desc: usize, stub_msg: usize) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, false)?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    let dispatch_buf = read::<usize>(pipe_desc, PD_DISPATCH_BUF)?;
    if dispatch_buf != 0 {
        let dispatch_len = read::<u32>(pipe_desc, PD_DISPATCH_LEN)? as usize;
        let end = dispatch_buf.checked_add(dispatch_len).ok_or(BAD_STUB_DATA)?;
        set(stub_msg, STUB_BUFFER_START, dispatch_buf);
        set(stub_msg, STUB_BUFFER_END, end);
    }
    Ok(())
}

/// Validates `NDR_PIPE_MESSAGE` state pointer (`NdrpVerifyPipe` `0xcb898`),
/// returning `(stub_msg, pipe_desc)`.
unsafe fn verify_pipe(state: usize) -> Result<(usize, usize)> {
    if state == 0 || !accessible(state, PIPE_MSG_SIZE, false) {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let stub_msg = read::<usize>(state, PM_STUB_MSG).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    if stub_msg == 0 || !accessible(stub_msg, STUB_MSG_MIN_SIZE, true) {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let sig = read::<u16>(state, PM_SIGNATURE).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    if sig != NDR_PIPE_SIGNATURE {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let proc_ctx = read::<usize>(stub_msg, STUB_CONTEXT).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    if proc_ctx == 0 || !accessible(proc_ctx, PROC_CTX_MIN_SIZE, false) {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let pipe_desc =
        read::<usize>(proc_ctx, PROC_CTX_PIPE_DESC).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    if pipe_desc == 0 || !accessible(pipe_desc, PIPE_DESC_SIZE, true) {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    if check_disjoint(&[
        (state, PIPE_MSG_SIZE),
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
    ])
    .is_err()
    {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let session =
        lookup_pipe_session(pipe_desc, stub_msg).ok_or(RPC_X_INVALID_PIPE_OBJECT)?;
    if read::<u16>(pipe_desc, PD_PIPE_VERSION)? != NDR_PIPE_VERSION {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let pipe_id = read::<u16>(state, PM_PIPE_ID).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    let pipe_id_i16 = i16::try_from(pipe_id).map_err(|_| RPC_X_INVALID_PIPE_OBJECT)?;
    let expected_slot = pipe_msg_at(session.pipe_msg_base, pipe_id_i16, session.total_pipes)?;
    if state != expected_slot {
        return Err(RPC_X_INVALID_PIPE_OBJECT);
    }
    let exc = read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)?;
    if exc != 0 {
        return Err(exc);
    }
    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    if cur != -1 {
        let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
        if total != session.total_pipes || cur < 0 || cur >= total {
            return Err(pipe_error(pipe_desc, RPC_X_WRONG_PIPE_ORDER));
        }
        let base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
        if base != session.pipe_msg_base {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
        let expected = pipe_msg_at(base, cur, total)
            .map_err(|_| pipe_error(pipe_desc, RPC_X_WRONG_PIPE_ORDER))?;
        if state != expected {
            return Err(pipe_error(pipe_desc, RPC_X_WRONG_PIPE_ORDER));
        }
    }
    let pd_flags = read::<u16>(pipe_desc, PD_FLAGS)?;
    if (pd_flags & PD_FLAG_IN_PUSH) != 0 {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR));
    }
    Ok((stub_msg, pipe_desc))
}

unsafe fn forget_retired_bounds(stub_msg: usize, (base, limit): (usize, usize)) {
    if let (Ok(start), Ok(end)) = (
        read::<usize>(stub_msg, STUB_BUFFER_START),
        read::<usize>(stub_msg, STUB_BUFFER_END),
    ) {
        let eff_end = if end == 0 {
            start.saturating_add(read::<u32>(stub_msg, STUB_BUFFER_LENGTH).unwrap_or(0) as usize)
        } else {
            end
        };
        if (base..limit).contains(&start) || (start < limit && base < eff_end) {
            set(stub_msg, STUB_BUFFER_START, 0usize);
            set(stub_msg, STUB_BUFFER_END, 0usize);
        }
    }
}

unsafe fn free_pipe_buffer_if_owned(stub_msg: usize, msg_addr: usize) {
    if !accessible(msg_addr, RPC_MSG_SIZE, true) {
        return;
    }
    if read::<usize>(msg_addr, RPC_MSG_TOKEN).unwrap_or(0) != 0 {
        let _ = transport::free(msg_addr);
    } else if let Ok(retired) = message::release(stub_msg, msg_addr) {
        if accessible(stub_msg, STUB_MSG_MIN_SIZE, true) {
            forget_retired_bounds(stub_msg, retired);
            if let Ok(bits) = read::<u32>(stub_msg, STUB_BITFIELDS) {
                set(stub_msg, STUB_BITFIELDS, bits & !STUB_FLAG_BUFFER_VALID);
            }
        }
    }
}

/// Reallocates an RPC pipe buffer for `NdrGetPartialBuffer`, supporting both
/// `I_RpcGetBuffer` (`token != 0`) and `NdrGetPipeBuffer`/`NdrGetBuffer`
/// (`owner = stub_msg`).
unsafe fn reallocate_pipe_buffer(stub_msg: usize, msg_addr: usize, new_len: u32) -> Result<()> {
    let token = read::<usize>(msg_addr, RPC_MSG_TOKEN)?;
    if token != 0 {
        return transport::reallocate(msg_addr, new_len);
    }
    if (new_len as usize) > ndr::LIMIT {
        return Err(OUT_OF_MEMORY);
    }
    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let old_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?;
    let keep = old_len.min(new_len) as usize;
    let old_bytes = message::snapshot(stub_msg, msg_addr, keep).map_err(|_| INVALID_BINDING)?;
    let (new_addr, retired) = message::get_for_stub(stub_msg, msg_addr, handle, new_len)?;
    if let Some(old_bounds) = retired {
        forget_retired_bounds(stub_msg, old_bounds);
    }
    if keep > 0 {
        ptr::copy_nonoverlapping(old_bytes.as_ptr(), new_addr as *mut u8, keep);
    }
    let bits = read::<u32>(stub_msg, STUB_BITFIELDS)?;
    set(stub_msg, STUB_BITFIELDS, bits | STUB_FLAG_BUFFER_VALID);
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. NdrGetPipeBuffer (retail RVA 0xac9d0)
// ---------------------------------------------------------------------------

unsafe fn get_pipe_buffer_inner(
    stub_msg: usize,
    buffer_length: u32,
    handle: usize,
) -> Result<*mut u8> {
    access(stub_msg, STUB_BITFIELDS + 4, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[(stub_msg, STUB_BITFIELDS + 4), (msg_addr, RPC_MSG_SIZE)])?;
    binding::validate(handle)?;
    check_stream_available_for_stub(msg_addr, stub_msg)?;
    let buf_ptr = stub::get_buffer(stub_msg, buffer_length, handle)?;
    clear_pipe_stream_for_stub(msg_addr, stub_msg);
    let proc_num = read::<u32>(msg_addr, RPC_MSG_PROC_NUM)?;
    let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
    let new_flags = (rpc_flags & !RPC_BUFFER_COMPLETE) | RPC_BUFFER_PARTIAL;
    set(msg_addr, RPC_MSG_PROC_NUM, proc_num | RPC_FLAGS_VALID_BIT);
    set(msg_addr, RPC_MSG_FLAGS, new_flags);
    Ok(buf_ptr)
}

unsafe fn get_pipe_buffer(stub_msg: usize, buffer_length: u32, handle: usize) -> Result<*mut u8> {
    access(stub_msg, STUB_BITFIELDS + 4, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[(stub_msg, STUB_BITFIELDS + 4), (msg_addr, RPC_MSG_SIZE)])?;
    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_BITFIELDS + 4),
        (msg_addr, RPC_MSG_SIZE),
        (0, 0),
    ])?;
    get_pipe_buffer_inner(stub_msg, buffer_length, handle)
}

// ---------------------------------------------------------------------------
// 2. NdrGetPartialBuffer (retail RVA 0x16cd0)
// ---------------------------------------------------------------------------

unsafe fn get_partial_buffer_inner(stub_msg: usize) -> Result<()> {
    let pipe_desc = stub_pipe_desc(stub_msg)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;

    let raw_len = read::<u32>(stub_msg, STUB_BUFFER_LENGTH)?;
    let aligned = raw_len
        .checked_add(3)
        .ok_or(RPC_S_INVALID_BOUND)?
        & !3u32;
    if (aligned as i32) < 0 || (aligned as usize) > ndr::LIMIT {
        return Err(OUT_OF_MEMORY);
    }

    let partial_buf_size = read::<u32>(pipe_desc, PD_PARTIAL_BUF_SIZE)? as usize;
    let partial_elem_size = read::<u32>(pipe_desc, PD_PARTIAL_ELEM_SIZE)? as usize;
    if partial_buf_size > aligned as usize {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    if partial_elem_size != 0 && (partial_elem_size > 8 || partial_elem_size > partial_buf_size) {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }

    if let Err(status) = reallocate_pipe_buffer(stub_msg, msg_addr, aligned) {
        if read::<u8>(stub_msg, STUB_IS_CLIENT)? != 0 {
            mark_async_error(stub_msg);
        }
        return Err(pipe_error(pipe_desc, status));
    }

    let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
    set(
        msg_addr,
        RPC_MSG_FLAGS,
        (rpc_flags & !RPC_BUFFER_COMPLETE) | RPC_BUFFER_PARTIAL,
    );
    set(stub_msg, STUB_BUFFER_LENGTH, aligned);

    let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
    let buf_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
    let _buf_end = check_span(buf_base, buf_len).map_err(|e| pipe_error(pipe_desc, e))?;
    if partial_buf_size > buf_len {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let cursor = buf_base
        .checked_add(partial_buf_size)
        .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;

    if partial_elem_size != 0 {
        let dst = cursor
            .checked_sub(partial_elem_size)
            .filter(|&p| p >= buf_base)
            .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
        if ranges_overlap(dst, partial_elem_size, pipe_desc, PIPE_DESC_SIZE)
            || ranges_overlap(dst, partial_elem_size, stub_msg, STUB_MSG_MIN_SIZE)
            || ranges_overlap(dst, partial_elem_size, msg_addr, RPC_MSG_SIZE)
        {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        access(dst, partial_elem_size, true).map_err(|e| pipe_error(pipe_desc, e))?;
        let saved = read::<[u8; 8]>(pipe_desc, PD_PARTIAL_ELEM)?;
        ptr::copy_nonoverlapping(saved.as_ptr(), dst as *mut u8, partial_elem_size);
        set(pipe_desc, PD_PARTIAL_ELEM_SIZE, 0u32);
    }
    set(stub_msg, STUB_BUFFER, cursor);
    Ok(())
}

unsafe fn get_partial_buffer(stub_msg: usize) -> Result<()> {
    let pipe_desc = stub_pipe_desc(stub_msg)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;
    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])
    .map_err(|e| pipe_error(pipe_desc, e))?;
    get_partial_buffer_inner(stub_msg)
}

// ---------------------------------------------------------------------------
// Internal local send/receive engines (retail NdrSend / NdrPartialSend /
// NdrReceive / NdrPartialReceive)
// ---------------------------------------------------------------------------

unsafe fn ndr_send(pipe_desc: usize, stub_msg: usize, is_partial: bool) -> Result<i32> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (pipe_desc, PIPE_DESC_SIZE),
        (stub_msg, STUB_MSG_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;

    let is_client = read::<u8>(stub_msg, STUB_IS_CLIENT)? != 0;
    let async_msg = read::<usize>(stub_msg, STUB_ASYNC_MSG)?;
    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let token = read::<usize>(msg_addr, RPC_MSG_TOKEN)?;
    let owner_id = if token != 0 { 0 } else { stub_msg };
    let stream_owner = StreamOwner {
        stub_msg,
        pipe_desc,
        handle,
    };

    let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
    let buf_cur = read::<usize>(stub_msg, STUB_BUFFER)?;
    let buf_cap = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;

    let Some(used) = buf_cur.checked_sub(buf_base) else {
        if is_client {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        return Err(pipe_error(pipe_desc, RPC_S_INTERNAL_ERROR));
    };
    if used > buf_cap || check_span(buf_base, buf_cap).is_err() {
        if is_client {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        return Err(pipe_error(pipe_desc, RPC_S_INTERNAL_ERROR));
    }
    let (owned_base, owned_end) = match message::owned_bounds(owner_id, msg_addr) {
        Ok(bounds) => bounds,
        Err(_) => {
            if is_client {
                cleanup_owned_stream(msg_addr, stream_owner);
            }
            return Err(pipe_error(pipe_desc, INVALID_BINDING));
        }
    };
    if owned_base != buf_base || used > owned_end.saturating_sub(owned_base) {
        if is_client {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        return Err(pipe_error(pipe_desc, RPC_S_INTERNAL_ERROR));
    }
    if used > 0 {
        if let Err(e) = access(buf_base, used, false) {
            if is_client {
                cleanup_owned_stream(msg_addr, stream_owner);
            }
            return Err(pipe_error(pipe_desc, e));
        }
    }

    set(msg_addr, RPC_MSG_BUFFER_LEN, used as u32);

    let bits = read::<u32>(stub_msg, STUB_BITFIELDS)?;
    set(stub_msg, STUB_BITFIELDS, bits & !STUB_FLAG_BUFFER_VALID);

    let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
    let next_flags = if is_partial {
        rpc_flags | RPC_BUFFER_PARTIAL
    } else {
        rpc_flags & !RPC_BUFFER_PARTIAL
    };
    set(msg_addr, RPC_MSG_FLAGS, next_flags);

    let mut cleanup_on_err = is_client;
    let status: i32 = if !is_client {
        // Server-side partial send: keep accumulated reply chunks inside
        // pRpcMsg->Buffer via RPC_S_SEND_INCOMPLETE (0x779) so NdrPartialSend
        // advances PartialBufferSize and Route::dispatch retires the full wire reply.
        if is_partial {
            RPC_S_SEND_INCOMPLETE
        } else {
            OK
        }
    } else if is_partial {
        let slice = if used == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(buf_base as *const u8, used)
        };
        match append_pipe_send(msg_addr, stream_owner, slice) {
            Ok(()) => OK,
            Err(e) => {
                if e == INVALID_BINDING {
                    cleanup_on_err = false;
                }
                e
            }
        }
    } else {
        let tail = if used == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(buf_base as *const u8, used)
        };
        match take_pipe_send(msg_addr, stream_owner, tail) {
            Ok(full_request) => {
                let mut dispatch_msg = Message::load(msg_addr)?;
                // Strip pipe partial/extra framing flags before local dispatch.
                dispatch_msg.flags &= !(RPC_BUFFER_PARTIAL | RPC_BUFFER_EXTRA);
                dispatch_msg.length = full_request.len() as u32;
                match transport::exchange(dispatch_msg, full_request, Arc::default()) {
                    Ok(reply) => {
                        // Re-validate descriptors after server guest dispatch.
                        if access(pipe_desc, PIPE_DESC_SIZE, true).is_err()
                            || access(stub_msg, STUB_MSG_MIN_SIZE, true).is_err()
                            || access(msg_addr, RPC_MSG_SIZE, true).is_err()
                            || read::<usize>(stub_msg, STUB_RPC_MSG).ok() != Some(msg_addr)
                            || read::<usize>(msg_addr, RPC_MSG_HANDLE).ok() != Some(handle)
                        {
                            BAD_STUB_DATA
                        } else {
                            match stage_pipe_reply(msg_addr, stream_owner, reply) {
                                Ok(()) => OK,
                                Err(e) => {
                                    if e == INVALID_BINDING {
                                        cleanup_on_err = false;
                                    }
                                    e
                                }
                            }
                        }
                    }
                    Err(e) => e,
                }
            }
            Err(e) => {
                if e == INVALID_BINDING {
                    cleanup_on_err = false;
                }
                e
            }
        }
    };

    if status != OK && !(status == RPC_S_SEND_INCOMPLETE && is_partial) {
        if cleanup_on_err {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        if async_msg != 0 {
            mark_async_error(stub_msg);
        } else if is_partial && !is_client {
            let _ = reset_to_dispatch_buffer(pipe_desc, stub_msg);
        }
        return Err(pipe_error(pipe_desc, status));
    }

    // Retail 0x4556e..0x455aa: restore Buffer & fBufferValid when sync client or
    // RPC_S_SEND_INCOMPLETE.
    if (is_client && async_msg == 0) || status != OK {
        let current_base = match read::<usize>(msg_addr, RPC_MSG_BUFFER) {
            Ok(v) => v,
            Err(e) => {
                if is_client {
                    cleanup_owned_stream(msg_addr, stream_owner);
                }
                return Err(pipe_error(pipe_desc, e));
            }
        };
        let cur_bits = match read::<u32>(stub_msg, STUB_BITFIELDS) {
            Ok(v) => v,
            Err(e) => {
                if is_client {
                    cleanup_owned_stream(msg_addr, stream_owner);
                }
                return Err(pipe_error(pipe_desc, e));
            }
        };
        set(stub_msg, STUB_BITFIELDS, cur_bits | STUB_FLAG_BUFFER_VALID);
        set(stub_msg, STUB_BUFFER, current_base);
    }

    Ok(status)
}

unsafe fn ndr_partial_send(pipe_desc: usize, stub_msg: usize) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (pipe_desc, PIPE_DESC_SIZE),
        (stub_msg, STUB_MSG_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;

    let _no_buf_guard = NoBufferCallGuard(pipe_desc);

    let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
    let buf_cap = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
    let buf_end = check_span(buf_base, buf_cap).map_err(|e| pipe_error(pipe_desc, e))?;
    let buf_cur = read::<usize>(stub_msg, STUB_BUFFER)?;
    if buf_cur < buf_base || buf_cur > buf_end {
        return Err(pipe_error(pipe_desc, RPC_S_INTERNAL_ERROR));
    }

    let flags = read::<u16>(pipe_desc, PD_FLAGS)?;
    if (flags & PD_FLAG_NO_BUFFER_CALL) != 0 {
        let rem = (buf_cur & 7) as u32;
        if rem != 0 {
            let new_cur = buf_cur
                .checked_sub(rem as usize)
                .filter(|&p| p >= buf_base)
                .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
            access(new_cur, rem as usize, false).map_err(|e| pipe_error(pipe_desc, e))?;
            let mut saved = read::<[u8; 8]>(pipe_desc, PD_PARTIAL_ELEM)?;
            ptr::copy_nonoverlapping(new_cur as *const u8, saved.as_mut_ptr(), rem as usize);
            set(pipe_desc, PD_PARTIAL_ELEM, saved);
            set(pipe_desc, PD_PARTIAL_ELEM_SIZE, rem);
            set(stub_msg, STUB_BUFFER, new_cur);
        } else {
            set(pipe_desc, PD_PARTIAL_ELEM_SIZE, 0u32);
        }
    } else {
        let aligned = align_up_usize(buf_cur, 3).map_err(|e| pipe_error(pipe_desc, e))?;
        if aligned > buf_end {
            return Err(pipe_error(pipe_desc, RPC_S_INTERNAL_ERROR));
        }
        set(stub_msg, STUB_BUFFER, aligned);
    }

    let status = match ndr_send(pipe_desc, stub_msg, true) {
        Ok(s) => s,
        Err(e) => {
            if accessible(pipe_desc, PIPE_DESC_SIZE, true) {
                set(pipe_desc, PD_PARTIAL_ELEM_SIZE, 0u32);
            }
            return Err(e);
        }
    };

    let mut partial_size = if status == RPC_S_SEND_INCOMPLETE {
        read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?
    } else {
        0
    };
    let elem_size = read::<u32>(pipe_desc, PD_PARTIAL_ELEM_SIZE)?;
    if elem_size != 0 {
        partial_size = partial_size
            .checked_add(elem_size)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
    }
    set(pipe_desc, PD_PARTIAL_BUF_SIZE, partial_size);
    Ok(())
}

unsafe fn ndr_receive(
    pipe_desc: usize,
    stub_msg: usize,
    requested_size: u32,
    is_partial: bool,
) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (pipe_desc, PIPE_DESC_SIZE),
        (stub_msg, STUB_MSG_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;

    let token = read::<usize>(msg_addr, RPC_MSG_TOKEN)?;
    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let owner = if token != 0 { 0 } else { stub_msg };
    let stream_owner = StreamOwner {
        stub_msg,
        pipe_desc,
        handle,
    };

    let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
    let want_extra = !is_partial && (rpc_flags & RPC_BUFFER_EXTRA) != 0;

    let (saved_offset, existing_extra): (u32, Vec<u8>) = if is_partial {
        (0, Vec::new())
    } else {
        let cur = read::<usize>(stub_msg, STUB_BUFFER)?;
        let base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
        let old_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
        let Some(off) = cur.checked_sub(base) else {
            cleanup_owned_stream(msg_addr, stream_owner);
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        };
        let Ok(off_u32) = u32::try_from(off) else {
            cleanup_owned_stream(msg_addr, stream_owner);
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        };
        let extra = if want_extra {
            if off > old_len || old_len > MAX_STREAM_BYTES {
                cleanup_owned_stream(msg_addr, stream_owner);
                return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
            }
            if old_len > 0 {
                match message::snapshot(owner, msg_addr, old_len) {
                    Ok(v) => v,
                    Err(e) => {
                        cleanup_owned_stream(msg_addr, stream_owner);
                        return Err(pipe_error(pipe_desc, e));
                    }
                }
            } else {
                Vec::new()
            }
        } else {
            if old_len > 0 && off > old_len {
                cleanup_owned_stream(msg_addr, stream_owner);
                return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
            }
            Vec::new()
        };
        (off_u32, extra)
    };

    let bits = read::<u32>(stub_msg, STUB_BITFIELDS)?;
    set(stub_msg, STUB_BITFIELDS, bits & !STUB_FLAG_BUFFER_VALID);

    if is_partial {
        set(
            msg_addr,
            RPC_MSG_FLAGS,
            (rpc_flags & !RPC_BUFFER_EXTRA) | RPC_BUFFER_PARTIAL,
        );
    } else {
        set(msg_addr, RPC_MSG_FLAGS, rpc_flags & !RPC_BUFFER_PARTIAL);
    }

    let mut cleanup_on_err = true;
    let recv_res: Result<()> = match pull_staged_reply(
        msg_addr,
        stream_owner,
        requested_size,
        is_partial,
    ) {
        Some(Ok((chunk, complete))) => {
            let total = existing_extra
                .len()
                .checked_add(chunk.len())
                .ok_or(OUT_OF_MEMORY);
            match total {
                Err(e) => Err(e),
                Ok(total) if total > MAX_STREAM_BYTES => Err(OUT_OF_MEMORY),
                Ok(total) => {
                    let mut combined = existing_extra;
                    if combined.try_reserve_exact(chunk.len()).is_err() {
                        Err(OUT_OF_MEMORY)
                    } else {
                        combined.extend_from_slice(&chunk);
                        match message::get_for_stub(owner, msg_addr, handle, total as u32) {
                            Ok((buf_addr, retired)) => {
                                if let Some(old_bounds) = retired {
                                    forget_retired_bounds(stub_msg, old_bounds);
                                }
                                if !combined.is_empty() {
                                    ptr::copy_nonoverlapping(
                                        combined.as_ptr(),
                                        buf_addr as *mut u8,
                                        combined.len(),
                                    );
                                }
                                set(msg_addr, RPC_MSG_DATA_REP, NDR_LOCAL_DATA_REP);
                                let cur_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
                                let next_flags = if complete {
                                    cur_flags | RPC_BUFFER_COMPLETE
                                } else {
                                    cur_flags & !RPC_BUFFER_COMPLETE
                                };
                                set(msg_addr, RPC_MSG_FLAGS, next_flags);
                                Ok(())
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
            }
        }
        Some(Err(e)) => {
            if e == INVALID_BINDING {
                cleanup_on_err = false;
            }
            Err(e)
        }
        None => {
            if token != 0 {
                transport::receive(msg_addr).map(|()| {
                    let cur_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS).unwrap_or(0);
                    set(msg_addr, RPC_MSG_FLAGS, cur_flags | RPC_BUFFER_COMPLETE);
                })
            } else {
                Err(calls::NO_CALL)
            }
        }
    };

    if let Err(status) = recv_res {
        if status == ERROR_IO_PENDING {
            let cur_bits = read::<u32>(stub_msg, STUB_BITFIELDS)?;
            set(stub_msg, STUB_BITFIELDS, cur_bits | STUB_FLAG_BUFFER_VALID);
            if read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0 && pipe_desc != 0 {
                set(pipe_desc, PD_PIPE_EXCEPTION, ERROR_IO_PENDING);
                return Ok(());
            }
        } else {
            if cleanup_on_err {
                cleanup_owned_stream(msg_addr, stream_owner);
            }
            if read::<u8>(stub_msg, STUB_IS_CLIENT)? == 0 {
                let _ = reset_to_dispatch_buffer(pipe_desc, stub_msg);
            }
            mark_async_error(stub_msg);
        }
        return Err(pipe_error(pipe_desc, status));
    }

    let recv_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?;
    if is_partial && recv_len == 0 {
        cleanup_owned_stream(msg_addr, stream_owner);
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
    }

    let base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
    let end = base
        .checked_add(recv_len as usize)
        .ok_or_else(|| {
            cleanup_owned_stream(msg_addr, stream_owner);
            pipe_error(pipe_desc, BAD_STUB_DATA)
        })?;
    let cur = base
        .checked_add(saved_offset as usize)
        .filter(|&p| p <= end)
        .ok_or_else(|| {
            cleanup_owned_stream(msg_addr, stream_owner);
            pipe_error(pipe_desc, BAD_STUB_DATA)
        })?;
    set(stub_msg, STUB_BUFFER, cur);
    set(stub_msg, STUB_BUFFER_START, base);
    set(stub_msg, STUB_BUFFER_END, end);
    let cur_bits = read::<u32>(stub_msg, STUB_BITFIELDS)?;
    set(stub_msg, STUB_BITFIELDS, cur_bits | STUB_FLAG_BUFFER_VALID);
    Ok(())
}

unsafe fn ndr_partial_receive(
    pipe_desc: usize,
    stub_msg: usize,
    requested_size: u32,
) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    if (read::<u16>(pipe_desc, PD_FLAGS)? & PD_FLAG_NO_MORE_DATA) != 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    if read::<u8>(stub_msg, STUB_IS_CLIENT)? == 0 {
        let cur_buf = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
        let dispatch_buf = read::<usize>(pipe_desc, PD_DISPATCH_BUF)?;
        if cur_buf == dispatch_buf {
            set(msg_addr, RPC_MSG_BUFFER, 0usize);
        }
    }
    ndr_receive(pipe_desc, stub_msg, requested_size, true)?;
    if read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0
        && read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)? == ERROR_IO_PENDING
    {
        return Ok(());
    }
    if (read::<u32>(msg_addr, RPC_MSG_FLAGS)? & RPC_BUFFER_COMPLETE) != 0 {
        let flags = read::<u16>(pipe_desc, PD_FLAGS)?;
        set(pipe_desc, PD_FLAGS, flags | PD_FLAG_NO_MORE_DATA);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. NdrPipesInitialize (retail RVA 0xa761c)
// ---------------------------------------------------------------------------

unsafe fn pipes_initialize(
    stub_msg: usize,
    pipe_helper: usize,
    alloc_ctx: usize,
) -> Result<()> {
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    access(alloc_ctx, ALLOCA_CTX_SIZE, true)?;
    let proc_ctx = read::<usize>(stub_msg, STUB_CONTEXT)?;
    if proc_ctx == 0 {
        return Err(BAD_STUB_DATA);
    }
    access(proc_ctx, PROC_CTX_MIN_SIZE, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, false)?;

    let helper_allowlist = snapshot_helper_vtable(pipe_helper)?;
    check_disjoint(&[
        (stub_msg, STUB_MSG_MIN_SIZE),
        (proc_ctx, PROC_CTX_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
        (alloc_ctx, ALLOCA_CTX_SIZE),
        (pipe_helper, 8),
        (helper_allowlist.vtable, HELPER_VTABLE_SLOTS * 8),
    ])?;

    let _op_guard_outer = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
        (pipe_helper, 8),
    ])?;

    let pipe_desc = helper_allowlist.call0(SLOT_GET_PIPE_DESC)? as usize;
    if pipe_desc == 0 {
        return Err(BAD_STUB_DATA);
    }
    // Re-validate descriptors after guest callback and enforce disjointness.
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    access(proc_ctx, PROC_CTX_MIN_SIZE, true)?;
    access(msg_addr, RPC_MSG_SIZE, false)?;
    access(alloc_ctx, ALLOCA_CTX_SIZE, true)?;
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    check_disjoint(&[
        (stub_msg, STUB_MSG_MIN_SIZE),
        (proc_ctx, PROC_CTX_MIN_SIZE),
        (msg_addr, RPC_MSG_SIZE),
        (alloc_ctx, ALLOCA_CTX_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (pipe_helper, 8),
        (helper_allowlist.vtable, HELPER_VTABLE_SLOTS * 8),
    ])?;

    let _op_guard_desc = ActiveOpGuard::enter([(pipe_desc, PIPE_DESC_SIZE), (0, 0), (0, 0)])?;

    let prev_proc_pipe_desc = read::<usize>(proc_ctx, PROC_CTX_PIPE_DESC)?;
    let mut mutated_arg_slots: Vec<(usize, usize)> = Vec::new();

    let init_res: Result<()> = (|| {
        ptr::write_bytes(pipe_desc as *mut u8, 0, PIPE_DESC_ZERO_LEN);
        set(pipe_desc, PD_PIPE_HELPER, pipe_helper);
        set(pipe_desc, PD_ALLOC_CONTEXT, alloc_ctx);
        set(proc_ctx, PROC_CTX_PIPE_DESC, pipe_desc);

        // Pass 1: count [in], [out], and total pipe parameters.
        let mut in_pipes: i16 = 0;
        let mut out_pipes: i16 = 0;
        let mut total_pipes: i16 = 0;
        let mut has_param = (helper_allowlist.call0(SLOT_INIT_PARAM_ENUM)? & 0xff) != 0;
        let mut steps = 0usize;
        while has_param {
            steps += 1;
            if steps > MAX_ENUM_PARAMS {
                return Err(BAD_STUB_DATA);
            }
            let flags = (helper_allowlist.call0(SLOT_GET_PARAM_PIPE_FLAGS)? & 0xffff) as u16;
            if flags != 0 {
                if (flags & (PIPE_FLAG_IN | PIPE_FLAG_OUT)) == 0 {
                    return Err(BAD_STUB_DATA);
                }
                if (flags & PIPE_FLAG_IN) != 0 {
                    in_pipes = in_pipes.checked_add(1).ok_or(CANNOT_SUPPORT)?;
                }
                if (flags & PIPE_FLAG_OUT) != 0 {
                    out_pipes = out_pipes.checked_add(1).ok_or(CANNOT_SUPPORT)?;
                }
                total_pipes = total_pipes.checked_add(1).ok_or(CANNOT_SUPPORT)?;
            }
            has_param = (helper_allowlist.call0(SLOT_GOTO_NEXT_PARAM)? & 0xff) != 0;
        }

        access(pipe_desc, PIPE_DESC_SIZE, true)?;
        set(pipe_desc, PD_IN_PIPES, in_pipes);
        set(pipe_desc, PD_OUT_PIPES, out_pipes);
        set(pipe_desc, PD_TOTAL_PIPES, total_pipes);

        // Retail 0xa76d2..0xa76e5: at most 1 IN pipe and 1 OUT pipe per call.
        if in_pipes > 1 || out_pipes > 1 || total_pipes < 0 || total_pipes > 2 {
            return Err(CANNOT_SUPPORT);
        }

        let protected_descs = [
            (stub_msg, STUB_MSG_MIN_SIZE),
            (proc_ctx, PROC_CTX_MIN_SIZE),
            (msg_addr, RPC_MSG_SIZE),
            (alloc_ctx, ALLOCA_CTX_SIZE),
            (pipe_desc, PIPE_DESC_SIZE),
            (pipe_helper, 8),
            (helper_allowlist.vtable, HELPER_VTABLE_SLOTS * 8),
        ];

        let table_bytes = (total_pipes as u32)
            .checked_mul(PIPE_MSG_SIZE as u32)
            .ok_or(OUT_OF_MEMORY)?;
        let pipe_msg_base = if table_bytes > 0 {
            let base = private_allocate(alloc_ctx, table_bytes)?;
            let tb = table_bytes as usize;
            check_span(base, tb)?;
            for &(p_base, p_len) in &protected_descs {
                if ranges_overlap(base, tb, p_base, p_len) {
                    return Err(BAD_STUB_DATA);
                }
            }
            ptr::write_bytes(base as *mut u8, 0, tb);
            base
        } else {
            0usize
        };
        set(pipe_desc, PD_PIPE_MSG, pipe_msg_base);
        set(pipe_desc, PD_PIPE_VERSION, NDR_PIPE_VERSION);
        set(pipe_desc, PD_CURRENT_PIPE, -1i16);
        set(pipe_desc, PD_PREV_PIPE, -1i16);

        // Pass 2: populate NDR_PIPE_MESSAGE array and server/async GENERIC_PIPE_TYPEs.
        access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
        let is_client = read::<u8>(stub_msg, STUB_IS_CLIENT)? != 0;
        let is_async = read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0;
        let mut last_in_pm: usize = 0;
        let mut last_out_pm: usize = 0;
        let mut idx: i16 = 0;
        let mut pass2_in: i16 = 0;
        let mut pass2_out: i16 = 0;
        let mut client_pipes: Vec<ClientPipeCallbacks> = Vec::new();

        has_param = (helper_allowlist.call0(SLOT_INIT_PARAM_ENUM)? & 0xff) != 0;
        steps = 0;
        while has_param {
            steps += 1;
            if steps > MAX_ENUM_PARAMS {
                return Err(BAD_STUB_DATA);
            }
            let mut flags = (helper_allowlist.call0(SLOT_GET_PARAM_PIPE_FLAGS)? & 0xffff) as u16;
            if flags != 0 {
                if (flags & (PIPE_FLAG_IN | PIPE_FLAG_OUT)) == 0 {
                    return Err(BAD_STUB_DATA);
                }
                if idx >= total_pipes {
                    return Err(BAD_STUB_DATA);
                }
                let pm = pipe_msg_at(pipe_msg_base, idx, total_pipes)?;
                if (flags & PIPE_FLAG_IN) != 0 {
                    pass2_in = pass2_in.checked_add(1).ok_or(BAD_STUB_DATA)?;
                    last_in_pm = pm;
                }
                if (flags & PIPE_FLAG_OUT) != 0 {
                    pass2_out = pass2_out.checked_add(1).ok_or(BAD_STUB_DATA)?;
                    last_out_pm = pm;
                }
                access(pm, PIPE_MSG_SIZE, true)?;
                set(pm, PM_SIGNATURE, NDR_PIPE_SIGNATURE);
                set(pm, PM_PIPE_ID, idx as u16);
                set(pm, PM_PIPE_STATUS, PIPE_STATUS_NOT_PROCESSED);
                set(pm, PM_PIPE_FLAGS, flags);

                let type_fmt = helper_allowlist.call0(SLOT_GET_PARAM_TYPE_FORMAT)? as usize;
                set(pm, PM_TYPE_FORMAT, type_fmt);
                set(pm, PM_STUB_MSG, stub_msg);

                let arg_slot = helper_allowlist.call0(SLOT_GET_PARAM_ARGUMENT)? as usize;
                set(pm, PM_PIPE_OBJECT, arg_slot);

                let pipe_obj: usize = if (flags & PIPE_FLAG_REF) == 0 {
                    if !is_client {
                        access(arg_slot, 8, true)?;
                        let prev = read::<usize>(arg_slot, 0)?;
                        let alloc_obj = private_allocate(alloc_ctx, GENERIC_PIPE_SIZE as u32)?;
                        check_span(alloc_obj, GENERIC_PIPE_SIZE)?;
                        for &(p_base, p_len) in &protected_descs {
                            if ranges_overlap(alloc_obj, GENERIC_PIPE_SIZE, p_base, p_len) {
                                return Err(BAD_STUB_DATA);
                            }
                        }
                        if ranges_overlap(alloc_obj, GENERIC_PIPE_SIZE, pm, PIPE_MSG_SIZE) {
                            return Err(BAD_STUB_DATA);
                        }
                        ptr::write_bytes(alloc_obj as *mut u8, 0, GENERIC_PIPE_SIZE);
                        mutated_arg_slots.push((arg_slot, prev));
                        set(arg_slot, 0, alloc_obj);
                        alloc_obj
                    } else {
                        read::<usize>(arg_slot, 0)?
                    }
                } else {
                    if !is_client {
                        access(arg_slot, 8, true)?;
                        let prev = read::<usize>(arg_slot, 0)?;
                        let alloc_obj = private_allocate(alloc_ctx, GENERIC_PIPE_SIZE as u32)?;
                        check_span(alloc_obj, GENERIC_PIPE_SIZE)?;
                        for &(p_base, p_len) in &protected_descs {
                            if ranges_overlap(alloc_obj, GENERIC_PIPE_SIZE, p_base, p_len) {
                                return Err(BAD_STUB_DATA);
                            }
                        }
                        if ranges_overlap(alloc_obj, GENERIC_PIPE_SIZE, pm, PIPE_MSG_SIZE) {
                            return Err(BAD_STUB_DATA);
                        }
                        ptr::write_bytes(alloc_obj as *mut u8, 0, GENERIC_PIPE_SIZE);
                        mutated_arg_slots.push((arg_slot, prev));
                        set(arg_slot, 0, alloc_obj);
                        flags |= PIPE_FLAG_OUT_ALLOCED;
                        set(pm, PM_PIPE_FLAGS, flags);
                    }
                    read::<usize>(arg_slot, 0)?
                };
                set(pm, PM_PIPE_OBJECT, pipe_obj);

                if !is_client || is_async {
                    access(pipe_obj, GENERIC_PIPE_SIZE, true)?;
                    for &(p_base, p_len) in &protected_descs {
                        if ranges_overlap(pipe_obj, GENERIC_PIPE_SIZE, p_base, p_len) {
                            return Err(BAD_STUB_DATA);
                        }
                    }
                    if ranges_overlap(pipe_obj, GENERIC_PIPE_SIZE, pm, PIPE_MSG_SIZE) {
                        return Err(BAD_STUB_DATA);
                    }
                    let (pull_va, push_va, alloc_va) = if is_async {
                        (
                            resolve_pipe_callback(None, ndr_async_pipe_pull as *const () as usize),
                            resolve_pipe_callback(None, ndr_async_pipe_push as *const () as usize),
                            resolve_pipe_callback(None, ndr_async_pipe_alloc as *const () as usize),
                        )
                    } else {
                        (
                            resolve_pipe_callback(
                                Some("NdrPipePull"),
                                NdrPipePull as *const () as usize,
                            ),
                            resolve_pipe_callback(
                                Some("NdrPipePush"),
                                NdrPipePush as *const () as usize,
                            ),
                            resolve_pipe_callback(None, ndr_pipe_alloc as *const () as usize),
                        )
                    };
                    set(pipe_obj, GP_PULL, pull_va);
                    set(pipe_obj, GP_PUSH, push_va);
                    set(pipe_obj, GP_ALLOC, alloc_va);
                    set(pipe_obj, GP_STATE, pm);
                } else {
                    access(pipe_obj, GENERIC_PIPE_SIZE, false)?;
                    let pull_fn = read::<usize>(pipe_obj, GP_PULL)?;
                    let push_fn = read::<usize>(pipe_obj, GP_PUSH)?;
                    let alloc_fn = read::<usize>(pipe_obj, GP_ALLOC)?;
                    let pipe_state = read::<usize>(pipe_obj, GP_STATE)?;
                    if !is_allowed_guest_callback(alloc_fn)
                        || ((flags & PIPE_FLAG_IN) != 0 && !is_allowed_guest_callback(pull_fn))
                        || ((flags & PIPE_FLAG_OUT) != 0 && !is_allowed_guest_callback(push_fn))
                    {
                        return Err(RPC_X_INVALID_PIPE_OBJECT);
                    }
                    client_pipes.push(ClientPipeCallbacks {
                        pm,
                        pipe_obj,
                        pull: pull_fn,
                        push: push_fn,
                        alloc: alloc_fn,
                        state: pipe_state,
                    });
                }
                idx += 1;
            }
            has_param = (helper_allowlist.call0(SLOT_GOTO_NEXT_PARAM)? & 0xff) != 0;
        }

        if idx != total_pipes || pass2_in != in_pipes || pass2_out != out_pipes {
            return Err(BAD_STUB_DATA);
        }

        if last_in_pm != 0 {
            let f = read::<u16>(last_in_pm, PM_PIPE_FLAGS)?;
            set(last_in_pm, PM_PIPE_FLAGS, f | PIPE_FLAG_LAST_IN);
        }
        if last_out_pm != 0 {
            let f = read::<u16>(last_out_pm, PM_PIPE_FLAGS)?;
            set(last_out_pm, PM_PIPE_FLAGS, f | PIPE_FLAG_LAST_OUT);
        }

        // Snapshot original dispatch buffer & initialize receive runtime state.
        access(msg_addr, RPC_MSG_SIZE, false)?;
        access(pipe_desc, PIPE_DESC_SIZE, true)?;
        let dispatch_buf = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
        let dispatch_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?;
        set(pipe_desc, PD_DISPATCH_BUF, dispatch_buf);
        set(pipe_desc, PD_DISPATCH_LEN, dispatch_len);

        if (out_pipes != 0 && is_client) || (in_pipes != 0 && !is_client) {
            set(pipe_desc, PD_STATE_CURRENT, 0u64);
            set(pipe_desc, PD_STATE_PARTIAL_BUF, 0usize);
            set(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE, 0u32);
        }
        if !is_client && (read::<u32>(msg_addr, RPC_MSG_FLAGS)? & RPC_BUFFER_COMPLETE) != 0 {
            let f = read::<u16>(pipe_desc, PD_FLAGS)?;
            set(pipe_desc, PD_FLAGS, f | PD_FLAG_NO_MORE_DATA);
        }

        register_pipe_session(PipeSession {
            stub_msg,
            msg_addr,
            pipe_desc,
            alloc_ctx,
            pipe_msg_base,
            total_pipes,
            helper: helper_allowlist,
            client_pipes,
            partial_buf: None,
            buffer_save: None,
            completed: false,
        })?;
        Ok(())
    })();

    if let Err(err) = init_res {
        // Roll back half-initialized descriptor & server argument slots on failure.
        for &(slot, prev) in mutated_arg_slots.iter().rev() {
            if accessible(slot, 8, true) {
                set(slot, 0, prev);
            }
        }
        if accessible(pipe_desc, PIPE_DESC_SIZE, true) {
            ptr::write_bytes(pipe_desc as *mut u8, 0, PIPE_DESC_SIZE);
        }
        if accessible(proc_ctx, PROC_CTX_MIN_SIZE, true) {
            set(proc_ctx, PROC_CTX_PIPE_DESC, prev_proc_pipe_desc);
        }
        unregister_pipe_session(pipe_desc);
        return Err(err);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. NdrMarkNextActivePipe (retail RVA 0xa9680)
// ---------------------------------------------------------------------------

unsafe fn mark_next_active_pipe_inner(pipe_desc: usize) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    let session = lookup_pipe_session(pipe_desc, 0)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    if read::<u16>(pipe_desc, PD_PIPE_VERSION)? != NDR_PIPE_VERSION {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    if total != session.total_pipes
        || pipe_msg_base != session.pipe_msg_base
        || total < 0
        || (total > 0 && pipe_msg_base == 0)
    {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }

    let (start_idx, target_flag): (i32, u16) = if cur == -1 {
        let in_pipes = read::<i16>(pipe_desc, PD_IN_PIPES)?;
        (0, if in_pipes != 0 { PIPE_FLAG_IN } else { PIPE_FLAG_OUT })
    } else {
        let pm = pipe_msg_at(pipe_msg_base, cur, total)
            .map_err(|e| pipe_error(pipe_desc, e))?;
        access(pm, PIPE_MSG_SIZE, true)?;
        let prev_status = read::<u16>(pm, PM_PIPE_STATUS)?;
        let prev_flags = read::<u16>(pm, PM_PIPE_FLAGS)?;
        set(pm, PM_PIPE_STATUS, PIPE_STATUS_PROCESSED);
        set(pipe_desc, PD_PREV_PIPE, cur);
        set(pipe_desc, PD_CURRENT_PIPE, -1i16);

        if prev_status == PIPE_STATUS_OUT {
            if (prev_flags & PIPE_FLAG_LAST_OUT) != 0 {
                mark_session_completed(pipe_desc);
                return Ok(());
            }
            ((cur as i32) + 1, PIPE_FLAG_OUT)
        } else if prev_status == PIPE_STATUS_IN && (prev_flags & PIPE_FLAG_LAST_IN) != 0 {
            let stub_msg = read::<usize>(pm, PM_STUB_MSG)?;
            if stub_msg != session.stub_msg {
                return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
            }
            access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
            let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
            if msg_addr != session.msg_addr {
                return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
            }
            access(msg_addr, RPC_MSG_SIZE, true)?;
            let dispatch_buf = read::<usize>(pipe_desc, PD_DISPATCH_BUF)?;
            if read::<usize>(msg_addr, RPC_MSG_BUFFER)? != dispatch_buf {
                free_pipe_buffer_if_owned(stub_msg, msg_addr);
                set(msg_addr, RPC_MSG_BUFFER, dispatch_buf);
            }
            reset_to_dispatch_buffer(pipe_desc, stub_msg)?;
            if read::<i16>(pipe_desc, PD_OUT_PIPES)? == 0 {
                mark_session_completed(pipe_desc);
                return Ok(());
            }
            (0, PIPE_FLAG_OUT)
        } else {
            let next_flag = if prev_status == PIPE_STATUS_IN {
                PIPE_FLAG_IN
            } else {
                PIPE_FLAG_OUT
            };
            ((cur as i32) + 1, next_flag)
        }
    };

    let mut found: Option<i16> = None;
    for i in start_idx..(total as i32) {
        let i16_idx = i as i16;
        let pm = pipe_msg_at(pipe_msg_base, i16_idx, total)
            .map_err(|e| pipe_error(pipe_desc, e))?;
        access(pm, PIPE_MSG_SIZE, true)?;
        let flags = read::<u16>(pm, PM_PIPE_FLAGS)?;
        if (flags & target_flag) != 0 {
            let prev_pm_status = read::<u16>(pm, PM_PIPE_STATUS)?;
            set(pipe_desc, PD_CURRENT_PIPE, i16_idx);
            let status = if target_flag == PIPE_FLAG_IN {
                PIPE_STATUS_IN
            } else {
                PIPE_STATUS_OUT
            };
            set(pm, PM_PIPE_STATUS, status);
            if let Err(e) = call_helper1_for(
                pipe_desc,
                session.stub_msg,
                SLOT_INIT_PIPE_STATE_WITH_TYPE,
                pm as u64,
            ) {
                if accessible(pipe_desc, PIPE_DESC_SIZE, true) {
                    set(pipe_desc, PD_CURRENT_PIPE, -1i16);
                }
                if accessible(pm, PIPE_MSG_SIZE, true) {
                    set(pm, PM_PIPE_STATUS, prev_pm_status);
                }
                return Err(pipe_error(pipe_desc, e));
            }
            access(pipe_desc, PIPE_DESC_SIZE, true)?;
            access(pm, PIPE_MSG_SIZE, true)?;
            let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
            set(pipe_desc, PD_STATE_END_OF_PIPE, eop & !EOP_DONE);
            found = Some(i16_idx);
            break;
        }
    }

    let Some(active_idx) = found else {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    };

    let pm = pipe_msg_at(pipe_msg_base, active_idx, total)
        .map_err(|e| pipe_error(pipe_desc, e))?;
    let stub_msg = read::<usize>(pm, PM_STUB_MSG)?;
    if stub_msg != session.stub_msg {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    if read::<u8>(stub_msg, STUB_IS_CLIENT)? == 0
        && target_flag == PIPE_FLAG_OUT
        && (read::<u16>(pipe_desc, PD_FLAGS)? & PD_FLAG_SERVER_OUT_ALLOCED) == 0
    {
        let saved_handle = read::<usize>(stub_msg, STUB_SAVED_HANDLE)?;
        if let Err(e) = get_pipe_buffer_inner(stub_msg, 0x40, saved_handle) {
            set(pipe_desc, PD_CURRENT_PIPE, -1i16);
            set(pm, PM_PIPE_STATUS, PIPE_STATUS_NOT_PROCESSED);
            return Err(pipe_error(pipe_desc, e));
        }
        let f = read::<u16>(pipe_desc, PD_FLAGS)?;
        set(pipe_desc, PD_FLAGS, f | PD_FLAG_SERVER_OUT_ALLOCED);
    }
    Ok(())
}

unsafe fn mark_next_active_pipe(pipe_desc: usize) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    let spans = if let Some(session) = lookup_pipe_session(pipe_desc, 0) {
        [
            (session.stub_msg, STUB_MSG_MIN_SIZE),
            (pipe_desc, PIPE_DESC_SIZE),
            (session.msg_addr, RPC_MSG_SIZE),
        ]
    } else {
        [(pipe_desc, PIPE_DESC_SIZE), (0, 0), (0, 0)]
    };
    let _op_guard = ActiveOpGuard::enter(spans).map_err(|e| pipe_error(pipe_desc, e))?;
    mark_next_active_pipe_inner(pipe_desc)
}

// ---------------------------------------------------------------------------
// 5. NdrIsAppDoneWithPipes (retail RVA 0xaba28)
// ---------------------------------------------------------------------------

unsafe fn is_app_done_with_pipes(pipe_desc: usize) -> Result<()> {
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    let _op_guard = ActiveOpGuard::enter([(pipe_desc, PIPE_DESC_SIZE), (0, 0), (0, 0)])
        .map_err(|e| pipe_error(pipe_desc, e))?;
    let exc = read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)?;
    if exc != 0 {
        return Err(exc);
    }
    if read::<i16>(pipe_desc, PD_CURRENT_PIPE)? != -1 {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR));
    }
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    if total < 0 {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR));
    }
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    for i in 0..total {
        let pm = pipe_msg_at(pipe_msg_base, i, total)
            .map_err(|_| pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR))?;
        if !accessible(pm, PIPE_MSG_SIZE, false)
            || read::<u16>(pm, PM_PIPE_STATUS)? != PIPE_STATUS_PROCESSED
        {
            return Err(pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR));
        }
    }
    mark_session_completed(pipe_desc);
    Ok(())
}

// ---------------------------------------------------------------------------
// Element sizing, unmarshalling & streaming state machine
// ---------------------------------------------------------------------------

unsafe fn pipe_element_buffer_size(
    pipe_desc: usize,
    stub_msg: usize,
    buf: usize,
    ecount: u32,
) -> Result<()> {
    if ecount == 0 {
        return Ok(());
    }
    let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
    if elem_wire != 0 {
        let align = check_align_mask(read::<u32>(pipe_desc, PD_STATE_ELEM_ALIGN)?)
            .map_err(|e| pipe_error(pipe_desc, e))?;
        let rem = elem_wire & align;
        let pad = if rem != 0 { (align - rem) + 1 } else { 0 };
        let stride = elem_wire
            .checked_add(pad)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        let tail_bytes = (ecount - 1)
            .checked_mul(stride)
            .and_then(|v| v.checked_add(elem_wire))
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        let cur_len = read::<u32>(stub_msg, STUB_BUFFER_LENGTH)?;
        let Some(next_len) = cur_len.checked_add(tail_bytes) else {
            set(stub_msg, STUB_BUFFER_LENGTH, u32::MAX);
            return Err(pipe_error(pipe_desc, RPC_S_INVALID_BOUND));
        };
        set(stub_msg, STUB_BUFFER_LENGTH, next_len);
        if (next_len as i32) < 0 {
            return Err(pipe_error(pipe_desc, OUT_OF_MEMORY));
        }
    } else {
        let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
        let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
        let base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
        let pm = pipe_msg_at(base, cur, total).map_err(|e| pipe_error(pipe_desc, e))?;
        call_helper3_for(
            pipe_desc,
            stub_msg,
            SLOT_BUFFER_SIZE_TYPE,
            pm as u64,
            buf as u64,
            ecount as u64,
        )
        .map_err(|e| pipe_error(pipe_desc, e))?;
    }
    Ok(())
}

unsafe fn pipe_element_convert_and_unmarshal(
    pipe_desc: usize,
    stub_msg: usize,
    dst_ptr: &mut usize,
    count: u32,
    elems_read: &mut u32,
) -> Result<()> {
    if count != 0 {
        let block_copy = read::<u32>(pipe_desc, PD_STATE_BLOCK_COPY)? != 0;
        let elem_align = check_align_mask(read::<u32>(pipe_desc, PD_STATE_ELEM_ALIGN)?)
            .map_err(|e| pipe_error(pipe_desc, e))? as usize;
        let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
        let elem_mem = read::<u32>(pipe_desc, PD_STATE_ELEM_MEM_SIZE)?;
        let elem_pad = read::<u32>(pipe_desc, PD_STATE_ELEM_PAD)?;

        let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
        let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
        let base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
        let pm = pipe_msg_at(base, cur, total).map_err(|e| pipe_error(pipe_desc, e))?;

        call_helper2_for(
            pipe_desc,
            stub_msg,
            SLOT_CONVERT_TYPE,
            pm as u64,
            count as u64,
        )
        .map_err(|e| pipe_error(pipe_desc, e))?;

        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
        access(msg_addr, RPC_MSG_SIZE, false).map_err(|e| pipe_error(pipe_desc, e))?;
        let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
        let buf_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
        let buf_end = check_span(buf_base, buf_len).map_err(|e| pipe_error(pipe_desc, e))?;

        let cur_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
        if cur_buf < buf_base || cur_buf > buf_end {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        let aligned = align_up_usize(cur_buf, elem_align).map_err(|e| pipe_error(pipe_desc, e))?;
        if aligned > buf_end {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        set(stub_msg, STUB_BUFFER, aligned);

        let dst = *dst_ptr;
        if block_copy {
            let stride = elem_wire
                .checked_add(elem_pad)
                .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
            let wire_bytes = (count - 1)
                .checked_mul(stride)
                .and_then(|v| v.checked_add(elem_wire))
                .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?
                as usize;
            let next_buf = aligned
                .checked_add(wire_bytes)
                .filter(|&p| p <= buf_end)
                .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
            checked_copy(
                aligned,
                dst,
                wire_bytes,
                &[
                    (pipe_desc, PIPE_DESC_SIZE),
                    (stub_msg, STUB_MSG_MIN_SIZE),
                    (msg_addr, RPC_MSG_SIZE),
                    (pm, PIPE_MSG_SIZE),
                ],
            )
            .map_err(|e| pipe_error(pipe_desc, e))?;
            set(stub_msg, STUB_BUFFER, next_buf);
        } else {
            call_helper3_for(
                pipe_desc,
                stub_msg,
                SLOT_UNMARSHALL_TYPE,
                pm as u64,
                dst as u64,
                count as u64,
            )
            .map_err(|e| pipe_error(pipe_desc, e))?;
        }

        let advance = (count as usize)
            .checked_mul(elem_mem as usize)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        *dst_ptr = dst
            .checked_add(advance)
            .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
    }
    *elems_read = elems_read
        .checked_add(count)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
    Ok(())
}

/// Retail `NdrpReadPipeElementsFromBuffer` (`0xcb470`).
unsafe fn read_pipe_elements_from_buffer(
    pipe_desc: usize,
    stub_msg: usize,
    dst_ptr: &mut usize,
    mut remaining: u32,
    elems_read: &mut u32,
) -> Result<()> {
    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    let pm = pipe_msg_at(pipe_msg_base, cur, total).map_err(|e| pipe_error(pipe_desc, e))?;
    let has_tail = (call_helper0_for(pipe_desc, stub_msg, SLOT_HAS_CHUNK_TAIL)
        .map_err(|e| pipe_error(pipe_desc, e))?
        & 0xff)
        != 0;

    if remaining == 0 && (read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)? & EOP_PENDING_TAIL) == 0 {
        return Ok(());
    }

    for _ in 0..MAX_STATE_STEPS {
        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        let state = read::<u32>(pipe_desc, PD_STATE_CURRENT)?;
        match state {
            STATE_START => {
                set(pipe_desc, PD_STATE_PARTIAL_OFFSET, 0u32);
                let mut chunk_count: u32 = 0;
                let ok = (call_helper2_for(
                    pipe_desc,
                    stub_msg,
                    SLOT_UNMARSHALL_CHUNK_COUNTER,
                    pm as u64,
                    ptr::addr_of_mut!(chunk_count) as u64,
                )
                .map_err(|e| pipe_error(pipe_desc, e))?
                    & 0xff)
                    != 0;
                if !ok {
                    return Ok(());
                }
                access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
                set(pipe_desc, PD_STATE_ORIG_ELEMS, chunk_count);
                set(pipe_desc, PD_STATE_ELEMS_IN_CHUNK, chunk_count);
                if chunk_count == 0 {
                    if has_tail {
                        let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
                        set(pipe_desc, PD_STATE_END_OF_PIPE, eop | EOP_PENDING_TAIL);
                        set(pipe_desc, PD_STATE_CURRENT, STATE_VERIFY_TAIL);
                        continue;
                    } else {
                        let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
                        set(pipe_desc, PD_STATE_END_OF_PIPE, eop | EOP_DONE);
                        return Ok(());
                    }
                }
                let low = read::<i32>(pipe_desc, PD_STATE_LOW_LIMIT)?;
                let high = read::<i32>(pipe_desc, PD_STATE_HIGH_LIMIT)?;
                let signed_count = chunk_count as i32;
                if signed_count < low || signed_count > high {
                    return Err(pipe_error(pipe_desc, RPC_S_INVALID_BOUND));
                }
                set(pipe_desc, PD_STATE_CURRENT, STATE_COPY_ELEM);
            }
            STATE_COPY_ELEM => {
                let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
                access(msg_addr, RPC_MSG_SIZE, false).map_err(|e| pipe_error(pipe_desc, e))?;
                let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
                let buf_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
                let buf_end =
                    check_span(buf_base, buf_len).map_err(|e| pipe_error(pipe_desc, e))?;

                let orig_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
                if orig_buf < buf_base || orig_buf > buf_end {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                let elem_align_u32 =
                    check_align_mask(read::<u32>(pipe_desc, PD_STATE_ELEM_ALIGN)?)
                        .map_err(|e| pipe_error(pipe_desc, e))?;
                let elem_align = elem_align_u32 as usize;
                let aligned =
                    align_up_usize(orig_buf, elem_align).map_err(|e| pipe_error(pipe_desc, e))?;

                if aligned > buf_end {
                    set(stub_msg, STUB_BUFFER, orig_buf);
                    return Ok(());
                }
                set(stub_msg, STUB_BUFFER, aligned);
                let avail = buf_end - aligned;
                let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
                if elem_wire == 0 {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                if avail < elem_wire as usize {
                    if avail == 0 {
                        set(pipe_desc, PD_STATE_PARTIAL_OFFSET, 0u32);
                        return Ok(());
                    }
                    set(pipe_desc, PD_STATE_CURRENT, STATE_RETURN_PARTIAL);
                    continue;
                }
                if remaining == 0 {
                    return Ok(());
                }
                let rem = elem_wire & elem_align_u32;
                let pad = if rem != 0 {
                    (elem_align_u32 - rem) + 1
                } else {
                    0
                };
                let stride = (elem_wire as usize)
                    .checked_add(pad as usize)
                    .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
                let fit = (avail
                    .checked_add(pad as usize)
                    .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?
                    / stride)
                    .min(u32::MAX as usize) as u32;
                let elems_in_chunk = read::<u32>(pipe_desc, PD_STATE_ELEMS_IN_CHUNK)?;
                let to_read = fit.min(elems_in_chunk).min(remaining);
                let mut did_read: u32 = 0;
                pipe_element_convert_and_unmarshal(
                    pipe_desc,
                    stub_msg,
                    dst_ptr,
                    to_read,
                    &mut did_read,
                )?;
                remaining = remaining.saturating_sub(did_read);
                let new_chunk_rem = elems_in_chunk.saturating_sub(did_read);
                set(pipe_desc, PD_STATE_ELEMS_IN_CHUNK, new_chunk_rem);
                *elems_read = elems_read
                    .checked_add(did_read)
                    .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
                if new_chunk_rem == 0 {
                    set(
                        pipe_desc,
                        PD_STATE_CURRENT,
                        if has_tail { STATE_VERIFY_TAIL } else { STATE_START },
                    );
                    if remaining == 0 {
                        return Ok(());
                    }
                }
            }
            STATE_RETURN_PARTIAL => {
                let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
                access(msg_addr, RPC_MSG_SIZE, false).map_err(|e| pipe_error(pipe_desc, e))?;
                let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
                let buf_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
                let buf_end =
                    check_span(buf_base, buf_len).map_err(|e| pipe_error(pipe_desc, e))?;
                let cur_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
                if cur_buf < buf_base || cur_buf > buf_end {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                let avail = buf_end - cur_buf;
                set(pipe_desc, PD_STATE_PARTIAL_OFFSET, 0u32);
                set(pipe_desc, PD_STATE_PARTIAL_ALIGN, 0u32);
                if avail > 0 {
                    let align_off = cur_buf & 7;
                    let pb = read::<usize>(pipe_desc, PD_STATE_PARTIAL_BUF)?;
                    let pb_size = read::<u32>(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE)?;
                    if pb == 0 || !session_matches_partial_buf(pipe_desc, pb, pb_size) {
                        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                    }
                    let pb_cap = (pb_size as usize)
                        .checked_add(8)
                        .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                    let need_cap = align_off
                        .checked_add(avail)
                        .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                    if need_cap > pb_cap {
                        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                    }
                    let dst = pb
                        .checked_add(align_off)
                        .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                    let next_buf = cur_buf
                        .checked_add(avail)
                        .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                    let avail_u32 = u32::try_from(avail)
                        .map_err(|_| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                    checked_copy(
                        cur_buf,
                        dst,
                        avail,
                        &[
                            (pipe_desc, PIPE_DESC_SIZE),
                            (stub_msg, STUB_MSG_MIN_SIZE),
                            (msg_addr, RPC_MSG_SIZE),
                            (pm, PIPE_MSG_SIZE),
                        ],
                    )
                    .map_err(|e| pipe_error(pipe_desc, e))?;
                    set(stub_msg, STUB_BUFFER, next_buf);
                    set(pipe_desc, PD_STATE_PARTIAL_ALIGN, align_off as u32);
                    set(pipe_desc, PD_STATE_PARTIAL_OFFSET, avail_u32);
                }
                set(pipe_desc, PD_STATE_CURRENT, STATE_READ_PARTIAL);
                return Ok(());
            }
            STATE_READ_PARTIAL => {
                let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)? as usize;
                let partial_off = read::<u32>(pipe_desc, PD_STATE_PARTIAL_OFFSET)? as usize;
                let partial_align = read::<u32>(pipe_desc, PD_STATE_PARTIAL_ALIGN)? as usize;
                let pb = read::<usize>(pipe_desc, PD_STATE_PARTIAL_BUF)?;
                let pb_size = read::<u32>(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE)?;
                if partial_align > 7 || pb == 0 || !session_matches_partial_buf(pipe_desc, pb, pb_size)
                {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                let pb_cap = (pb_size as usize)
                    .checked_add(8)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                let pb_elem_end = partial_align
                    .checked_add(elem_wire)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                if elem_wire <= partial_off || pb_elem_end > pb_cap {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                let need = elem_wire - partial_off;
                let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
                access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
                let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
                let buf_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
                let buf_end =
                    check_span(buf_base, buf_len).map_err(|e| pipe_error(pipe_desc, e))?;
                let cur_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
                if cur_buf < buf_base || cur_buf > buf_end {
                    return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
                }
                let avail = buf_end - cur_buf;
                let tmp_base = pb
                    .checked_add(partial_align)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                let dst = tmp_base
                    .checked_add(partial_off)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;

                if need > avail {
                    if avail > 0 {
                        let next_buf = cur_buf
                            .checked_add(avail)
                            .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                        let next_off = partial_off
                            .checked_add(avail)
                            .and_then(|v| u32::try_from(v).ok())
                            .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                        checked_copy(
                            cur_buf,
                            dst,
                            avail,
                            &[
                                (pipe_desc, PIPE_DESC_SIZE),
                                (stub_msg, STUB_MSG_MIN_SIZE),
                                (msg_addr, RPC_MSG_SIZE),
                                (pm, PIPE_MSG_SIZE),
                            ],
                        )
                        .map_err(|e| pipe_error(pipe_desc, e))?;
                        set(stub_msg, STUB_BUFFER, next_buf);
                        set(pipe_desc, PD_STATE_PARTIAL_OFFSET, next_off);
                    }
                    return Ok(());
                }

                let next_buf = cur_buf
                    .checked_add(need)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
                checked_copy(
                    cur_buf,
                    dst,
                    need,
                    &[
                        (pipe_desc, PIPE_DESC_SIZE),
                        (stub_msg, STUB_MSG_MIN_SIZE),
                        (msg_addr, RPC_MSG_SIZE),
                        (pm, PIPE_MSG_SIZE),
                    ],
                )
                .map_err(|e| pipe_error(pipe_desc, e))?;
                set(stub_msg, STUB_BUFFER, next_buf);
                set(pipe_desc, PD_STATE_PARTIAL_OFFSET, elem_wire as u32);

                let tmp_end = tmp_base
                    .checked_add(elem_wire)
                    .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;

                // Save wire pointers in an RAII guard and unmarshal 1 element from PartialBuffer.
                let restore_guard = WirePointerRestoreGuard {
                    msg_addr,
                    stub_msg,
                    saved_rpc_buf: read::<usize>(msg_addr, RPC_MSG_BUFFER)?,
                    saved_rpc_len: read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?,
                    saved_stub_buf: read::<usize>(stub_msg, STUB_BUFFER)?,
                    saved_stub_start: read::<usize>(stub_msg, STUB_BUFFER_START)?,
                    saved_stub_end: read::<usize>(stub_msg, STUB_BUFFER_END)?,
                };

                set(msg_addr, RPC_MSG_BUFFER, tmp_base);
                set(msg_addr, RPC_MSG_BUFFER_LEN, elem_wire as u32);
                set(stub_msg, STUB_BUFFER, tmp_base);
                set(stub_msg, STUB_BUFFER_START, tmp_base);
                set(stub_msg, STUB_BUFFER_END, tmp_end);

                let mut tmp_read: u32 = 0;
                let unmarshal_res = pipe_element_convert_and_unmarshal(
                    pipe_desc,
                    stub_msg,
                    dst_ptr,
                    1,
                    &mut tmp_read,
                );
                drop(restore_guard);
                unmarshal_res?;

                remaining = remaining.saturating_sub(1);
                let new_chunk_rem =
                    read::<u32>(pipe_desc, PD_STATE_ELEMS_IN_CHUNK)?.saturating_sub(1);
                set(pipe_desc, PD_STATE_ELEMS_IN_CHUNK, new_chunk_rem);
                *elems_read = elems_read
                    .checked_add(1)
                    .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
                set(pipe_desc, PD_STATE_PARTIAL_OFFSET, 0u32);
                set(pipe_desc, PD_STATE_PARTIAL_ALIGN, 0u32);

                if new_chunk_rem == 0 {
                    set(
                        pipe_desc,
                        PD_STATE_CURRENT,
                        if has_tail { STATE_VERIFY_TAIL } else { STATE_START },
                    );
                    if remaining == 0 {
                        return Ok(());
                    }
                } else {
                    set(pipe_desc, PD_STATE_CURRENT, STATE_COPY_ELEM);
                }
            }
            STATE_VERIFY_TAIL => {
                set(pipe_desc, PD_STATE_PARTIAL_OFFSET, 0u32);
                let orig_elems = read::<u32>(pipe_desc, PD_STATE_ORIG_ELEMS)?;
                let ok = (call_helper2_for(
                    pipe_desc,
                    stub_msg,
                    SLOT_VERIFY_CHUNK_TAIL,
                    pm as u64,
                    orig_elems as u64,
                )
                .map_err(|e| pipe_error(pipe_desc, e))?
                    & 0xff)
                    != 0;
                if !ok {
                    return Ok(());
                }
                access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
                set(pipe_desc, PD_STATE_CURRENT, STATE_START);
                let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
                if (eop & EOP_PENDING_TAIL) != 0 {
                    set(
                        pipe_desc,
                        PD_STATE_END_OF_PIPE,
                        (eop & !EOP_PENDING_TAIL) | EOP_DONE,
                    );
                    return Ok(());
                }
            }
            _ => return Err(pipe_error(pipe_desc, BAD_STUB_DATA)),
        }
    }
    Err(pipe_error(pipe_desc, BAD_STUB_DATA))
}

/// Retail `NdrReadPipeElements` (`0xcab60`): returns `true` when end-of-pipe reached.
unsafe fn read_pipe_elements(
    pipe_desc: usize,
    stub_msg: usize,
    buf: usize,
    count_in_out: &mut u32,
) -> Result<bool> {
    let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
    if elem_wire == 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let session = lookup_pipe_session(pipe_desc, stub_msg)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    let pb_existing = read::<usize>(pipe_desc, PD_STATE_PARTIAL_BUF)?;
    let pb_size = read::<u32>(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE)?;
    if pb_existing == 0 || pb_size / elem_wire == 0 || !session_matches_partial_buf(pipe_desc, pb_existing, pb_size) {
        if pb_existing != 0 && !session_matches_partial_buf(pipe_desc, pb_existing, pb_size) {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        let alloc_size = elem_wire.max(0x40);
        let alloc_ctx = read::<usize>(pipe_desc, PD_ALLOC_CONTEXT)?;
        if alloc_ctx != session.alloc_ctx {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        let needed = alloc_size
            .checked_add(8)
            .ok_or_else(|| pipe_error(pipe_desc, OUT_OF_MEMORY))?;
        let pb = private_allocate(alloc_ctx, needed)
            .map_err(|_| pipe_error(pipe_desc, OUT_OF_MEMORY))?;
        let needed_usize = needed as usize;
        check_span(pb, needed_usize).map_err(|e| pipe_error(pipe_desc, e))?;
        if ranges_overlap(pb, needed_usize, pipe_desc, PIPE_DESC_SIZE)
            || ranges_overlap(pb, needed_usize, stub_msg, STUB_MSG_MIN_SIZE)
            || ranges_overlap(pb, needed_usize, session.msg_addr, RPC_MSG_SIZE)
        {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        set(pipe_desc, PD_STATE_PARTIAL_BUF, pb);
        set(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE, alloc_size);
        record_session_partial_buf(pipe_desc, pb, alloc_size);
    }

    let requested = *count_in_out;
    let mut remaining = requested;
    let mut elems_read: u32 = 0;
    let mut dst_cursor = buf;
    *count_in_out = 0;

    let mut completed_loop = false;
    for _ in 0..MAX_STATE_STEPS {
        let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
        if !((remaining > 0 && (eop & EOP_DONE) == 0) || (eop & EOP_PENDING_TAIL) != 0) {
            completed_loop = true;
            break;
        }
        let pd_flags = read::<u16>(pipe_desc, PD_FLAGS)?;
        if (pd_flags & PD_FLAG_PARTIAL_RECV_ACTIVE) == 0 {
            read_pipe_elements_from_buffer(
                pipe_desc,
                stub_msg,
                &mut dst_cursor,
                remaining,
                &mut elems_read,
            )?;
        }
        remaining = requested.saturating_sub(elems_read);
        let eop_after = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
        if (remaining == 0 || (eop_after & EOP_DONE) != 0) && (eop_after & EOP_PENDING_TAIL) == 0 {
            completed_loop = true;
            break;
        }
        if elems_read != 0 {
            completed_loop = true;
            break;
        }
        let mut recv_guard = PartialRecvActiveGuard::activate(pipe_desc)?;
        let req_bytes = read::<u32>(pipe_desc, PD_STATE_PARTIAL_BUF_SIZE)?;
        ndr_partial_receive(pipe_desc, stub_msg, req_bytes)?;
        if read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0
            && read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)? == ERROR_IO_PENDING
        {
            recv_guard.disarm();
            return Ok((read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)? & EOP_DONE) != 0);
        }
        drop(recv_guard);
    }
    if !completed_loop {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }

    *count_in_out = elems_read;
    Ok((read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)? & EOP_DONE) != 0)
}

// ---------------------------------------------------------------------------
// 6. NdrPipePull (retail RVA 0xca680)
// ---------------------------------------------------------------------------

unsafe fn pipe_pull(state: usize, buf: usize, esize: u32, ecount: usize) -> Result<()> {
    let (stub_msg, pipe_desc) = verify_pipe(state)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])
    .map_err(|e| pipe_error(pipe_desc, e))?;

    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let stream_owner = StreamOwner {
        stub_msg,
        pipe_desc,
        handle,
    };

    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    if cur == -1 {
        let prev = read::<i16>(pipe_desc, PD_PREV_PIPE)?;
        if prev >= 0 {
            if let Ok(prev_pm) = pipe_msg_at(pipe_msg_base, prev, total) {
                if state == prev_pm {
                    return Err(pipe_error(pipe_desc, RPC_X_PIPE_EMPTY));
                }
            }
        }
    }

    let status = read::<u16>(state, PM_PIPE_STATUS)?;
    if status == PIPE_STATUS_PROCESSED {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_EMPTY));
    }
    let is_client = read::<u8>(stub_msg, STUB_IS_CLIENT)? != 0;
    let expected_status = if is_client {
        PIPE_STATUS_OUT
    } else {
        PIPE_STATUS_IN
    };
    if cur == -1 || status != expected_status {
        return Err(pipe_error(pipe_desc, RPC_X_WRONG_PIPE_ORDER));
    }
    if esize == 0 {
        return Err(pipe_error(pipe_desc, INVALID_ARG));
    }
    if ecount == 0 || !accessible(ecount, 4, true) {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let elem_mem = read::<u32>(pipe_desc, PD_STATE_ELEM_MEM_SIZE)?;
    if elem_mem == 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let out_bytes = (esize as usize)
        .checked_mul(elem_mem as usize)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
    if buf == 0
        || check_span(buf, out_bytes).is_err()
        || !accessible(buf, out_bytes, true)
        || check_disjoint(&[
            (buf, out_bytes),
            (ecount, 4),
            (state, PIPE_MSG_SIZE),
            (pipe_desc, PIPE_DESC_SIZE),
            (stub_msg, STUB_MSG_MIN_SIZE),
            (msg_addr, RPC_MSG_SIZE),
        ])
        .is_err()
    {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }

    set(ecount, 0, 0u32);
    if (read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)? & EOP_DONE) != 0 {
        if let Err(e) = mark_next_active_pipe_inner(pipe_desc) {
            cleanup_owned_stream(msg_addr, stream_owner);
            return Err(e);
        }
        return Ok(());
    }

    let mut count = esize;
    let end_of_pipe = match read_pipe_elements(pipe_desc, stub_msg, buf, &mut count) {
        Ok(done) => done,
        Err(e) => {
            if e != ERROR_IO_PENDING && e != INVALID_BINDING {
                cleanup_owned_stream(msg_addr, stream_owner);
            }
            return Err(e);
        }
    };
    if read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0
        && read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)? == ERROR_IO_PENDING
    {
        return Ok(());
    }
    access(ecount, 4, true).map_err(|e| pipe_error(pipe_desc, e))?;
    set(ecount, 0, count);

    if end_of_pipe && count == 0 {
        // Retail 0xca75f..0xca78a: MIDL >= 6.0.1 server completion check.
        let stub_desc = read::<usize>(stub_msg, STUB_STUB_DESC)?;
        if stub_desc != 0 && accessible(stub_desc, STUB_DESC_MIDL_VERSION + 4, false) {
            let midl_ver = read::<u32>(stub_desc, STUB_DESC_MIDL_VERSION)?;
            let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
            if midl_ver >= 0x60001 && (rpc_flags & RPC_BUFFER_COMPLETE) == 0 && !is_client {
                cleanup_owned_stream(msg_addr, stream_owner);
                return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
            }
        }
        if let Err(e) = mark_next_active_pipe_inner(pipe_desc) {
            cleanup_owned_stream(msg_addr, stream_owner);
            return Err(e);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 7. NdrPipePush (retail RVA 0xca7c0)
// ---------------------------------------------------------------------------

unsafe fn marshal_pipe_chunk(
    pipe_desc: usize,
    stub_msg: usize,
    pm: usize,
    buf: usize,
    ecount: u32,
) -> Result<()> {
    let block_copy = read::<u32>(pipe_desc, PD_STATE_BLOCK_COPY)? != 0;
    let elem_align = check_align_mask(read::<u32>(pipe_desc, PD_STATE_ELEM_ALIGN)?)
        .map_err(|e| pipe_error(pipe_desc, e))?;
    let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
    let elem_mem = read::<u32>(pipe_desc, PD_STATE_ELEM_MEM_SIZE)?;
    let elem_pad = read::<u32>(pipe_desc, PD_STATE_ELEM_PAD)?;

    if ecount != 0 {
        let in_bytes = (ecount as usize)
            .checked_mul(elem_mem as usize)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        if buf == 0 || check_span(buf, in_bytes).is_err() || !accessible(buf, in_bytes, false) {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
    }

    let partial_buf_size = read::<u32>(pipe_desc, PD_PARTIAL_BUF_SIZE)?;
    set(stub_msg, STUB_BUFFER_LENGTH, partial_buf_size);
    call_helper1_for(
        pipe_desc,
        stub_msg,
        SLOT_BUFFER_SIZE_CHUNK_COUNTER,
        pm as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;

    let wire_bytes: u32 = if ecount != 0 {
        let cur_len = read::<u32>(stub_msg, STUB_BUFFER_LENGTH)?;
        let aligned = align_up_u32(cur_len, elem_align).map_err(|e| pipe_error(pipe_desc, e))?;
        set(stub_msg, STUB_BUFFER_LENGTH, aligned);

        if block_copy {
            let stride = elem_wire
                .checked_add(elem_pad)
                .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
            let total = (ecount - 1)
                .checked_mul(stride)
                .and_then(|v| v.checked_add(elem_wire))
                .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
            let Some(next_len) = aligned.checked_add(total) else {
                set(stub_msg, STUB_BUFFER_LENGTH, u32::MAX);
                return Err(pipe_error(pipe_desc, RPC_S_INVALID_BOUND));
            };
            set(stub_msg, STUB_BUFFER_LENGTH, next_len);
            total
        } else {
            pipe_element_buffer_size(pipe_desc, stub_msg, buf, ecount)?;
            0
        }
    } else {
        0
    };

    call_helper1_for(
        pipe_desc,
        stub_msg,
        SLOT_BUFFER_SIZE_CHUNK_TAIL,
        pm as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;
    get_partial_buffer_inner(stub_msg)?;
    call_helper2_for(
        pipe_desc,
        stub_msg,
        SLOT_MARSHALL_CHUNK_COUNTER,
        pm as u64,
        ecount as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;

    access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;

    if ecount != 0 {
        let buf_base = read::<usize>(msg_addr, RPC_MSG_BUFFER)?;
        let buf_cap = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)? as usize;
        let buf_end = check_span(buf_base, buf_cap).map_err(|e| pipe_error(pipe_desc, e))?;
        let cur_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
        if cur_buf < buf_base || cur_buf > buf_end {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        let align_mask = elem_align as usize;
        let aligned_buf =
            align_up_usize(cur_buf, align_mask).map_err(|e| pipe_error(pipe_desc, e))?;
        if aligned_buf > buf_end {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        set(stub_msg, STUB_BUFFER, aligned_buf);

        if block_copy {
            let n = wire_bytes as usize;
            let next_buf = aligned_buf
                .checked_add(n)
                .filter(|&p| p <= buf_end)
                .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
            checked_copy(
                buf,
                aligned_buf,
                n,
                &[
                    (pipe_desc, PIPE_DESC_SIZE),
                    (stub_msg, STUB_MSG_MIN_SIZE),
                    (msg_addr, RPC_MSG_SIZE),
                    (pm, PIPE_MSG_SIZE),
                ],
            )
            .map_err(|e| pipe_error(pipe_desc, e))?;
            set(stub_msg, STUB_BUFFER, next_buf);
        } else {
            call_helper3_for(
                pipe_desc,
                stub_msg,
                SLOT_MARSHALL_TYPE,
                pm as u64,
                buf as u64,
                ecount as u64,
            )
            .map_err(|e| pipe_error(pipe_desc, e))?;
        }
    }

    call_helper2_for(
        pipe_desc,
        stub_msg,
        SLOT_MARSHALL_CHUNK_TAIL,
        pm as u64,
        ecount as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;
    Ok(())
}

unsafe fn pipe_push(state: usize, buf: usize, ecount: u32) -> Result<()> {
    let (stub_msg, pipe_desc) = verify_pipe(state)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])
    .map_err(|e| pipe_error(pipe_desc, e))?;

    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let stream_owner = StreamOwner {
        stub_msg,
        pipe_desc,
        handle,
    };

    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    if cur == -1 {
        let prev = read::<i16>(pipe_desc, PD_PREV_PIPE)?;
        if prev >= 0 {
            if let Ok(prev_pm) = pipe_msg_at(pipe_msg_base, prev, total) {
                if state == prev_pm {
                    return Err(pipe_error(pipe_desc, RPC_X_PIPE_CLOSED));
                }
            }
        }
    }

    let status = read::<u16>(state, PM_PIPE_STATUS)?;
    if status == PIPE_STATUS_PROCESSED {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_CLOSED));
    }
    let is_client = read::<u8>(stub_msg, STUB_IS_CLIENT)? != 0;
    let expected_status = if is_client {
        PIPE_STATUS_IN
    } else {
        PIPE_STATUS_OUT
    };
    if cur == -1 || status != expected_status {
        return Err(pipe_error(pipe_desc, RPC_X_WRONG_PIPE_ORDER));
    }

    let pd_flags = read::<u16>(pipe_desc, PD_FLAGS)?;
    set(pipe_desc, PD_FLAGS, pd_flags | PD_FLAG_IN_PUSH);
    let _in_push_guard = InPushGuard(pipe_desc);

    let push_res: Result<()> = (|| {
        marshal_pipe_chunk(pipe_desc, stub_msg, state, buf, ecount)?;

        let pm_flags = read::<u16>(state, PM_PIPE_FLAGS)?;
        if is_client && ecount == 0 && (pm_flags & PIPE_FLAG_LAST_IN) != 0 {
            ndr_send(pipe_desc, stub_msg, false)?;
            set(pipe_desc, PD_PARTIAL_BUF_SIZE, 0u32);
            mark_next_active_pipe_inner(pipe_desc)?;
        } else {
            if !is_client && ecount == 0 {
                let f = read::<u16>(pipe_desc, PD_FLAGS)?;
                set(pipe_desc, PD_FLAGS, f | PD_FLAG_NO_BUFFER_CALL);
            }
            ndr_partial_send(pipe_desc, stub_msg)?;
            if ecount == 0 {
                mark_next_active_pipe_inner(pipe_desc)?;
            }
        }
        Ok(())
    })();

    if let Err(e) = push_res {
        if is_client && e != INVALID_BINDING {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        return Err(e);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 8. NdrPipeSendReceive (retail RVA 0xca9f4)
// ---------------------------------------------------------------------------

unsafe fn verified_client_callbacks(
    pipe_desc: usize,
    stub_msg: usize,
    pm: usize,
    for_in: bool,
) -> Result<ClientPipeCallbacks> {
    let session = lookup_pipe_session(pipe_desc, stub_msg)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    let cb = session
        .client_pipes
        .iter()
        .copied()
        .find(|c| c.pm == pm)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    let pipe_obj = read::<usize>(pm, PM_PIPE_OBJECT)?;
    if pipe_obj != cb.pipe_obj || !accessible(pipe_obj, GENERIC_PIPE_SIZE, false) {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    let alloc_now = read::<usize>(pipe_obj, GP_ALLOC)?;
    let state_now = read::<usize>(pipe_obj, GP_STATE)?;
    if alloc_now != cb.alloc || state_now != cb.state || !is_allowed_guest_callback(cb.alloc) {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    if for_in {
        if read::<usize>(pipe_obj, GP_PULL)? != cb.pull || !is_allowed_guest_callback(cb.pull) {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
    } else if read::<usize>(pipe_obj, GP_PUSH)? != cb.push || !is_allowed_guest_callback(cb.push) {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    Ok(cb)
}

unsafe fn push_pipe_for_client(stub_msg: usize, pipe_desc: usize) -> Result<()> {
    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    let pm = pipe_msg_at(pipe_msg_base, cur, total).map_err(|e| pipe_error(pipe_desc, e))?;
    access(pm, PIPE_MSG_SIZE, false).map_err(|e| pipe_error(pipe_desc, e))?;

    let cb = verified_client_callbacks(pipe_desc, stub_msg, pm, true)?;
    call_helper1_for(
        pipe_desc,
        stub_msg,
        SLOT_INIT_PIPE_STATE_WITH_TYPE,
        pm as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;

    access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    let elem_mem = read::<u32>(pipe_desc, PD_STATE_ELEM_MEM_SIZE)?;
    if elem_mem == 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let req_bytes = elem_mem.max(CLIENT_PIPE_CHUNK_HINT);

    for _ in 0..MAX_STATE_STEPS {
        if !is_allowed_guest_callback(cb.alloc) {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
        let mut elem_buf: usize = 0;
        let mut actual_bytes: u32 = 0;
        crate::call_guest8(
            cb.alloc,
            cb.state as u64,
            req_bytes as u64,
            ptr::addr_of_mut!(elem_buf) as u64,
            ptr::addr_of_mut!(actual_bytes) as u64,
            0,
            0,
            0,
            0,
        );
        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(pm, PIPE_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
        access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;

        if elem_buf == 0 {
            return Err(pipe_error(pipe_desc, OUT_OF_MEMORY));
        }
        let max_elems = actual_bytes / elem_mem;
        if max_elems == 0 {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }
        let buf_bytes = (max_elems as usize)
            .checked_mul(elem_mem as usize)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        if check_span(elem_buf, buf_bytes).is_err()
            || !accessible(elem_buf, buf_bytes, true)
            || check_disjoint(&[
                (elem_buf, buf_bytes),
                (pipe_desc, PIPE_DESC_SIZE),
                (stub_msg, STUB_MSG_MIN_SIZE),
                (msg_addr, RPC_MSG_SIZE),
                (pm, PIPE_MSG_SIZE),
            ])
            .is_err()
        {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }

        if !is_allowed_guest_callback(cb.pull) {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
        let mut pulled = max_elems;
        crate::call_guest8(
            cb.pull,
            cb.state as u64,
            elem_buf as u64,
            max_elems as u64,
            ptr::addr_of_mut!(pulled) as u64,
            0,
            0,
            0,
            0,
        );
        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(pm, PIPE_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        if pulled > max_elems {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }

        marshal_pipe_chunk(pipe_desc, stub_msg, pm, elem_buf, pulled)?;

        let pm_flags = read::<u16>(pm, PM_PIPE_FLAGS)?;
        if pulled == 0 && (pm_flags & PIPE_FLAG_LAST_IN) != 0 {
            return Ok(());
        }
        ndr_partial_send(pipe_desc, stub_msg)?;
        if pulled == 0 {
            return Ok(());
        }
    }
    Err(pipe_error(pipe_desc, BAD_STUB_DATA))
}

unsafe fn pull_pipe_for_client(stub_msg: usize, pipe_desc: usize) -> Result<()> {
    let cur = read::<i16>(pipe_desc, PD_CURRENT_PIPE)?;
    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    let pm = pipe_msg_at(pipe_msg_base, cur, total).map_err(|e| pipe_error(pipe_desc, e))?;
    access(pm, PIPE_MSG_SIZE, false).map_err(|e| pipe_error(pipe_desc, e))?;

    let cb = verified_client_callbacks(pipe_desc, stub_msg, pm, false)?;
    call_helper1_for(
        pipe_desc,
        stub_msg,
        SLOT_INIT_PIPE_STATE_WITH_TYPE,
        pm as u64,
    )
    .map_err(|e| pipe_error(pipe_desc, e))?;
    access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
    let eop = read::<u32>(pipe_desc, PD_STATE_END_OF_PIPE)?;
    set(pipe_desc, PD_STATE_END_OF_PIPE, eop & !EOP_DONE);

    let elem_mem = read::<u32>(pipe_desc, PD_STATE_ELEM_MEM_SIZE)?;
    let elem_wire = read::<u32>(pipe_desc, PD_STATE_ELEM_WIRE_SIZE)?;
    if elem_mem == 0 || elem_wire == 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }

    let hint_elems = if elem_wire < CLIENT_PIPE_CHUNK_HINT {
        CLIENT_PIPE_CHUNK_HINT / elem_wire
    } else {
        2
    };
    let req_bytes = hint_elems
        .checked_mul(elem_mem)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;

    for _ in 0..MAX_STATE_STEPS {
        if !is_allowed_guest_callback(cb.alloc) {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
        let mut elem_buf: usize = 0;
        let mut actual_bytes: u32 = 0;
        crate::call_guest8(
            cb.alloc,
            cb.state as u64,
            req_bytes as u64,
            ptr::addr_of_mut!(elem_buf) as u64,
            ptr::addr_of_mut!(actual_bytes) as u64,
            0,
            0,
            0,
            0,
        );
        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(pm, PIPE_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
        access(msg_addr, RPC_MSG_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;

        if elem_buf == 0 {
            return Err(pipe_error(pipe_desc, OUT_OF_MEMORY));
        }
        let max_elems = actual_bytes / elem_mem;
        if max_elems == 0 {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }
        let buf_bytes = (max_elems as usize)
            .checked_mul(elem_mem as usize)
            .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
        if check_span(elem_buf, buf_bytes).is_err()
            || !accessible(elem_buf, buf_bytes, true)
            || check_disjoint(&[
                (elem_buf, buf_bytes),
                (pipe_desc, PIPE_DESC_SIZE),
                (stub_msg, STUB_MSG_MIN_SIZE),
                (msg_addr, RPC_MSG_SIZE),
                (pm, PIPE_MSG_SIZE),
            ])
            .is_err()
        {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }

        let mut got = max_elems;
        let end_of_pipe = read_pipe_elements(pipe_desc, stub_msg, elem_buf, &mut got)?;
        if got > max_elems {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_BUFFER));
        }
        if !is_allowed_guest_callback(cb.push) {
            return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
        }
        crate::call_guest8(
            cb.push,
            cb.state as u64,
            elem_buf as u64,
            got as u64,
            0,
            0,
            0,
            0,
            0,
        );
        access(pipe_desc, PIPE_DESC_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        access(stub_msg, STUB_MSG_MIN_SIZE, true).map_err(|e| pipe_error(pipe_desc, e))?;
        if got == 0 {
            return Ok(());
        }
        if end_of_pipe {
            let tail_off = (got as usize)
                .checked_mul(elem_mem as usize)
                .ok_or_else(|| pipe_error(pipe_desc, RPC_S_INVALID_BOUND))?;
            let tail_ptr = elem_buf
                .checked_add(tail_off)
                .ok_or_else(|| pipe_error(pipe_desc, BAD_STUB_DATA))?;
            if !is_allowed_guest_callback(cb.push) {
                return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
            }
            crate::call_guest8(
                cb.push,
                cb.state as u64,
                tail_ptr as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            return Ok(());
        }
    }
    Err(pipe_error(pipe_desc, BAD_STUB_DATA))
}

unsafe fn pipe_send_receive(stub_msg: usize, pipe_desc: usize) -> Result<()> {
    access(stub_msg, STUB_MSG_MIN_SIZE, true)?;
    access(pipe_desc, PIPE_DESC_SIZE, true)?;
    let msg_addr = read::<usize>(stub_msg, STUB_RPC_MSG)?;
    access(msg_addr, RPC_MSG_SIZE, true)?;
    check_disjoint(&[
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])?;

    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (msg_addr, RPC_MSG_SIZE),
    ])
    .map_err(|e| pipe_error(pipe_desc, e))?;

    let session = lookup_pipe_session(pipe_desc, stub_msg)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    if session.msg_addr != msg_addr
        || read::<u16>(pipe_desc, PD_PIPE_VERSION)? != NDR_PIPE_VERSION
    {
        return Err(pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT));
    }
    if read::<u8>(stub_msg, STUB_IS_CLIENT)? == 0 || read::<usize>(stub_msg, STUB_ASYNC_MSG)? != 0 {
        return Err(pipe_error(pipe_desc, RPC_X_PIPE_DISCIPLINE_ERROR));
    }
    let exc = read::<i32>(pipe_desc, PD_PIPE_EXCEPTION)?;
    if exc != 0 {
        return Err(exc);
    }

    let handle = read::<usize>(msg_addr, RPC_MSG_HANDLE)?;
    let stream_owner = StreamOwner {
        stub_msg,
        pipe_desc,
        handle,
    };

    let total = read::<i16>(pipe_desc, PD_TOTAL_PIPES)?;
    let pipe_msg_base = read::<usize>(pipe_desc, PD_PIPE_MSG)?;
    if total != session.total_pipes || pipe_msg_base != session.pipe_msg_base || total < 0 {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }

    let run_res: Result<()> = (|| {
        if read::<i16>(pipe_desc, PD_IN_PIPES)? != 0 {
            ndr_partial_send(pipe_desc, stub_msg)?;
            for i in 0..total {
                let pm = pipe_msg_at(pipe_msg_base, i, total)
                    .map_err(|e| pipe_error(pipe_desc, e))?;
                access(pm, PIPE_MSG_SIZE, true)?;
                if (read::<u16>(pm, PM_PIPE_FLAGS)? & PIPE_FLAG_IN) != 0 {
                    set(pipe_desc, PD_CURRENT_PIPE, i);
                    set(pm, PM_PIPE_STATUS, PIPE_STATUS_IN);
                    push_pipe_for_client(stub_msg, pipe_desc)?;
                    set(pm, PM_PIPE_STATUS, PIPE_STATUS_PROCESSED);
                    set(pipe_desc, PD_PREV_PIPE, i);
                    set(pipe_desc, PD_CURRENT_PIPE, -1i16);
                }
            }
        }

        ndr_send(pipe_desc, stub_msg, false)?;
        set(pipe_desc, PD_PARTIAL_BUF_SIZE, 0u32);

        if read::<i16>(pipe_desc, PD_OUT_PIPES)? == 0 {
            let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
            set(msg_addr, RPC_MSG_FLAGS, rpc_flags & !RPC_BUFFER_EXTRA);
            ndr_receive(pipe_desc, stub_msg, 0, false)?;
        } else {
            ndr_partial_receive(pipe_desc, stub_msg, CLIENT_PIPE_CHUNK_HINT)?;
            let cur_buf = read::<usize>(stub_msg, STUB_BUFFER)?;
            let cur_len = read::<u32>(msg_addr, RPC_MSG_BUFFER_LEN)?;
            set(pipe_desc, PD_LAST_PARTIAL_BUF, cur_buf);
            set(pipe_desc, PD_LAST_PARTIAL_SIZE, cur_len);

            for i in 0..total {
                let pm = pipe_msg_at(pipe_msg_base, i, total)
                    .map_err(|e| pipe_error(pipe_desc, e))?;
                access(pm, PIPE_MSG_SIZE, true)?;
                if (read::<u16>(pm, PM_PIPE_FLAGS)? & PIPE_FLAG_OUT) != 0 {
                    set(pipe_desc, PD_CURRENT_PIPE, i);
                    set(pm, PM_PIPE_STATUS, PIPE_STATUS_OUT);
                    pull_pipe_for_client(stub_msg, pipe_desc)?;
                    set(pm, PM_PIPE_STATUS, PIPE_STATUS_PROCESSED);
                    set(pipe_desc, PD_PREV_PIPE, i);
                    set(pipe_desc, PD_CURRENT_PIPE, -1i16);
                }
            }

            let rpc_flags = read::<u32>(msg_addr, RPC_MSG_FLAGS)?;
            if (rpc_flags & RPC_BUFFER_COMPLETE) == 0 {
                set(msg_addr, RPC_MSG_FLAGS, rpc_flags | RPC_BUFFER_EXTRA);
                ndr_receive(pipe_desc, stub_msg, 0, false)?;
            }
        }
        Ok(())
    })();

    if let Err(e) = run_res {
        if e != INVALID_BINDING {
            cleanup_owned_stream(msg_addr, stream_owner);
        }
        if accessible(pipe_desc, PIPE_DESC_SIZE, true) {
            set(pipe_desc, PD_CURRENT_PIPE, -1i16);
        }
        mark_session_completed(pipe_desc);
        return Err(pipe_error(pipe_desc, e));
    }

    mark_session_completed(pipe_desc);
    Ok(())
}

// ---------------------------------------------------------------------------
// Internal non-exported Win64 callbacks installed by NdrPipesInitialize
// ---------------------------------------------------------------------------

unsafe fn pipe_alloc_impl(
    state: usize,
    bsize: u32,
    out_buf: usize,
    out_bcount: usize,
) -> Result<()> {
    let (stub_msg, pipe_desc) = verify_pipe(state)?;
    let _op_guard = ActiveOpGuard::enter([
        (stub_msg, STUB_MSG_MIN_SIZE),
        (pipe_desc, PIPE_DESC_SIZE),
        (0, 0),
    ])
    .map_err(|e| pipe_error(pipe_desc, e))?;

    if out_buf == 0
        || out_bcount == 0
        || !accessible(out_buf, 8, true)
        || !accessible(out_bcount, 4, true)
        || check_disjoint(&[
            (out_buf, 8),
            (out_bcount, 4),
            (pipe_desc, PIPE_DESC_SIZE),
            (state, PIPE_MSG_SIZE),
        ])
        .is_err()
    {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let session = lookup_pipe_session(pipe_desc, stub_msg)
        .ok_or_else(|| pipe_error(pipe_desc, RPC_X_INVALID_PIPE_OBJECT))?;
    let saved = read::<usize>(pipe_desc, PD_BUFFER_SAVE)?;
    if saved != 0 {
        let saved_len = read::<u32>(pipe_desc, PD_LENGTH_SAVE)?;
        if session.buffer_save != Some((saved, saved_len)) {
            return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
        }
        if saved_len >= bsize {
            set(out_bcount, 0, saved_len);
            set(out_buf, 0, saved);
            return Ok(());
        }
        set(pipe_desc, PD_BUFFER_SAVE, 0usize);
        set(pipe_desc, PD_LENGTH_SAVE, 0u32);
        record_session_buffer_save(pipe_desc, None);
    }
    let alloc_ctx = read::<usize>(pipe_desc, PD_ALLOC_CONTEXT)?;
    if alloc_ctx != session.alloc_ctx {
        return Err(pipe_error(pipe_desc, BAD_STUB_DATA));
    }
    let block = private_allocate(alloc_ctx, bsize)
        .map_err(|_| pipe_error(pipe_desc, OUT_OF_MEMORY))?;
    set(pipe_desc, PD_BUFFER_SAVE, block);
    set(pipe_desc, PD_LENGTH_SAVE, bsize);
    record_session_buffer_save(pipe_desc, Some((block, bsize)));
    set(out_bcount, 0, bsize);
    set(out_buf, 0, block);
    Ok(())
}

unsafe extern "win64" fn ndr_pipe_alloc(
    state: usize,
    bsize: u32,
    out_buf: usize,
    out_bcount: usize,
) {
    if let Err(code) = pipe_alloc_impl(state, bsize, out_buf, out_bcount) {
        raise_export(ndr_pipe_alloc as *const () as usize, "NdrPipeAlloc", code);
    }
}

unsafe extern "win64" fn ndr_async_pipe_alloc(
    state: usize,
    bsize: u32,
    out_buf: usize,
    out_bcount: usize,
) -> i32 {
    pipe_alloc_impl(state, bsize, out_buf, out_bcount)
        .err()
        .unwrap_or(OK)
}

unsafe extern "win64" fn ndr_async_pipe_pull(
    state: usize,
    buf: usize,
    esize: u32,
    ecount: usize,
) -> i32 {
    match pipe_pull(state, buf, esize, ecount) {
        Ok(()) => {
            if let Ok((_, pipe_desc)) = verify_pipe(state) {
                if read::<i32>(pipe_desc, PD_PIPE_EXCEPTION).unwrap_or(0) == ERROR_IO_PENDING {
                    set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
                    return ERROR_IO_PENDING;
                }
            }
            OK
        }
        Err(code) => code,
    }
}

unsafe extern "win64" fn ndr_async_pipe_push(state: usize, buf: usize, ecount: u32) -> i32 {
    pipe_push(state, buf, ecount).err().unwrap_or(OK)
}

// ---------------------------------------------------------------------------
// Public Win64 DLL exports (8 verified Ndr* pipe-family functions)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NdrGetPartialBuffer(stub_msg: usize) {
    if let Err(code) = get_partial_buffer(stub_msg) {
        raise_export(
            NdrGetPartialBuffer as *const () as usize,
            "NdrGetPartialBuffer",
            code,
        );
    }
}

pub unsafe extern "win64" fn NdrGetPipeBuffer(
    stub_msg: usize,
    buffer_length: u32,
    handle: usize,
) -> *mut u8 {
    match get_pipe_buffer(stub_msg, buffer_length, handle) {
        Ok(ptr) => ptr,
        Err(code) => {
            raise_export(
                NdrGetPipeBuffer as *const () as usize,
                "NdrGetPipeBuffer",
                code,
            );
            ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn NdrIsAppDoneWithPipes(pipe_desc: usize) {
    if let Err(code) = is_app_done_with_pipes(pipe_desc) {
        raise_export(
            NdrIsAppDoneWithPipes as *const () as usize,
            "NdrIsAppDoneWithPipes",
            code,
        );
    }
}

pub unsafe extern "win64" fn NdrMarkNextActivePipe(pipe_desc: usize) {
    if let Err(code) = mark_next_active_pipe(pipe_desc) {
        raise_export(
            NdrMarkNextActivePipe as *const () as usize,
            "NdrMarkNextActivePipe",
            code,
        );
    }
}

pub unsafe extern "win64" fn NdrPipePull(state: usize, buf: usize, esize: u32, ecount: usize) {
    if let Err(code) = pipe_pull(state, buf, esize, ecount) {
        raise_export(NdrPipePull as *const () as usize, "NdrPipePull", code);
    }
}

pub unsafe extern "win64" fn NdrPipePush(state: usize, buf: usize, ecount: u32) {
    if let Err(code) = pipe_push(state, buf, ecount) {
        raise_export(NdrPipePush as *const () as usize, "NdrPipePush", code);
    }
}

pub unsafe extern "win64" fn NdrPipeSendReceive(stub_msg: usize, pipe_desc: usize) {
    if let Err(code) = pipe_send_receive(stub_msg, pipe_desc) {
        raise_export(
            NdrPipeSendReceive as *const () as usize,
            "NdrPipeSendReceive",
            code,
        );
    }
}

pub unsafe extern "win64" fn NdrPipesInitialize(
    stub_msg: usize,
    pipe_helper: usize,
    alloc_ctx: usize,
) {
    if let Err(code) = pipes_initialize(stub_msg, pipe_helper, alloc_ctx) {
        raise_export(
            NdrPipesInitialize as *const () as usize,
            "NdrPipesInitialize",
            code,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_EXECUTE_READ, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::rpcrt4::{
        RpcBindingFree, RpcBindingFromStringBindingA, RpcMgmtStopServerListening,
        RpcMgmtWaitServerListen, RpcServerListen, RpcServerRegisterIf, RpcServerUnregisterIf,
        RpcServerUseProtseqEpA,
    };
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    const TEST_PAGE_STRIDE: usize = 0x4000;
    const ALLOCA_LIST_BLINK: usize = 0x10;

    /// Helper layout mirrored by our native mock `NDR_PIPE_HELPER` dispatcher.
    /// Offsets:
    ///   +0x00: vtable_ptr
    ///   +0x08: stub_msg
    ///   +0x10: param_idx (u32)
    ///   +0x14: param_count (u32)
    ///   +0x18: param_flags ([u16; 4])
    ///   +0x20: param_args ([usize; 4])
    ///   +0x40: elem_align (u32), elem_wire (u32), elem_mem (u32), elem_pad (u32)
    ///   +0x50: block_copy (u32), has_tail (u32), low_limit (i32), high_limit (i32)
    ///   +0x60: pipe_desc ([u8; PIPE_DESC_SIZE])
    const MH_SIZE: usize = 0x60 + PIPE_DESC_SIZE;
    const MH_STUB: usize = 0x08;
    const MH_IDX: usize = 0x10;
    const MH_COUNT: usize = 0x14;
    const MH_FLAGS: usize = 0x18;
    const MH_ARGS: usize = 0x20;
    const MH_ALIGN: usize = 0x40;
    const MH_WIRE: usize = 0x44;
    const MH_MEM: usize = 0x48;
    const MH_PAD: usize = 0x4c;
    const MH_BLOCK_COPY: usize = 0x50;
    const MH_HAS_TAIL: usize = 0x54;
    const MH_LOW: usize = 0x58;
    const MH_HIGH: usize = 0x5c;
    const MH_DESC: usize = 0x60;

    static CODE_PAGE: AtomicUsize = AtomicUsize::new(0);
    // Test server dispatch hook & client pipe state pointers
    static SERVER_STUB_DESC: AtomicUsize = AtomicUsize::new(0);
    static SERVER_HELPER_VTABLE: AtomicUsize = AtomicUsize::new(0);
    static SERVER_SUM_OUT: AtomicUsize = AtomicUsize::new(0);
    // Reentrancy regression hook controls
    static REENTER_MODE: AtomicUsize = AtomicUsize::new(0);
    static REENTER_ARG0: AtomicUsize = AtomicUsize::new(0);
    static REENTER_ARG1: AtomicUsize = AtomicUsize::new(0);
    static REENTER_RC: AtomicI32 = AtomicI32::new(0);

    const REENTER_NONE: usize = 0;
    const REENTER_MARK_NEXT: usize = 1;
    const REENTER_PUSH_CLEARED_FLAG: usize = 2;
    const REENTER_PULL: usize = 3;
    const REENTER_SEND_RECV: usize = 4;

    struct ReenterGuard;
    impl Drop for ReenterGuard {
        fn drop(&mut self) {
            REENTER_MODE.store(REENTER_NONE, Ordering::SeqCst);
            REENTER_ARG0.store(0, Ordering::SeqCst);
            REENTER_ARG1.store(0, Ordering::SeqCst);
            REENTER_RC.store(0, Ordering::SeqCst);
        }
    }

    fn staged_stream_stats() -> (usize, usize) {
        let table = defer_lock(&PIPE_STREAMS);
        (table.streams.len(), table.total_bytes)
    }

    fn active_op_count() -> usize {
        defer_lock(&ACTIVE_OPS).ops.len()
    }

    // Slot dispatch offsets within CODE_PAGE (each +16 bytes)
    const FN_HELPER_BASE: usize = 0; // 0..18
    const FN_CLIENT_ALLOC: usize = 20;
    const FN_CLIENT_PULL: usize = 21;
    const FN_CLIENT_PUSH: usize = 22;
    const FN_SERVER_DISPATCH: usize = 23;
    const FN_SERVER_EPV: usize = 24;

    unsafe fn free_alloca_list(alloc_ctx: usize) {
        let head = alloc_ctx + ALLOCA_LIST_FLINK;
        let mut cur = read::<usize>(alloc_ctx, ALLOCA_LIST_FLINK).unwrap_or(head);
        while cur != 0 && cur != head {
            let next = read::<usize>(cur, 0).unwrap_or(head);
            I_RpcBCacheFree(cur as *mut std::ffi::c_void);
            cur = next;
        }
        set(alloc_ctx, ALLOCA_LIST_FLINK, head);
        set(alloc_ctx, ALLOCA_LIST_BLINK, head);
        set(alloc_ctx, ALLOCA_BLOCK_PTR, 0usize);
        set(alloc_ctx, ALLOCA_BYTES_REM, 0usize);
    }

    unsafe fn init_alloca(alloc_ctx: usize) {
        let head = alloc_ctx + ALLOCA_LIST_FLINK;
        set(alloc_ctx, ALLOCA_BLOCK_PTR, 0usize);
        set(alloc_ctx, ALLOCA_LIST_FLINK, head);
        set(alloc_ctx, ALLOCA_LIST_BLINK, head);
        set(alloc_ctx, ALLOCA_BYTES_REM, 0usize);
    }

    #[repr(C)]
    struct ClientPipeState {
        in_chunks: &'static [&'static [u32]],
        in_idx: usize,
        out_elems: Vec<u32>,
        out_eof_seen: bool,
        scratch: Vec<u8>,
    }

    unsafe fn mock_dispatch(
        target: u64,
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let base = CODE_PAGE.load(Ordering::SeqCst);
        let id = ((target as usize).saturating_sub(base)) / 16;
        match id {
            // Helper vtable slots 0..18
            SLOT_GET_PIPE_DESC => (a0 as usize + MH_DESC) as u64,
            SLOT_INIT_PARAM_ENUM => {
                set(a0 as usize, MH_IDX, 0u32);
                u64::from(read::<u32>(a0 as usize, MH_COUNT).unwrap() > 0)
            }
            SLOT_GOTO_NEXT_PARAM => {
                let next = read::<u32>(a0 as usize, MH_IDX).unwrap() + 1;
                let count = read::<u32>(a0 as usize, MH_COUNT).unwrap();
                if next < count {
                    set(a0 as usize, MH_IDX, next);
                    1
                } else {
                    0
                }
            }
            SLOT_GET_PARAM_PIPE_FLAGS => {
                let idx = read::<u32>(a0 as usize, MH_IDX).unwrap() as usize;
                read::<u16>(a0 as usize, MH_FLAGS + idx * 2).unwrap() as u64
            }
            SLOT_GET_PARAM_TYPE_FORMAT => 0x1000,
            SLOT_GET_PARAM_ARGUMENT => {
                let idx = read::<u32>(a0 as usize, MH_IDX).unwrap() as usize;
                read::<usize>(a0 as usize, MH_ARGS + idx * 8).unwrap() as u64
            }
            SLOT_INIT_PIPE_STATE_WITH_TYPE => {
                let h = a0 as usize;
                let desc = h + MH_DESC;
                set(desc, PD_STATE_ELEM_ALIGN, read::<u32>(h, MH_ALIGN).unwrap());
                set(desc, PD_STATE_ELEM_WIRE_SIZE, read::<u32>(h, MH_WIRE).unwrap());
                set(desc, PD_STATE_ELEM_MEM_SIZE, read::<u32>(h, MH_MEM).unwrap());
                set(desc, PD_STATE_ELEM_PAD, read::<u32>(h, MH_PAD).unwrap());
                set(desc, PD_STATE_BLOCK_COPY, read::<u32>(h, MH_BLOCK_COPY).unwrap());
                set(desc, PD_STATE_LOW_LIMIT, read::<i32>(h, MH_LOW).unwrap());
                set(desc, PD_STATE_HIGH_LIMIT, read::<i32>(h, MH_HIGH).unwrap());
                if REENTER_MODE.load(Ordering::SeqCst) == REENTER_MARK_NEXT {
                    let rc = mark_next_active_pipe(desc).err().unwrap_or(OK);
                    REENTER_RC.store(rc, Ordering::SeqCst);
                }
                0
            }
            SLOT_BUFFER_SIZE_CHUNK_COUNTER => {
                let stub = read::<usize>(a1 as usize, PM_STUB_MSG).unwrap();
                let len = (read::<u32>(stub, STUB_BUFFER_LENGTH).unwrap() + 3) & !3;
                set(stub, STUB_BUFFER_LENGTH, len + 4);
                0
            }
            SLOT_UNMARSHALL_CHUNK_COUNTER => {
                let stub = read::<usize>(a1 as usize, PM_STUB_MSG).unwrap();
                let msg = read::<usize>(stub, STUB_RPC_MSG).unwrap();
                let orig = read::<usize>(stub, STUB_BUFFER).unwrap();
                let aligned = (orig + 3) & !3;
                let end = read::<usize>(msg, RPC_MSG_BUFFER).unwrap()
                    + read::<u32>(msg, RPC_MSG_BUFFER_LEN).unwrap() as usize;
                if aligned + 4 > end {
                    set(stub, STUB_BUFFER, orig);
                    return 0;
                }
                let val = read::<u32>(aligned, 0).unwrap();
                set(stub, STUB_BUFFER, aligned + 4);
                set(a2 as usize, 0, val);
                1
            }
            SLOT_MARSHALL_CHUNK_COUNTER => {
                let stub = read::<usize>(a1 as usize, PM_STUB_MSG).unwrap();
                let aligned = (read::<usize>(stub, STUB_BUFFER).unwrap() + 3) & !3;
                set(aligned, 0, a2 as u32);
                set(stub, STUB_BUFFER, aligned + 4);
                if REENTER_MODE.load(Ordering::SeqCst) == REENTER_PUSH_CLEARED_FLAG {
                    // Malicious guest clears PD_FLAG_IN_PUSH in pipe_desc and tries to re-enter pipe_push.
                    let desc = REENTER_ARG0.load(Ordering::SeqCst);
                    let f = read::<u16>(desc, PD_FLAGS).unwrap();
                    set(desc, PD_FLAGS, f & !PD_FLAG_IN_PUSH);
                    let rc = pipe_push(a1 as usize, 0, 0).err().unwrap_or(OK);
                    REENTER_RC.store(rc, Ordering::SeqCst);
                    set(desc, PD_PIPE_EXCEPTION, 0i32);
                }
                0
            }
            SLOT_CONVERT_TYPE => {
                if REENTER_MODE.load(Ordering::SeqCst) == REENTER_PULL {
                    let desc = REENTER_ARG0.load(Ordering::SeqCst);
                    let mut out_val = [0u32; 1];
                    let mut got = 0u32;
                    let rc = pipe_pull(
                        a1 as usize,
                        out_val.as_mut_ptr() as usize,
                        1,
                        ptr::addr_of_mut!(got) as usize,
                    )
                    .err()
                    .unwrap_or(OK);
                    REENTER_RC.store(rc, Ordering::SeqCst);
                    set(desc, PD_PIPE_EXCEPTION, 0i32);
                }
                0
            }
            SLOT_BUFFER_SIZE_CHUNK_TAIL
            | SLOT_MARSHALL_CHUNK_TAIL
            | SLOT_MARSHALL_TYPE
            | SLOT_UNMARSHALL_TYPE
            | SLOT_BUFFER_SIZE_TYPE => 0,
            SLOT_VERIFY_CHUNK_TAIL => 1,
            SLOT_HAS_CHUNK_TAIL => u64::from(read::<u32>(a0 as usize, MH_HAS_TAIL).unwrap() != 0),
            FN_CLIENT_ALLOC => {
                let st = &mut *(a0 as *mut ClientPipeState);
                let sz = (a1 as usize).max(16);
                st.scratch.resize(sz, 0);
                set(a2 as usize, 0, st.scratch.as_mut_ptr() as usize);
                set(a3 as usize, 0, sz as u32);
                0
            }
            FN_CLIENT_PULL => {
                if REENTER_MODE.load(Ordering::SeqCst) == REENTER_SEND_RECV {
                    let s = REENTER_ARG0.load(Ordering::SeqCst);
                    let d = REENTER_ARG1.load(Ordering::SeqCst);
                    let rc = pipe_send_receive(s, d).err().unwrap_or(OK);
                    REENTER_RC.store(rc, Ordering::SeqCst);
                    set(d, PD_PIPE_EXCEPTION, 0i32);
                }
                let st = &mut *(a0 as *mut ClientPipeState);
                let dst = a1 as *mut u32;
                let max_e = a2 as usize;
                if st.in_idx < st.in_chunks.len() {
                    let src = st.in_chunks[st.in_idx];
                    let n = src.len().min(max_e);
                    for i in 0..n {
                        dst.add(i).write_unaligned(src[i]);
                    }
                    st.in_idx += 1;
                    set(a3 as usize, 0, n as u32);
                } else {
                    set(a3 as usize, 0, 0u32);
                }
                0
            }
            FN_CLIENT_PUSH => {
                let st = &mut *(a0 as *mut ClientPipeState);
                let src = a1 as *const u32;
                let n = a2 as usize;
                if n == 0 {
                    st.out_eof_seen = true;
                } else {
                    for i in 0..n {
                        st.out_elems.push(src.add(i).read_unaligned());
                    }
                }
                0
            }
            FN_SERVER_DISPATCH => {
                // Full authentic server pipe handler running inside transport::Route::dispatch!
                let msg = a0 as usize;
                let stub_desc = SERVER_STUB_DESC.load(Ordering::SeqCst);
                let vtbl = SERVER_HELPER_VTABLE.load(Ordering::SeqCst);

                let mut stub_buf = [0u8; 0x190];
                let stub = stub_buf.as_mut_ptr() as usize;
                let mut proc_ctx = [0u8; PROC_CTX_MIN_SIZE];
                let mut alloc_ctx = [0u8; ALLOCA_CTX_SIZE];
                init_alloca(alloc_ctx.as_mut_ptr() as usize);

                // Initialize server stub message
                stub::initialize(msg, stub, stub_desc, None).unwrap();
                let handle = read::<usize>(msg, RPC_MSG_HANDLE).unwrap();
                set(stub, STUB_SAVED_HANDLE, handle);
                set(stub, STUB_CONTEXT, proc_ctx.as_mut_ptr() as usize);
                // Mark complete local message on server RPC_MESSAGE
                let rf = read::<u32>(msg, RPC_MSG_FLAGS).unwrap();
                set(msg, RPC_MSG_FLAGS, rf | RPC_BUFFER_COMPLETE);

                // Read leading non-pipe [in] u32 multiplier
                let cur = read::<usize>(stub, STUB_BUFFER).unwrap();
                let mult = read::<u32>(cur, 0).unwrap();
                set(stub, STUB_BUFFER, cur + 4);

                let mut in_pipe_slot: usize = 0;
                let mut out_pipe_slot: usize = 0;
                let mut helper_buf = [0u8; MH_SIZE];
                let h = helper_buf.as_mut_ptr() as usize;
                set(h, 0, vtbl);
                set(h, MH_STUB, stub);
                set(h, MH_COUNT, 2u32);
                set(h, MH_FLAGS, PIPE_FLAG_IN);
                set(h, MH_FLAGS + 2, PIPE_FLAG_OUT | PIPE_FLAG_REF);
                set(h, MH_ARGS, ptr::addr_of_mut!(in_pipe_slot) as usize);
                set(h, MH_ARGS + 8, ptr::addr_of_mut!(out_pipe_slot) as usize);
                set(h, MH_ALIGN, 3u32);
                set(h, MH_WIRE, 4u32);
                set(h, MH_MEM, 4u32);
                set(h, MH_PAD, 0u32);
                set(h, MH_BLOCK_COPY, 1u32);
                set(h, MH_HAS_TAIL, 0u32);
                set(h, MH_LOW, 0i32);
                set(h, MH_HIGH, 0x00ff_ffffi32);

                pipes_initialize(stub, h, alloc_ctx.as_mut_ptr() as usize).unwrap();
                let pipe_desc = h + MH_DESC;
                mark_next_active_pipe(pipe_desc).unwrap();

                // Pull all [in] pipe chunks via NdrPipePull
                let in_state = read::<usize>(in_pipe_slot, GP_STATE).unwrap();
                let mut acc: Vec<u32> = Vec::new();
                let mut tmp = [0u32; 4];
                loop {
                    let mut got: u32 = 0;
                    pipe_pull(
                        in_state,
                        tmp.as_mut_ptr() as usize,
                        tmp.len() as u32,
                        ptr::addr_of_mut!(got) as usize,
                    )
                    .unwrap();
                    if got == 0 {
                        break;
                    }
                    acc.extend_from_slice(&tmp[..got as usize]);
                }

                // Push transformed elements in two chunks + 0-EOF via NdrPipePush
                let out_state = read::<usize>(out_pipe_slot, GP_STATE).unwrap();
                let transformed: Vec<u32> = acc.iter().map(|v| v.wrapping_mul(mult)).collect();
                let sum: u32 = transformed.iter().fold(0u32, |a, &b| a.wrapping_add(b));
                SERVER_SUM_OUT.store(sum as usize, Ordering::SeqCst);

                let mid = transformed.len() / 2;
                if mid > 0 {
                    pipe_push(out_state, transformed.as_ptr() as usize, mid as u32).unwrap();
                }
                if transformed.len() > mid {
                    pipe_push(
                        out_state,
                        transformed[mid..].as_ptr() as usize,
                        (transformed.len() - mid) as u32,
                    )
                    .unwrap();
                }
                pipe_push(out_state, 0, 0).unwrap();

                is_app_done_with_pipes(pipe_desc).unwrap();

                // Marshal trailing non-pipe [out] u32 checksum after out-pipe EOF
                let pbs = read::<u32>(pipe_desc, PD_PARTIAL_BUF_SIZE).unwrap();
                set(stub, STUB_BUFFER_LENGTH, pbs + 4);
                get_partial_buffer(stub).unwrap();
                let out_cur = read::<usize>(stub, STUB_BUFFER).unwrap();
                set(out_cur, 0, sum);
                let out_base = read::<usize>(msg, RPC_MSG_BUFFER).unwrap();
                set(stub, STUB_BUFFER, out_cur + 4);
                set(msg, RPC_MSG_BUFFER_LEN, (out_cur + 4 - out_base) as u32);

                free_alloca_list(alloc_ctx.as_mut_ptr() as usize);
                0
            }
            _ => 0,
        }
    }

    #[test]
    fn ndr_pipe_lifecycle_end_to_end_unaligned_and_errors() {
        unsafe {
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            CODE_PAGE.store(code, Ordering::SeqCst);
            let _disp = crate::tests::install_test_guest_dispatcher(Some(mock_dispatch));

            let mut vtable = [0usize; HELPER_VTABLE_SLOTS];
            for (i, slot) in vtable.iter_mut().enumerate() {
                *slot = code + (FN_HELPER_BASE + i) * 16;
            }
            SERVER_HELPER_VTABLE.store(vtable.as_ptr() as usize, Ordering::SeqCst);

            // Build RPC_SERVER_INTERFACE & RPC_CLIENT_INTERFACE for local ncalrpc
            let dispatch_fns = [code + FN_SERVER_DISPATCH * 16];
            let dispatch_table: [usize; 3] = [1, dispatch_fns.as_ptr() as usize, 0];
            let epv_fns = [code + FN_SERVER_EPV * 16];
            let mut iface = [0u8; 96];
            let if_ptr = iface.as_mut_ptr() as usize;
            set(if_ptr, 0, 96u32);
            let if_id: [u8; 20] = [
                0x10, 0x11, 0x00, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x11, 0x22, 0x33, 0x44, 0x55,
                0x66, 0x77, 0x88, 1, 0, 0, 0,
            ];
            set(if_ptr, 4, if_id);
            set(if_ptr, 24, ndr::convert::NDR32);
            set(if_ptr, 48, dispatch_table.as_ptr() as usize);
            set(if_ptr, 72, epv_fns.as_ptr() as usize);

            let mut stub_desc = [0u8; 96];
            let sd_ptr = stub_desc.as_mut_ptr() as usize;
            set(sd_ptr, 0, if_ptr);
            set(sd_ptr, STUB_DESC_MIDL_VERSION, 0x60001u32);
            SERVER_STUB_DESC.store(sd_ptr, Ordering::SeqCst);

            assert_eq!(RpcServerRegisterIf(if_ptr as _, ptr::null(), ptr::null()), OK);
            assert_eq!(
                RpcServerUseProtseqEpA(
                    b"ncalrpc\0".as_ptr(),
                    10,
                    b"rpc110_unit_ep\0".as_ptr(),
                    ptr::null(),
                ),
                OK
            );
            let listen_rc = RpcServerListen(1, 10, 1);
            assert!(listen_rc == OK || listen_rc == 1713);

            let mut binding_handle: usize = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(
                    b"ncalrpc:[rpc110_unit_ep]\0".as_ptr(),
                    &mut binding_handle,
                ),
                OK
            );

            // Odd-aligned (+1 byte) client MIDL_STUB_MESSAGE, RPC_MESSAGE,
            // NDR_PROC_CONTEXT, NDR_ALLOCA_CONTEXT, and helper!
            let mut msg_raw = [0u8; RPC_MSG_SIZE + 1];
            let mut stub_raw = [0u8; 0x190 + 1];
            let mut ctx_raw = [0u8; PROC_CTX_MIN_SIZE + 1];
            let mut alloca_raw = [0u8; ALLOCA_CTX_SIZE + 1];
            let mut helper_raw = [0u8; MH_SIZE + 1];
            let msg = msg_raw.as_mut_ptr().add(1) as usize;
            let stub = stub_raw.as_mut_ptr().add(1) as usize;
            let ctx = ctx_raw.as_mut_ptr().add(1) as usize;
            let alloca = alloca_raw.as_mut_ptr().add(1) as usize;
            let helper = helper_raw.as_mut_ptr().add(1) as usize;
            init_alloca(alloca);

            stub::initialize(msg, stub, sd_ptr, Some(0)).unwrap();
            set(stub, STUB_CONTEXT, ctx);

            static CHUNKS: &[&[u32]] = &[&[10, 20, 30], &[40, 50]];
            let mut cstate = ClientPipeState {
                in_chunks: CHUNKS,
                in_idx: 0,
                out_elems: Vec::new(),
                out_eof_seen: false,
                scratch: Vec::new(),
            };
            let mut client_in_pipe = [
                code + FN_CLIENT_PULL * 16,
                code + FN_CLIENT_PUSH * 16,
                code + FN_CLIENT_ALLOC * 16,
                ptr::addr_of_mut!(cstate) as usize,
            ];
            let mut client_out_pipe = [
                code + FN_CLIENT_PULL * 16,
                code + FN_CLIENT_PUSH * 16,
                code + FN_CLIENT_ALLOC * 16,
                ptr::addr_of_mut!(cstate) as usize,
            ];
            let mut in_arg = client_in_pipe.as_mut_ptr() as usize;
            let mut out_arg = client_out_pipe.as_mut_ptr() as usize;

            set(helper, 0, vtable.as_ptr() as usize);
            set(helper, MH_STUB, stub);
            set(helper, MH_COUNT, 2u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_FLAGS + 2, PIPE_FLAG_OUT | PIPE_FLAG_REF);
            set(helper, MH_ARGS, ptr::addr_of_mut!(in_arg) as usize);
            set(helper, MH_ARGS + 8, ptr::addr_of_mut!(out_arg) as usize);
            set(helper, MH_ALIGN, 3u32);
            set(helper, MH_WIRE, 4u32);
            set(helper, MH_MEM, 4u32);
            set(helper, MH_PAD, 0u32);
            set(helper, MH_BLOCK_COPY, 1u32);
            set(helper, MH_HAS_TAIL, 0u32);
            set(helper, MH_LOW, 0i32);
            set(helper, MH_HIGH, 0x00ff_ffffi32);

            // 1. NdrPipesInitialize + NdrGetPipeBuffer + NdrPipeSendReceive
            pipes_initialize(stub, helper, alloca).unwrap();
            let pipe_desc = helper + MH_DESC;
            assert_eq!(read::<u16>(pipe_desc, PD_PIPE_VERSION), Ok(NDR_PIPE_VERSION));
            assert_eq!(read::<i16>(pipe_desc, PD_IN_PIPES), Ok(1));
            assert_eq!(read::<i16>(pipe_desc, PD_OUT_PIPES), Ok(1));

            let wire_buf = get_pipe_buffer(stub, 4, binding_handle).unwrap();
            assert!(!wire_buf.is_null());
            assert_eq!(
                read::<u32>(msg, RPC_MSG_FLAGS).unwrap() & (RPC_BUFFER_PARTIAL | RPC_BUFFER_COMPLETE),
                RPC_BUFFER_PARTIAL
            );
            // Leading non-pipe [in] multiplier = 3
            set(wire_buf as usize, 0, 3u32);
            set(stub, STUB_BUFFER, wire_buf as usize + 4);

            pipe_send_receive(stub, pipe_desc).unwrap();
            is_app_done_with_pipes(pipe_desc).unwrap();
            assert_eq!(active_op_count(), 0);

            assert_eq!(cstate.out_elems, vec![30, 60, 90, 120, 150]);
            assert!(cstate.out_eof_seen);
            let trail_cur = read::<usize>(stub, STUB_BUFFER).unwrap();
            assert_eq!(read::<u32>(trail_cur, 0), Ok(450));
            assert_eq!(SERVER_SUM_OUT.load(Ordering::SeqCst), 450);

            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);

            // 2. Error paths: >1 IN pipes rejected with CANNOT_SUPPORT
            set(helper, MH_COUNT, 2u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_FLAGS + 2, PIPE_FLAG_IN);
            assert_eq!(pipes_initialize(stub, helper, alloca), Err(CANNOT_SUPPORT));

            // 3. Error paths: NdrIsAppDoneWithPipes discipline & sticky exception
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_FLAGS + 2, PIPE_FLAG_OUT);
            init_alloca(alloca);
            pipes_initialize(stub, helper, alloca).unwrap();
            assert_eq!(
                is_app_done_with_pipes(pipe_desc),
                Err(RPC_X_PIPE_DISCIPLINE_ERROR)
            );
            assert_eq!(
                read::<i32>(pipe_desc, PD_PIPE_EXCEPTION),
                Ok(RPC_X_PIPE_DISCIPLINE_ERROR)
            );

            // 4. Error paths: NdrPipePull/Push bad signature, zero esize, closed pipe
            let mut out_cnt: u32 = 99;
            let mut elem_out = [0u32; 2];
            assert_eq!(
                pipe_pull(0, elem_out.as_mut_ptr() as usize, 2, ptr::addr_of_mut!(out_cnt) as usize),
                Err(RPC_X_INVALID_PIPE_OBJECT)
            );
            assert_eq!(
                pipe_push(0, elem_out.as_ptr() as usize, 1),
                Err(RPC_X_INVALID_PIPE_OBJECT)
            );

            // 5. NdrGetPartialBuffer overflow & PartialElem restoration
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            let _ = get_pipe_buffer(stub, 8, binding_handle).unwrap();
            set(stub, STUB_BUFFER_LENGTH, u32::MAX - 1);
            assert_eq!(get_partial_buffer(stub), Err(RPC_S_INVALID_BOUND));
            set(stub, STUB_BUFFER_LENGTH, 0x8000_0000u32);
            assert_eq!(get_partial_buffer(stub), Err(OUT_OF_MEMORY));
            set(pipe_desc, PD_PARTIAL_BUF_SIZE, 8u32);
            set(
                pipe_desc,
                PD_PARTIAL_ELEM,
                [0xaau8, 0xbb, 0xcc, 0xdd, 0, 0, 0, 0],
            );
            set(pipe_desc, PD_PARTIAL_ELEM_SIZE, 4u32);
            set(stub, STUB_BUFFER_LENGTH, 13u32); // rounds to 16
            get_partial_buffer(stub).unwrap();
            assert_eq!(read::<u32>(stub, STUB_BUFFER_LENGTH), Ok(16));
            assert_eq!(read::<u32>(pipe_desc, PD_PARTIAL_ELEM_SIZE), Ok(0));
            let restored_base = read::<usize>(msg, RPC_MSG_BUFFER).unwrap();
            assert_eq!(read::<[u8; 4]>(restored_base, 4), Ok([0xaa, 0xbb, 0xcc, 0xdd]));
            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);

            // 6. Guard pages (0x4000 stride): PAGE_NOACCESS & PAGE_READONLY rejected cleanly
            let guard_region = virtual_alloc(
                0,
                TEST_PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .unwrap();
            let mut old_prot: u32 = 0;
            assert_eq!(
                VirtualProtect(
                    (guard_region + TEST_PAGE_STRIDE) as *mut std::ffi::c_void,
                    TEST_PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                1
            );
            // Descriptor straddling into PAGE_NOACCESS
            let straddle_pd = guard_region + TEST_PAGE_STRIDE - 16;
            assert_eq!(is_app_done_with_pipes(straddle_pd), Err(BAD_STUB_DATA));
            assert_eq!(mark_next_active_pipe(straddle_pd), Err(BAD_STUB_DATA));
            assert_eq!(get_partial_buffer(straddle_pd), Err(BAD_STUB_DATA));
            assert_eq!(
                get_pipe_buffer(straddle_pd, 16, binding_handle),
                Err(BAD_STUB_DATA)
            );
            // PAGE_READONLY descriptor rejected for writable output
            assert_eq!(
                VirtualProtect(
                    guard_region as *mut std::ffi::c_void,
                    TEST_PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                1
            );
            assert_eq!(is_app_done_with_pipes(guard_region), Err(BAD_STUB_DATA));
            virtual_free(guard_region, 0, MEM_RELEASE).unwrap();

            assert_eq!(RpcBindingFree(&mut binding_handle), OK);
            if listen_rc == OK {
                assert_eq!(RpcMgmtStopServerListening(0), OK);
                let _ = RpcMgmtWaitServerListen();
            }
            assert_eq!(RpcServerUnregisterIf(if_ptr as _, ptr::null(), 0), OK);
            virtual_free(code, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn ndr_pipe_split_partial_receive_alloc_reuse_and_state_errors() {
        unsafe {
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            CODE_PAGE.store(code, Ordering::SeqCst);
            let _disp = crate::tests::install_test_guest_dispatcher(Some(mock_dispatch));

            let mut vtable = [0usize; HELPER_VTABLE_SLOTS];
            for (i, slot) in vtable.iter_mut().enumerate() {
                *slot = code + (FN_HELPER_BASE + i) * 16;
            }

            let mut binding_handle: usize = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(
                    b"ncalrpc:[rpc110_split_ep]\0".as_ptr(),
                    &mut binding_handle,
                ),
                OK
            );

            // Build a 120-byte wire stream: 8 14-byte elements (4 + 8*14 + 4 = 120 bytes).
            // First 64-byte NdrPartialReceive carries count (4) + 4 whole elems (56) +
            // first 4 bytes of element #4, splitting element #4 across two partial receives
            // (States 1 -> 2 -> NdrPartialReceive -> 3 -> 1).
            let elem_count: u32 = 8;
            let mut wire = Vec::new();
            wire.extend_from_slice(&elem_count.to_le_bytes());
            for i in 0..elem_count {
                let mut e = [0u8; 14];
                for (j, b) in e.iter_mut().enumerate() {
                    *b = ((i as usize * 17 + j) & 0xff) as u8;
                }
                wire.extend_from_slice(&e);
            }
            wire.extend_from_slice(&0u32.to_le_bytes());
            assert_eq!(wire.len(), 120);

            let mut msg_buf = [0u8; RPC_MSG_SIZE];
            let mut stub_buf = [0u8; 0x190];
            let mut ctx_buf = [0u8; PROC_CTX_MIN_SIZE];
            let mut alloca_buf = [0u8; ALLOCA_CTX_SIZE];
            let mut helper_buf = [0u8; MH_SIZE];
            let mut stub_desc = [0u8; 96];
            let msg = msg_buf.as_mut_ptr() as usize;
            let stub = stub_buf.as_mut_ptr() as usize;
            let ctx = ctx_buf.as_mut_ptr() as usize;
            let alloca = alloca_buf.as_mut_ptr() as usize;
            let helper = helper_buf.as_mut_ptr() as usize;
            let sd = stub_desc.as_mut_ptr() as usize;
            init_alloca(alloca);

            stage_pipe_reply(
                msg,
                StreamOwner {
                    stub_msg: stub,
                    pipe_desc: helper + MH_DESC,
                    handle: binding_handle,
                },
                wire,
            )
            .unwrap();

            set(msg, RPC_MSG_HANDLE, binding_handle);
            set(msg, RPC_MSG_DATA_REP, NDR_LOCAL_DATA_REP);
            set(msg, RPC_MSG_BUFFER, 0usize);
            set(msg, RPC_MSG_BUFFER_LEN, 0u32);
            set(msg, RPC_MSG_FLAGS, 0u32);
            set(sd, STUB_DESC_MIDL_VERSION, 0x60001u32);
            stub::initialize(msg, stub, sd, None).unwrap();
            set(stub, STUB_SAVED_HANDLE, binding_handle);
            set(stub, STUB_CONTEXT, ctx);

            let mut in_pipe_slot: usize = 0;
            set(helper, 0, vtable.as_ptr() as usize);
            set(helper, MH_STUB, stub);
            set(helper, MH_COUNT, 1u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_ARGS, ptr::addr_of_mut!(in_pipe_slot) as usize);
            set(helper, MH_ALIGN, 1u32); // 2-byte aligned
            set(helper, MH_WIRE, 14u32);
            set(helper, MH_MEM, 14u32);
            set(helper, MH_PAD, 0u32);
            set(helper, MH_BLOCK_COPY, 1u32);
            set(helper, MH_HAS_TAIL, 0u32);
            set(helper, MH_LOW, 1i32);
            set(helper, MH_HIGH, 32i32);

            pipes_initialize(stub, helper, alloca).unwrap();
            let pipe_desc = helper + MH_DESC;
            mark_next_active_pipe(pipe_desc).unwrap();

            let in_state = read::<usize>(in_pipe_slot, GP_STATE).unwrap();
            // Zero esize rejected with INVALID_ARG; clear sticky PipeException afterward.
            let mut zcnt: u32 = 1;
            let mut zbuf = [0u8; 14];
            assert_eq!(
                pipe_pull(
                    in_state,
                    zbuf.as_mut_ptr() as usize,
                    0,
                    ptr::addr_of_mut!(zcnt) as usize,
                ),
                Err(INVALID_ARG)
            );
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            // Verify pipe_alloc_impl reuses BufferSave when >= requested and grows when larger
            let mut a_buf1: usize = 0;
            let mut a_len1: u32 = 0;
            pipe_alloc_impl(
                in_state,
                64,
                ptr::addr_of_mut!(a_buf1) as usize,
                ptr::addr_of_mut!(a_len1) as usize,
            )
            .unwrap();
            assert!(a_buf1 != 0 && a_len1 == 64);
            let mut a_buf2: usize = 0;
            let mut a_len2: u32 = 0;
            pipe_alloc_impl(
                in_state,
                32,
                ptr::addr_of_mut!(a_buf2) as usize,
                ptr::addr_of_mut!(a_len2) as usize,
            )
            .unwrap();
            assert_eq!(a_buf2, a_buf1);
            assert_eq!(a_len2, 64);

            // Pull all 8 14-byte elements across the 64-byte partial boundary (splits element #4: 4+10 bytes!)
            let mut collected: Vec<u8> = Vec::new();
            let mut chunk_out = [0u8; 14 * 8];
            loop {
                let mut got: u32 = 0;
                pipe_pull(
                    in_state,
                    chunk_out.as_mut_ptr() as usize,
                    8,
                    ptr::addr_of_mut!(got) as usize,
                )
                .unwrap();
                if got == 0 {
                    break;
                }
                collected.extend_from_slice(&chunk_out[..(got as usize) * 14]);
            }
            assert_eq!(collected.len(), 8 * 14);
            for i in 0..8usize {
                for j in 0..14usize {
                    assert_eq!(collected[i * 14 + j], ((i * 17 + j) & 0xff) as u8);
                }
            }
            is_app_done_with_pipes(pipe_desc).unwrap();

            // Pulling again after EOF raises RPC_X_PIPE_EMPTY (0x77e)
            let mut got_after: u32 = 1;
            assert_eq!(
                pipe_pull(
                    in_state,
                    chunk_out.as_mut_ptr() as usize,
                    1,
                    ptr::addr_of_mut!(got_after) as usize,
                ),
                Err(RPC_X_PIPE_EMPTY)
            );
            // Sticky exception is re-raised by NdrIsAppDoneWithPipes
            assert_eq!(is_app_done_with_pipes(pipe_desc), Err(RPC_X_PIPE_EMPTY));

            // Clear sticky exception to test push on closed pipe -> RPC_X_PIPE_CLOSED (0x77c)
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            assert_eq!(
                pipe_push(in_state, chunk_out.as_ptr() as usize, 1),
                Err(RPC_X_PIPE_CLOSED)
            );

            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);
            assert_eq!(RpcBindingFree(&mut binding_handle), OK);
            virtual_free(code, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn ndr_pipe_stream_ownership_and_staged_budgets() {
        unsafe {
            let mut h1: usize = 0;
            let mut h2: usize = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:[rpc110_own_ep1]\0".as_ptr(), &mut h1),
                OK
            );
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:[rpc110_own_ep2]\0".as_ptr(), &mut h2),
                OK
            );

            let (base_cnt, base_bytes) = staged_stream_stats();
            let msg_a = 0x1000_0100usize;
            let owner_a = StreamOwner {
                stub_msg: 0x2000_0100,
                pipe_desc: 0x3000_0100,
                handle: h1,
            };
            let owner_wrong_stub = StreamOwner {
                stub_msg: 0x2000_0200,
                pipe_desc: 0x3000_0100,
                handle: h1,
            };
            let owner_wrong_handle = StreamOwner {
                stub_msg: 0x2000_0100,
                pipe_desc: 0x3000_0100,
                handle: h2,
            };
            let owner_wrong_desc = StreamOwner {
                stub_msg: 0x2000_0100,
                pipe_desc: 0x3000_0200,
                handle: h1,
            };

            // Stage send data for owner_a; foreign owners cannot append, take, overwrite, or clear.
            append_pipe_send(msg_a, owner_a, b"hello").unwrap();
            assert_eq!(
                staged_stream_stats(),
                (base_cnt + 1, base_bytes + 5)
            );
            assert_eq!(
                append_pipe_send(msg_a, owner_wrong_stub, b"x"),
                Err(INVALID_BINDING)
            );
            assert_eq!(
                append_pipe_send(msg_a, owner_wrong_handle, b"x"),
                Err(INVALID_BINDING)
            );
            assert_eq!(
                append_pipe_send(msg_a, owner_wrong_desc, b"x"),
                Err(INVALID_BINDING)
            );
            assert_eq!(
                take_pipe_send(msg_a, owner_wrong_stub, b"!"),
                Err(INVALID_BINDING)
            );
            assert_eq!(
                stage_pipe_reply(msg_a, owner_wrong_stub, b"spoof".to_vec()),
                Err(INVALID_BINDING)
            );
            assert_eq!(
                check_stream_available_for_stub(msg_a, owner_wrong_stub.stub_msg),
                Err(INVALID_BINDING)
            );
            clear_pipe_stream_for_stub(msg_a, owner_wrong_stub.stub_msg);
            // owner_a's staged bytes must still be intact.
            assert_eq!(
                take_pipe_send(msg_a, owner_a, b"_world").unwrap(),
                b"hello_world"
            );
            assert_eq!(staged_stream_stats(), (base_cnt, base_bytes));

            // Reply staging ownership & send-after-reply discipline error.
            stage_pipe_reply(msg_a, owner_a, b"reply_payload".to_vec()).unwrap();
            assert_eq!(
                append_pipe_send(msg_a, owner_a, b"late"),
                Err(RPC_X_PIPE_DISCIPLINE_ERROR)
            );
            assert_eq!(
                take_pipe_send(msg_a, owner_a, b""),
                Err(RPC_X_PIPE_DISCIPLINE_ERROR)
            );
            assert_eq!(
                pull_staged_reply(msg_a, owner_wrong_stub, 4, true),
                Some(Err(INVALID_BINDING))
            );
            assert_eq!(
                pull_staged_reply(msg_a, owner_wrong_handle, 4, true),
                Some(Err(INVALID_BINDING))
            );
            // owner_a still reads intact reply in full.
            let (p1, c1) = pull_staged_reply(msg_a, owner_a, 5, true).unwrap().unwrap();
            assert_eq!(p1, b"reply");
            assert!(!c1);
            let (p2, c2) = pull_staged_reply(msg_a, owner_a, 0, false).unwrap().unwrap();
            assert_eq!(p2, b"_payload");
            assert!(c2);
            assert_eq!(staged_stream_stats(), (base_cnt, base_bytes));

            // Per-stream and aggregate staged-message budgets.
            let big = vec![0x5au8; 16 << 20]; // MAX_STREAM_BYTES = 16 MiB
            let msg_b1 = 0x1000_1000usize;
            let msg_b2 = 0x1000_2000usize;
            let msg_b3 = 0x1000_3000usize;
            append_pipe_send(msg_b1, owner_a, &big).unwrap();
            // Appending 1 more byte to the same 16 MiB stream fails per-stream limit.
            assert_eq!(append_pipe_send(msg_b1, owner_a, &[1]), Err(OUT_OF_MEMORY));
            // Second 16 MiB stream fills aggregate 32 MiB budget.
            append_pipe_send(msg_b2, owner_a, &big).unwrap();
            assert_eq!(
                staged_stream_stats(),
                (base_cnt + 2, base_bytes + MAX_TOTAL_STAGED_BYTES)
            );
            // Third stream exceeds aggregate 32 MiB budget and is rejected cleanly.
            assert_eq!(append_pipe_send(msg_b3, owner_a, &[1]), Err(OUT_OF_MEMORY));
            assert_eq!(
                stage_pipe_reply(msg_b3, owner_a, vec![1u8; 64]),
                Err(OUT_OF_MEMORY)
            );
            // Oversized reply (> MAX_STREAM_BYTES) rejected before locking/allocating.
            assert_eq!(
                stage_pipe_reply(msg_b3, owner_a, vec![0u8; MAX_STREAM_BYTES + 1]),
                Err(OUT_OF_MEMORY)
            );

            // Cleanup restores exact budget.
            cleanup_owned_stream(msg_b1, owner_a);
            cleanup_owned_stream(msg_b2, owner_a);
            assert_eq!(staged_stream_stats(), (base_cnt, base_bytes));

            // Real NdrGetPipeBuffer rejects stealing a live stream owned by another stub.
            let mut msg_mem = [0u8; RPC_MSG_SIZE];
            let mut stub_a = [0u8; 0x190];
            let mut stub_b = [0u8; 0x190];
            let mut sd = [0u8; 96];
            let msg_ptr = msg_mem.as_mut_ptr() as usize;
            let stub_a_ptr = stub_a.as_mut_ptr() as usize;
            let stub_b_ptr = stub_b.as_mut_ptr() as usize;
            stub::initialize(msg_ptr, stub_a_ptr, sd.as_mut_ptr() as usize, Some(0)).unwrap();
            set(stub_b_ptr, STUB_RPC_MSG, msg_ptr);
            let owner_live = StreamOwner {
                stub_msg: stub_a_ptr,
                pipe_desc: 0,
                handle: h1,
            };
            append_pipe_send(msg_ptr, owner_live, b"live").unwrap();
            assert_eq!(get_pipe_buffer(stub_b_ptr, 16, h1), Err(INVALID_BINDING));
            cleanup_owned_stream(msg_ptr, owner_live);
            assert_eq!(staged_stream_stats(), (base_cnt, base_bytes));

            assert_eq!(RpcBindingFree(&mut h1), OK);
            assert_eq!(RpcBindingFree(&mut h2), OK);
        }
    }

    #[test]
    fn ndr_pipe_reentrancy_allowlist_overlap_pointer_and_error_cleanup() {
        unsafe {
            let _reenter_reset = ReenterGuard;
            let code = virtual_alloc(
                0,
                TEST_PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READ,
            )
            .unwrap();
            CODE_PAGE.store(code, Ordering::SeqCst);
            let _disp = crate::tests::install_test_guest_dispatcher(Some(mock_dispatch));

            let mut vtable = [0usize; HELPER_VTABLE_SLOTS];
            for (i, slot) in vtable.iter_mut().enumerate() {
                *slot = code + (FN_HELPER_BASE + i) * 16;
            }

            let mut binding_handle: usize = 0;
            assert_eq!(
                RpcBindingFromStringBindingA(
                    b"ncalrpc:[rpc110_hardening_ep]\0".as_ptr(),
                    &mut binding_handle,
                ),
                OK
            );

            // 1. Pointer arithmetic, alignment masks, and checked_copy overlap guards.
            assert_eq!(pipe_msg_at(0, 0, 1), Err(RPC_X_INVALID_PIPE_OBJECT));
            assert_eq!(pipe_msg_at(usize::MAX - 8, 1, 2), Err(RPC_X_INVALID_PIPE_OBJECT));
            assert_eq!(pipe_msg_at(0x1000, -1, 2), Err(RPC_X_INVALID_PIPE_OBJECT));
            assert_eq!(pipe_msg_at(0x1000, 2, 2), Err(RPC_X_INVALID_PIPE_OBJECT));
            assert_eq!(check_align_mask(0), Ok(0));
            assert_eq!(check_align_mask(1), Ok(1));
            assert_eq!(check_align_mask(3), Ok(3));
            assert_eq!(check_align_mask(7), Ok(7));
            assert_eq!(check_align_mask(15), Ok(15));
            assert_eq!(check_align_mask(2), Err(BAD_STUB_DATA));
            assert_eq!(check_align_mask(5), Err(BAD_STUB_DATA));
            assert_eq!(check_align_mask(31), Err(BAD_STUB_DATA));
            assert_eq!(check_align_mask(u32::MAX), Err(BAD_STUB_DATA));
            assert_eq!(check_span(usize::MAX - 4, 8), Err(BAD_STUB_DATA));
            let mut copy_buf = [0x11u8; 32];
            let copy_ptr = copy_buf.as_mut_ptr() as usize;
            assert_eq!(checked_copy(copy_ptr, copy_ptr + 4, 8, &[]), Err(BAD_STUB_DATA));
            assert_eq!(checked_copy(copy_ptr + 4, copy_ptr, 8, &[]), Err(BAD_STUB_DATA));
            assert_eq!(
                checked_copy(copy_ptr, copy_ptr + 16, 8, &[(copy_ptr + 20, 12)]),
                Err(BAD_STUB_DATA)
            );
            checked_copy(copy_ptr, copy_ptr + 16, 8, &[(copy_ptr, 16)]).unwrap();

            // 2. Callback allowlisting: non-exec, host native, own export rejected at init.
            let mut msg_buf = [0u8; RPC_MSG_SIZE];
            let mut stub_buf = [0u8; 0x190];
            let mut ctx_buf = [0u8; PROC_CTX_MIN_SIZE];
            let mut alloca_buf = [0u8; ALLOCA_CTX_SIZE];
            let mut helper_buf = [0u8; MH_SIZE];
            let mut stub_desc = [0u8; 96];
            let msg = msg_buf.as_mut_ptr() as usize;
            let stub = stub_buf.as_mut_ptr() as usize;
            let ctx = ctx_buf.as_mut_ptr() as usize;
            let alloca = alloca_buf.as_mut_ptr() as usize;
            let helper = helper_buf.as_mut_ptr() as usize;
            let sd = stub_desc.as_mut_ptr() as usize;
            let pipe_desc = helper + MH_DESC;
            init_alloca(alloca);

            stub::initialize(msg, stub, sd, Some(0)).unwrap();
            set(stub, STUB_CONTEXT, ctx);

            let mut bad_vtable = vtable;
            bad_vtable[SLOT_CONVERT_TYPE] = NdrPipePull as *const () as usize; // own export rejected
            set(helper, 0, bad_vtable.as_ptr() as usize);
            assert_eq!(pipes_initialize(stub, helper, alloca), Err(BAD_STUB_DATA));

            let rw_page = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).unwrap();
            bad_vtable[SLOT_CONVERT_TYPE] = rw_page; // non-executable rejected
            set(helper, 0, bad_vtable.as_ptr() as usize);
            assert_eq!(pipes_initialize(stub, helper, alloca), Err(BAD_STUB_DATA));
            virtual_free(rw_page, 0, MEM_RELEASE).unwrap();

            // Client pipe with non-executable callback rejected & rolls back proc_ctx->pPipeDesc.
            let mut bad_client_pipe = [
                NdrPipePull as *const () as usize, // forbidden own export
                code + FN_CLIENT_PUSH * 16,
                code + FN_CLIENT_ALLOC * 16,
                0usize,
            ];
            let mut bad_in_arg = bad_client_pipe.as_mut_ptr() as usize;
            set(ctx, PROC_CTX_PIPE_DESC, 0xdeadusize);
            set(helper, 0, vtable.as_ptr() as usize);
            set(helper, MH_STUB, stub);
            set(helper, MH_COUNT, 1u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_ARGS, ptr::addr_of_mut!(bad_in_arg) as usize);
            assert_eq!(
                pipes_initialize(stub, helper, alloca),
                Err(RPC_X_INVALID_PIPE_OBJECT)
            );
            // Rollback restored previous proc_ctx->pPipeDesc and did not register a session.
            assert_eq!(read::<usize>(ctx, PROC_CTX_PIPE_DESC), Ok(0xdeadusize));
            assert!(lookup_pipe_session(pipe_desc, 0).is_none());
            free_alloca_list(alloca);

            // Overlapping descriptors rejected in pipes_initialize (alloc_ctx aliases stub_msg).
            assert_eq!(pipes_initialize(stub, helper, stub), Err(BAD_STUB_DATA));

            // 3. Server-side setup for overlap, tampering, reentrancy, and error cleanup regressions.
            let mut wire = [0u8; 16];
            // chunk_count = 2, elem0 = 0x11223344, elem1 = 0x55667788, eof = 0
            wire[0..4].copy_from_slice(&2u32.to_le_bytes());
            wire[4..8].copy_from_slice(&0x1122_3344u32.to_le_bytes());
            wire[8..12].copy_from_slice(&0x5566_7788u32.to_le_bytes());
            wire[12..16].copy_from_slice(&0u32.to_le_bytes());

            set(msg, RPC_MSG_HANDLE, binding_handle);
            set(msg, RPC_MSG_DATA_REP, NDR_LOCAL_DATA_REP);
            set(msg, RPC_MSG_BUFFER, wire.as_mut_ptr() as usize);
            set(msg, RPC_MSG_BUFFER_LEN, wire.len() as u32);
            set(msg, RPC_MSG_FLAGS, RPC_BUFFER_COMPLETE);
            set(sd, STUB_DESC_MIDL_VERSION, 0x60001u32);
            stub::initialize(msg, stub, sd, None).unwrap();
            set(stub, STUB_SAVED_HANDLE, binding_handle);
            set(stub, STUB_CONTEXT, ctx);

            let mut in_slot: usize = 0;
            let mut out_slot: usize = 0;
            set(helper, 0, vtable.as_ptr() as usize);
            set(helper, MH_STUB, stub);
            set(helper, MH_COUNT, 2u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_FLAGS + 2, PIPE_FLAG_OUT | PIPE_FLAG_REF);
            set(helper, MH_ARGS, ptr::addr_of_mut!(in_slot) as usize);
            set(helper, MH_ARGS + 8, ptr::addr_of_mut!(out_slot) as usize);
            set(helper, MH_ALIGN, 3u32);
            set(helper, MH_WIRE, 4u32);
            set(helper, MH_MEM, 4u32);
            set(helper, MH_PAD, 0u32);
            set(helper, MH_BLOCK_COPY, 1u32);
            set(helper, MH_HAS_TAIL, 0u32);
            set(helper, MH_LOW, 0i32);
            set(helper, MH_HIGH, 64i32);

            init_alloca(alloca);
            pipes_initialize(stub, helper, alloca).unwrap();
            let in_state = read::<usize>(in_slot, GP_STATE).unwrap();

            // Pulling before NdrMarkNextActivePipe (cur == -1, unprocessed) -> WRONG_PIPE_ORDER.
            let mut pull_out = [0u32; 4];
            let mut pull_cnt: u32 = 0;
            assert_eq!(
                pipe_pull(
                    in_state,
                    pull_out.as_mut_ptr() as usize,
                    2,
                    ptr::addr_of_mut!(pull_cnt) as usize,
                ),
                Err(RPC_X_WRONG_PIPE_ORDER)
            );
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Reentrancy inside mark_next_active_pipe -> blocked by host ActiveOpGuard!
            REENTER_MODE.store(REENTER_MARK_NEXT, Ordering::SeqCst);
            REENTER_RC.store(0, Ordering::SeqCst);
            mark_next_active_pipe(pipe_desc).unwrap();
            assert_eq!(
                REENTER_RC.load(Ordering::SeqCst),
                RPC_X_PIPE_DISCIPLINE_ERROR
            );
            REENTER_MODE.store(REENTER_NONE, Ordering::SeqCst);
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            assert_eq!(active_op_count(), 0);

            // Overlapping pipe_alloc_impl outputs rejected cleanly.
            let mut overlap_slot = [0u8; 16];
            assert_eq!(
                pipe_alloc_impl(
                    in_state,
                    32,
                    overlap_slot.as_mut_ptr() as usize,
                    overlap_slot.as_mut_ptr() as usize + 4,
                ),
                Err(BAD_STUB_DATA)
            );
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Overlapping pipe_pull destination with wire buffer (copy_nonoverlapping UB guard).
            assert_eq!(
                pipe_pull(
                    in_state,
                    wire.as_mut_ptr() as usize + 4,
                    2,
                    ptr::addr_of_mut!(pull_cnt) as usize,
                ),
                Err(BAD_STUB_DATA)
            );
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            // Reset stub cursor & pipe state after overlap rejection to test reentrancy on pull.
            set(stub, STUB_BUFFER, wire.as_mut_ptr() as usize);
            set(pipe_desc, PD_STATE_CURRENT, STATE_START);
            set(pipe_desc, PD_STATE_ELEMS_IN_CHUNK, 0u32);

            // Reentrancy inside pipe_pull -> blocked by host ActiveOpGuard!
            REENTER_MODE.store(REENTER_PULL, Ordering::SeqCst);
            REENTER_ARG0.store(pipe_desc, Ordering::SeqCst);
            REENTER_RC.store(0, Ordering::SeqCst);
            pipe_pull(
                in_state,
                pull_out.as_mut_ptr() as usize,
                2,
                ptr::addr_of_mut!(pull_cnt) as usize,
            )
            .unwrap();
            assert_eq!(pull_cnt, 2);
            assert_eq!(pull_out[0], 0x1122_3344);
            assert_eq!(pull_out[1], 0x5566_7788);
            assert_eq!(
                REENTER_RC.load(Ordering::SeqCst),
                RPC_X_PIPE_DISCIPLINE_ERROR
            );
            REENTER_MODE.store(REENTER_NONE, Ordering::SeqCst);
            assert_eq!(active_op_count(), 0);

            // Pull EOF -> transitions to OUT pipe and allocates server output buffer.
            pipe_pull(
                in_state,
                pull_out.as_mut_ptr() as usize,
                2,
                ptr::addr_of_mut!(pull_cnt) as usize,
            )
            .unwrap();
            assert_eq!(pull_cnt, 0);

            let out_state = read::<usize>(out_slot, GP_STATE).unwrap();

            // Reentrancy inside pipe_push even when guest clears PD_FLAG_IN_PUSH!
            REENTER_MODE.store(REENTER_PUSH_CLEARED_FLAG, Ordering::SeqCst);
            REENTER_ARG0.store(pipe_desc, Ordering::SeqCst);
            REENTER_RC.store(0, Ordering::SeqCst);
            let push_data = [0xaau32, 0xbbu32];
            pipe_push(out_state, push_data.as_ptr() as usize, 2).unwrap();
            assert_eq!(
                REENTER_RC.load(Ordering::SeqCst),
                RPC_X_PIPE_DISCIPLINE_ERROR
            );
            REENTER_MODE.store(REENTER_NONE, Ordering::SeqCst);
            assert_eq!(active_op_count(), 0);

            // Tampering with PD_PIPE_HELPER after NdrPipesInitialize is rejected!
            let orig_helper = read::<usize>(pipe_desc, PD_PIPE_HELPER).unwrap();
            set(pipe_desc, PD_PIPE_HELPER, orig_helper + 8);
            assert_eq!(pipe_push(out_state, 0, 0), Err(BAD_STUB_DATA));
            set(pipe_desc, PD_PIPE_HELPER, orig_helper);
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Tampering with vtable slot after NdrPipesInitialize is rejected!
            let orig_slot = vtable[SLOT_MARSHALL_CHUNK_COUNTER];
            vtable[SLOT_MARSHALL_CHUNK_COUNTER] = code + FN_CLIENT_PUSH * 16;
            assert_eq!(pipe_push(out_state, 0, 0), Err(BAD_STUB_DATA));
            vtable.as_mut_ptr().add(SLOT_MARSHALL_CHUNK_COUNTER).write(orig_slot);
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Revoking execute permission on callback page after NdrPipesInitialize is rejected!
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(
                    code as *mut std::ffi::c_void,
                    TEST_PAGE_STRIDE,
                    PAGE_READONLY,
                    &mut old_prot,
                ),
                1
            );
            assert_eq!(pipe_push(out_state, 0, 0), Err(BAD_STUB_DATA));
            assert_eq!(
                VirtualProtect(
                    code as *mut std::ffi::c_void,
                    TEST_PAGE_STRIDE,
                    PAGE_EXECUTE_READ,
                    &mut old_prot,
                ),
                1
            );
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Error cleanup on ndr_partial_send: PD_FLAG_NO_BUFFER_CALL & PD_PARTIAL_ELEM_SIZE cleared.
            let saved_stub_buf = read::<usize>(stub, STUB_BUFFER).unwrap();
            let saved_flags = read::<u16>(pipe_desc, PD_FLAGS).unwrap();
            set(pipe_desc, PD_FLAGS, saved_flags | PD_FLAG_NO_BUFFER_CALL);
            set(stub, STUB_BUFFER, 0usize); // triggers buf_cur < buf_base failure
            assert_eq!(ndr_partial_send(pipe_desc, stub), Err(RPC_S_INTERNAL_ERROR));
            assert_eq!(
                read::<u16>(pipe_desc, PD_FLAGS).unwrap() & PD_FLAG_NO_BUFFER_CALL,
                0
            );
            assert_eq!(read::<u32>(pipe_desc, PD_PARTIAL_ELEM_SIZE), Ok(0));
            set(stub, STUB_BUFFER, saved_stub_buf);
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);

            // Finish server OUT pipe cleanly.
            pipe_push(out_state, 0, 0).unwrap();
            is_app_done_with_pipes(pipe_desc).unwrap();
            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);

            // 4. Error cleanup: PD_FLAG_PARTIAL_RECV_ACTIVE cleared on ndr_partial_receive failure,
            //    and tampered PD_STATE_PARTIAL_BUF rejected cleanly.
            set(msg, RPC_MSG_HANDLE, binding_handle);
            set(msg, RPC_MSG_DATA_REP, NDR_LOCAL_DATA_REP);
            set(msg, RPC_MSG_BUFFER, 0usize);
            set(msg, RPC_MSG_BUFFER_LEN, 0u32);
            set(msg, RPC_MSG_FLAGS, 0u32);
            stub::initialize(msg, stub, sd, None).unwrap();
            set(stub, STUB_SAVED_HANDLE, binding_handle);
            set(stub, STUB_CONTEXT, ctx);
            set(helper, MH_COUNT, 1u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            init_alloca(alloca);
            pipes_initialize(stub, helper, alloca).unwrap();
            mark_next_active_pipe(pipe_desc).unwrap();
            let in_state2 = read::<usize>(in_slot, GP_STATE).unwrap();
            // No staged reply -> ndr_partial_receive fails with NO_CALL, flag must be cleared!
            assert_eq!(
                pipe_pull(
                    in_state2,
                    pull_out.as_mut_ptr() as usize,
                    2,
                    ptr::addr_of_mut!(pull_cnt) as usize,
                ),
                Err(calls::NO_CALL)
            );
            assert_eq!(
                read::<u16>(pipe_desc, PD_FLAGS).unwrap() & PD_FLAG_PARTIAL_RECV_ACTIVE,
                0
            );
            // Tampering with PD_STATE_PARTIAL_BUF rejected.
            set(pipe_desc, PD_PIPE_EXCEPTION, 0i32);
            set(pipe_desc, PD_STATE_PARTIAL_BUF, msg);
            assert_eq!(
                pipe_pull(
                    in_state2,
                    pull_out.as_mut_ptr() as usize,
                    2,
                    ptr::addr_of_mut!(pull_cnt) as usize,
                ),
                Err(BAD_STUB_DATA)
            );
            free_alloca_list(alloca);

            // 5. Client pipe_send_receive reentrancy & post-init callback tampering.
            let mut client_state = ClientPipeState {
                in_chunks: &[&[1, 2]],
                in_idx: 0,
                out_elems: Vec::new(),
                out_eof_seen: false,
                scratch: Vec::new(),
            };
            let mut c_in = [
                code + FN_CLIENT_PULL * 16,
                code + FN_CLIENT_PUSH * 16,
                code + FN_CLIENT_ALLOC * 16,
                ptr::addr_of_mut!(client_state) as usize,
            ];
            let mut c_in_arg = c_in.as_mut_ptr() as usize;
            stub::initialize(msg, stub, sd, Some(0)).unwrap();
            set(stub, STUB_CONTEXT, ctx);
            set(helper, MH_COUNT, 1u32);
            set(helper, MH_FLAGS, PIPE_FLAG_IN);
            set(helper, MH_ARGS, ptr::addr_of_mut!(c_in_arg) as usize);
            init_alloca(alloca);
            pipes_initialize(stub, helper, alloca).unwrap();
            let wb = get_pipe_buffer(stub, 4, binding_handle).unwrap();
            set(wb as usize, 0, 1u32);
            set(stub, STUB_BUFFER, wb as usize + 4);

            // Tampering client_in_pipe.pull after NdrPipesInitialize is rejected & cleans stream!
            let (pre_cnt, pre_bytes) = staged_stream_stats();
            let orig_pull = c_in[0];
            c_in[0] = code + FN_CLIENT_PUSH * 16;
            assert_eq!(
                pipe_send_receive(stub, pipe_desc),
                Err(RPC_X_INVALID_PIPE_OBJECT)
            );
            assert_eq!(read::<i16>(pipe_desc, PD_CURRENT_PIPE), Ok(-1));
            assert_eq!(staged_stream_stats(), (pre_cnt, pre_bytes));
            c_in.as_mut_ptr().write(orig_pull);

            // Re-initialize & test re-entering pipe_send_receive from client pull callback.
            // (The exchange itself will fail since no server is listening on rpc110_hardening_ep,
            //  which also verifies error cleanup of staged stream + PD_CURRENT_PIPE + ACTIVE_OPS.)
            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);
            init_alloca(alloca);
            stub::initialize(msg, stub, sd, Some(0)).unwrap();
            set(stub, STUB_CONTEXT, ctx);
            pipes_initialize(stub, helper, alloca).unwrap();
            let wb2 = get_pipe_buffer(stub, 4, binding_handle).unwrap();
            set(wb2 as usize, 0, 1u32);
            set(stub, STUB_BUFFER, wb2 as usize + 4);
            REENTER_MODE.store(REENTER_SEND_RECV, Ordering::SeqCst);
            REENTER_ARG0.store(stub, Ordering::SeqCst);
            REENTER_ARG1.store(pipe_desc, Ordering::SeqCst);
            REENTER_RC.store(0, Ordering::SeqCst);
            let sr_res = pipe_send_receive(stub, pipe_desc);
            assert!(sr_res.is_err());
            assert_eq!(
                REENTER_RC.load(Ordering::SeqCst),
                RPC_X_PIPE_DISCIPLINE_ERROR
            );
            assert_eq!(read::<i16>(pipe_desc, PD_CURRENT_PIPE), Ok(-1));
            assert_eq!(staged_stream_stats(), (pre_cnt, pre_bytes));
            assert_eq!(active_op_count(), 0);

            stub::free_buffer(stub).unwrap();
            free_alloca_list(alloca);
            assert_eq!(RpcBindingFree(&mut binding_handle), OK);
            virtual_free(code, 0, MEM_RELEASE).unwrap();
        }
    }
}
