//! Verified guest-local NDR32 `-Oi` server marshaling/unmarshaling and legacy
//! async RPC registration exports replacing Wine 12 stub entries in
//! `db/wine12_exports.tsv`:
//! - `NdrServerUnmarshall`
//! - `NdrServerMarshall`
//! - `RpcRegisterAsyncInfo`
//!
//! # Static binary, header & PDB evidence
//! Verified read-only against Windows SDK / MinGW-w64 headers (`rpcndr.h`,
//! `rpcasync.h`, `lib-common/rpcrt4.def`, `lib32/rpcrt4.def`), Wine 12 headers
//! and interpreter (`include/rpcndr.h`, `include/ndrtypes.h`,
//! `dlls/rpcrt4/ndr_stubless.c`), and retail Microsoft `rpcrt4.dll` + CodeView
//! `S_PUB32` PDBs:
//! - Retail Windows 10 `10.0.10240.17643` x64 `rpcrt4.dll` (SHA-256
//!   `0cdb3622f1d6eb28574174839627f736f98202230241b09373db1950c2db20ca`) and
//!   Windows 11 `10.0.26100.268` x64 `rpcrt4.dll` (SHA-256
//!   `159a1b38ef60eaf292240b91d2ffe9787dd8e62d78c4e5de46021613680db004`,
//!   `rpcrt4.pdb` GUID/age `441BD359451B82AFBF0374F5081345E31`).
//! - Retail Windows 10 `10.0.10240.16384` x86 `rpcrt4.dll` (SHA-256
//!   `04fe2c17c2e9df0185918bfd144aa4f7a5111db0589fb615af46bd2c2beef01c`) +
//!   matching `rpcrt4.pdb`:
//!   - `NdrServerUnmarshall` (`rpcndr.h` Win64:
//!     `int RPC_ENTRY NdrServerUnmarshall(IRpcChannelBuffer *pChannel,
//!     PRPC_MESSAGE pRpcMsg, PMIDL_STUB_MESSAGE pStubMsg, PMIDL_STUB_DESC
//!     pStubDescriptor, PFORMAT_STRING pFormat, void *pParamList)`; retail
//!     `_NdrServerUnmarshall@24`, ord `1311`, RVA `0x8a580..0x8a9cb`):
//!     Parses the `-Oi` `NDR_PROC_HEADER` (`Oi_FULL_PTR_USED = 0x01`,
//!     `Oi_RPCSS_ALLOC_USED = 0x02`, `Oi_OBJECT_PROC = 0x04`,
//!     `Oi_HAS_RPCFLAGS = 0x08`, `Oi_USE_NEW_INIT_ROUTINES = 0x40`), binds an
//!     explicit `FC_BIND_PRIMITIVE` (`0x32`, direct or `0x80` indirect) from
//!     `pRpcMsg->Handle`, initializes `pStubMsg` via `NdrStubInitialize` (when
//!     `pChannel != NULL`) or `NdrServerInitializeNew`/`NdrServerInitialize`
//!     (when `pChannel == NULL`), optionally initializes `FullPtrXlatTables`
//!     (`XLAT_SERVER = 1`), sets `StackTop = pParamList`, enables RpcSs stub
//!     allocation when `Oi_RPCSS_ALLOC_USED`, runs `NdrConvert` on non-local
//!     data representation, unmarshals `-Oi` parameters (`0x4d..=0x53`) using
//!     Win64 pointer-width parameter slots (`stack_size * sizeof(void *)`),
//!     initializes `[out]` parameters via `NdrOutInit` semantics, verifies
//!     `Buffer - pRpcMsg->Buffer <= pRpcMsg->BufferLength`, records the live
//!     parameter queue under an opaque `pArgQueue` token, sets `fHasReturn`
//!     (`BitFields |= 0x08`), and returns non-zero (`1`) when a return
//!     parameter is present or `0` otherwise.
//!   - `NdrServerMarshall` (`rpcndr.h` Win64:
//!     `void RPC_ENTRY NdrServerMarshall(IRpcStubBuffer *pThis,
//!     IRpcChannelBuffer *pChannel, PMIDL_STUB_MESSAGE pStubMsg,
//!     PFORMAT_STRING pFormat)`; retail `_NdrServerMarshall@16`, ord `1310`,
//!     RVA `0x8a440..0x8a571`):
//!     Consumes the live server parameter queue bound to `pStubMsg->pArgQueue`,
//!     zeroes `pStubMsg->Memory`, sizes all `[out]` / `[in, out]` / return
//!     parameters (reserving `+16` bytes for basetype returns as in retail
//!     `0x8a47c`, and syncing `FC_BIND_CONTEXT` return values into
//!     `NDR_SCONTEXT::userContext`), acquires the reply buffer via
//!     `NdrStubGetBuffer(pThis, pChannel, pStubMsg)` (when `pChannel != NULL`)
//!     or `NdrGetBuffer(pStubMsg, BufferLength, pRpcMsg->Handle)` (when
//!     `pChannel == NULL`), marshals all `[out]` / return parameters, checks
//!     that `Buffer - pRpcMsg->Buffer <= pRpcMsg->BufferLength`, and commits
//!     the exact byte count to `pRpcMsg->BufferLength`.
//!   - `RpcRegisterAsyncInfo` (`lib-common/rpcrt4.def:480` x64; Wine 12
//!     `rpcrt4.spec:428`; `rpcasync.h:71` `RPC_STATUS (PRPC_ASYNC_STATE)`):
//!     Pre-Win2000 alias of `RpcAsyncRegisterInfo` completing the 6-export
//!     legacy async alias set alongside `RpcAbortAsyncCall`,
//!     `RpcCancelAsyncCall`, `RpcCompleteAsyncCall`, `RpcGetAsyncCallStatus`,
//!     and `RpcInitializeAsyncHandle`; delegates directly to
//!     `asynchronous::update` on live `RPC_ASYNC_STATE`.
//!
//! # Intentionally withheld Wine 12 `rpcrt4.dll` stub rows (7 of 10 remain unresolved)
//! - `NdrpSetRpcSsDefaults`: listed undecorated in MinGW `lib-common/rpcrt4.def`
//!   but absent from all Windows SDK and Wine headers, absent from
//!   `lib32/rpcrt4.def`, and absent from retail Win10 `10.0.10240` (x64 & x86)
//!   and Win11 `10.0.26100` (x64) `rpcrt4.dll` + PDBs (its body was inlined
//!   into `NdrClientInitializeNew`, `NdrServerInitializeNew`, `NdrpClientCall2`,
//!   `NdrpServerInit`, and `NdrServerInitializePartial`, copying
//!   `pStubDesc->pMallocFreeStruct` into `pRpcSsDefaults`). Parameter arity and
//!   return type (`(MALLOC_FREE_STRUCT *)` vs `(pfnAlloc, pfnFree)`, `void` vs
//!   `RPC_STATUS`) cannot be corroborated without guessing.
//! - `data_from_ndr`, `data_into_ndr`, `data_size_ndr`, `tree_into_ndr`,
//!   `tree_peek_ndr`, `tree_size_ndr`: absent from all Windows SDK and Wine
//!   headers, absent from x64 `lib-common/rpcrt4.def`, and absent from retail
//!   Win10 `10.0.10240` x64 and Win11 `10.0.26100` x64 `rpcrt4.dll` + PDBs.
//!   Retail Win10 `10.0.10240.16384` x86 disassembly (`_data_*_ndr@16` /
//!   `_tree_*_ndr@16`, RVA `0x81090..0x81def`) confirms these are MIDL 1.0
//!   (Windows NT 3.x) 32-bit ASCII struct walkers whose pointer opcodes (`'p'`,
//!   `'s'`, `'z'`) hardcode 32-bit pointer loads/strides and 32-bit wire
//!   backpatching (`[esi - 4]`) with no defined Win64 ABI.
//!
//! # Scope and limitations
//! - Purely guest-local in-process NDR32 `-Oi` marshaling/unmarshaling and
//!   async notification registration; no external network, host identity, or
//!   synthetic/fabricated records.
//! - No internal `Mutex` is ever held across guest callbacks (`GetDestCtx`,
//!   `GetBuffer`, `pfnAllocate`, `pfnFree`, user-marshal routines).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::asynchronous;
use super::context;
use super::ndr::{
    convert, full_pointer, read,
    stub::{self, access, channel, scalar_layout, set, simple, window},
    tables::MEMORY_BYTES,
    types::{self, Action},
};
use super::retail50::NDR_TYPE_FLAGS;
use super::ss;
use super::{BAD_STUB_DATA as BAD, OK, OUT_OF_MEMORY};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ptr;
use std::sync::{LazyLock, Mutex};

type Result<T> = std::result::Result<T, i32>;

// ---------------------------------------------------------------------------
// Documented RPC / NDR error codes & bounds
// ---------------------------------------------------------------------------

const INVALID_BOUND: i32 = 1734; // 0x6c6 RPC_S_INVALID_BOUND
const INTERNAL_ERROR: i32 = 1766; // 0x6e6 RPC_S_INTERNAL_ERROR

const MAX_PARAMS: usize = 64;
const MAX_STACK_BYTES: usize = 4096;
const MAX_LIVE_QUEUES: usize = 4096;
const MAX_OUT_DEPTH: usize = 64;
const MAX_OUT_ALLOC: usize = 16 << 20;

const MEML_SIGNATURE: u32 = 0x4d45_4d4c; // 'MEML'
const QUEUE_TOKEN_PREFIX: usize = 0x4e53_5100_0000_0000; // 'NSQ\0...'

// ---------------------------------------------------------------------------
// Win64 RPC_MESSAGE / MIDL_STUB_DESC / MIDL_STUB_MESSAGE offsets (rpcndr.h)
// ---------------------------------------------------------------------------

const RPC_MSG_SIZE: usize = 0x50;
const RPC_MSG_HANDLE: usize = 0x00;
const RPC_MSG_DATA_REP: usize = 0x08;
const RPC_MSG_BUFFER: usize = 0x10;
const RPC_MSG_BUFFER_LEN: usize = 0x18;

const STUB_DESC_MIN_SIZE: usize = 0x50;
const STUB_DESC_FORMAT_TYPES: usize = 0x40;

const STUB_MSG_MIN_SIZE: usize = 0x140; // through pMemoryList (+0x138..+0x140)
const STUB_RPC_MSG: usize = 0x00;
const STUB_BUFFER: usize = 0x08;
const STUB_BUFFER_START: usize = 0x10;
const STUB_BUFFER_END: usize = 0x18;
const STUB_BUFFER_LENGTH: usize = 0x28;
const STUB_MEMORY: usize = 0x30;
const STUB_ALLOC_ALL_NODES: usize = 0x40;
const STUB_CORR_INC: usize = 0x60;
const STUB_STACK_TOP: usize = 0x88;
const STUB_FULL_PTR_XLAT: usize = 0xb0;
const STUB_BITFIELDS: usize = 0xc0;
const STUB_SAVED_CTX_HANDLES: usize = 0xd0;
const STUB_PARAM_NUMBER: usize = 0xd8;
const STUB_ARG_QUEUE: usize = 0x108;
const STUB_MEMORY_LIST: usize = 0x138;

const BITFIELD_HAS_RETURN: u32 = 1 << 3;

// -Oi procedure header flags (ndrtypes.h / ndr_stubless.h)
const OI_FULL_PTR_USED: u8 = 0x01;
const OI_RPCSS_ALLOC_USED: u8 = 0x02;
const OI_OBJECT_PROC: u8 = 0x04;
const OI_HAS_RPCFLAGS: u8 = 0x08;

// -Oi parameter direction tokens (ndrtypes.h)
const FC_IN_PARAM: u8 = 0x4d;
const FC_IN_PARAM_BASETYPE: u8 = 0x4e;
const FC_IN_PARAM_NO_FREE_INST: u8 = 0x4f;
const FC_IN_OUT_PARAM: u8 = 0x50;
const FC_OUT_PARAM: u8 = 0x51;
const FC_RETURN_PARAM: u8 = 0x52;
const FC_RETURN_PARAM_BASETYPE: u8 = 0x53;

const FC_RP: u8 = 0x11;
const FC_BIND_CONTEXT: u8 = 0x30;
const FC_BIND_PRIMITIVE: u8 = 0x32;
const FC_SUPPLEMENT: u8 = 0xb6;

// ---------------------------------------------------------------------------
// Host-side server call queue registry (never holds locks across callbacks)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ParamEntry {
    type_format: usize,
    is_basetype: bool,
    basetype_code: u8,
    is_out: bool,
    is_return: bool,
    is_by_value: bool,
    needs_out_init: bool,
    arg_ptr: usize,
    arg_slot: usize,
    param_index: i32,
    context_handle: usize,
}

struct ServerQueue {
    token: usize,
    rpc_msg: usize,
    channel: usize,
    params: Vec<ParamEntry>,
}

#[derive(Default)]
struct QueueRegistry {
    next_id: u32,
    live: HashMap<usize, ServerQueue>,
}

static SERVER_QUEUES: LazyLock<Mutex<QueueRegistry>> = LazyLock::new(Default::default);

// ---------------------------------------------------------------------------
// Guarded pointer & range helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
}

fn is_executable_range(base: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let last = base.saturating_add(len - 1);
    crate::unwind::is_validated_guest_callback_target(base)
        || crate::unwind::is_validated_guest_callback_target(last)
}

unsafe fn rel_format(base: usize, offset_pos: usize) -> Result<usize> {
    let field = base.checked_add(offset_pos).ok_or(BAD)?;
    let rel = read::<i16>(field, 0)?;
    field.checked_add_signed(rel as isize).ok_or(BAD)
}

// ---------------------------------------------------------------------------
// Rollback guard for partial NdrServerUnmarshall setup
// ---------------------------------------------------------------------------

struct UnmarshalGuard {
    stub_msg: usize,
    xlat: Option<usize>,
    rpcss_enabled: bool,
    armed: bool,
}

impl UnmarshalGuard {
    fn new(stub_msg: usize) -> Self {
        Self {
            stub_msg,
            xlat: None,
            rpcss_enabled: false,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for UnmarshalGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        unsafe {
            if self.rpcss_enabled {
                let _ = ss::disable_stub(self.stub_msg);
            }
            if let Some(xlat) = self.xlat {
                full_pointer::destroy(xlat);
                if access(self.stub_msg, STUB_FULL_PTR_XLAT + size_of::<usize>(), true).is_ok() {
                    set(self.stub_msg, STUB_FULL_PTR_XLAT, 0usize);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Inline basetype unmarshaling into a Win64 8-byte parameter slot
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum InlineScalar {
    ZeroU8,
    ZeroU16,
    SignI32,
    ZeroU32,
    RawU64,
    Ignore,
}

unsafe fn unmarshall_basetype_slot(stub_msg: usize, arg_slot: usize, format_char: u8) -> Result<()> {
    let (align, wire, kind) = match format_char {
        0x01..=0x04 => (1usize, 1usize, InlineScalar::ZeroU8),
        0x05..=0x07 | 0x0d => (2, 2, InlineScalar::ZeroU16),
        0x08..=0x0a | 0x0e | 0x10 | 0xb8 => (4, 4, InlineScalar::SignI32),
        0xb9 => (4, 4, InlineScalar::ZeroU32),
        0x0b | 0x0c => (8, 8, InlineScalar::RawU64),
        0x0f => (1, 0, InlineScalar::Ignore),
        _ => return Err(INTERNAL_ERROR),
    };
    access(arg_slot, size_of::<u64>(), true)?;
    if is_executable_range(arg_slot, size_of::<u64>()) {
        return Err(BAD);
    }
    if matches!(kind, InlineScalar::Ignore) {
        let cursor = read::<usize>(stub_msg, STUB_BUFFER)?;
        let start = read::<usize>(stub_msg, STUB_BUFFER_START)?;
        let end = read::<usize>(stub_msg, STUB_BUFFER_END)?;
        if cursor > end || (start != 0 && cursor < start) {
            return Err(BAD);
        }
        return Ok(());
    }
    let range = window(stub_msg, align, wire, false)?;
    let value: u64 = match kind {
        InlineScalar::ZeroU8 => u64::from((range.aligned as *const u8).read_unaligned()),
        InlineScalar::ZeroU16 => u64::from((range.aligned as *const u16).read_unaligned()),
        InlineScalar::SignI32 => i64::from((range.aligned as *const i32).read_unaligned()) as u64,
        InlineScalar::ZeroU32 => u64::from((range.aligned as *const u32).read_unaligned()),
        InlineScalar::RawU64 => (range.aligned as *const u64).read_unaligned(),
        InlineScalar::Ignore => unreachable!(),
    };
    (arg_slot as *mut u64).write_unaligned(value);
    set(stub_msg, STUB_BUFFER, range.next);
    Ok(())
}

// ---------------------------------------------------------------------------
// Result-returning [out] parameter initialization (matches NdrOutInit contract)
// ---------------------------------------------------------------------------

unsafe fn out_type_memory_size(stub_msg: usize, format: usize) -> Result<usize> {
    let fc = read::<u8>(format, 0)?;
    match fc {
        0x01..=0x10 | 0xb8 | 0xb9 => Ok(MEMORY_BYTES[fc as usize] as usize),
        0x11..=0x14 | 0x2f => Ok(size_of::<usize>()),
        // FC_STRUCT, FC_PSTRUCT, FC_BOGUS_STRUCT, FC_HARD_STRUCT
        0x15 | 0x16 | 0x1a | 0xb1 => Ok(read::<u16>(format, 2)? as usize),
        // FC_SMFARRAY
        0x1d => Ok(read::<u16>(format, 2)? as usize),
        // FC_LGFARRAY
        0x1e => {
            let sz = read::<u32>(format, 2)? as usize;
            if sz > MAX_OUT_ALLOC {
                return Err(INVALID_BOUND);
            }
            Ok(sz)
        }
        // FC_C_CSTRING / FC_C_BSTRING / FC_C_WSTRING without known conformance -> INVALID_BOUND
        0x22 | 0x23 | 0x25 => Err(INVALID_BOUND),
        // Non-conformant fixed strings (FC_CSTRING / FC_WSTRING)
        0x26 => Ok(read::<u16>(format, 2)? as usize),
        0x29 => (read::<u16>(format, 2)? as usize)
            .checked_mul(2)
            .ok_or(INVALID_BOUND),
        // FC_ENCAPSULATED_UNION
        0x2a => {
            let switch_and_size = read::<u8>(format, 1)?;
            let header = (switch_and_size >> 4) as usize;
            let arms = rel_format(format, 2)?;
            let body = read::<u16>(arms, 0)? as usize;
            header.checked_add(body).ok_or(INVALID_BOUND)
        }
        // FC_NON_ENCAPSULATED_UNION
        0x2b => {
            let corr_inc = read::<u8>(stub_msg, STUB_CORR_INC)? as usize;
            let arms = rel_format(format, 6 + corr_inc)?;
            Ok(read::<u16>(arms, 0)? as usize)
        }
        // FC_USER_MARSHAL
        0xb4 => Ok(read::<u16>(format, 4)? as usize),
        // FC_RANGE
        0xb7 => {
            let base = (read::<u8>(format, 1)? & 0x0f) as usize;
            let sz = MEMORY_BYTES[base] as usize;
            if sz == 0 {
                return Err(INTERNAL_ERROR);
            }
            Ok(sz)
        }
        _ => Err(INTERNAL_ERROR),
    }
}

unsafe fn out_init_param(stub_msg: usize, mut format: usize, mut pp_arg: usize) -> Result<()> {
    if stub_msg == 0 || format == 0 || pp_arg == 0 {
        return Err(BAD);
    }
    for _ in 0..MAX_OUT_DEPTH {
        access(pp_arg, size_of::<usize>(), true)?;
        if is_executable_range(pp_arg, size_of::<usize>()) {
            return Err(BAD);
        }
        let orig_fmt = format;
        let mut fmt = format;
        let mut fc = read::<u8>(fmt, 0)?;
        let mut computed_size: Option<usize> = None;

        if NDR_TYPE_FLAGS[fc as usize] & 0x0200 != 0 {
            let flags = read::<u8>(fmt, 1)?;
            if flags & 0x08 != 0 {
                // FC_SIMPLE_POINTER
                let base_fc = read::<u8>(fmt, 2)?;
                if NDR_TYPE_FLAGS[base_fc as usize] & 0x01 == 0 {
                    return Err(BAD);
                }
                computed_size = Some(MEMORY_BYTES[base_fc as usize] as usize);
            } else if flags & 0x10 != 0 {
                // FC_POINTER_DEREF
                computed_size = Some(size_of::<usize>());
            } else {
                fmt = rel_format(fmt, 2)?;
                fc = read::<u8>(fmt, 0)?;
            }
        }

        if computed_size.is_none() {
            if fc == FC_SUPPLEMENT {
                fmt = rel_format(fmt, 2)?;
                fc = read::<u8>(fmt, 0)?;
            }
            if fc == FC_BIND_CONTEXT {
                let attr = read::<u8>(fmt, 1)?;
                let descriptor = context::server::read_stub(stub_msg, Some(fmt), true)?;
                let value = if attr & 0x80 != 0 {
                    descriptor.checked_add(16).ok_or(BAD)?
                } else {
                    read::<usize>(descriptor, 16)?
                };
                access(pp_arg, size_of::<usize>(), true)?;
                set(pp_arg, 0, value);
                return Ok(());
            }
            computed_size = Some(out_type_memory_size(stub_msg, fmt)?);
        }

        let size = computed_size.unwrap();
        let alloc_ctx = read::<usize>(stub_msg, STUB_ALLOC_ALL_NODES)?;
        let ptr_addr = if alloc_ctx != 0 {
            access(alloc_ctx, 0x1c, true)?;
            if is_executable_range(alloc_ctx, 0x1c) {
                return Err(BAD);
            }
            let cur = read::<usize>(alloc_ctx, 0)?;
            let begin = read::<usize>(alloc_ctx, 0x08)?;
            let end = read::<usize>(alloc_ctx, 0x10)?;
            let fixed_patch = read::<u32>(alloc_ctx, 0x18)?;
            let overflow_err = if fixed_patch != 0 { BAD } else { INTERNAL_ERROR };
            let aligned = cur.checked_next_multiple_of(8).ok_or(overflow_err)?;
            let next = aligned.checked_add(size).ok_or(overflow_err)?;
            if aligned < begin || next < begin || next > end {
                return Err(overflow_err);
            }
            if size > 0 {
                access(aligned, size, true)?;
                if is_executable_range(aligned, size)
                    || ranges_overlap(aligned, size, pp_arg, size_of::<usize>())
                    || ranges_overlap(aligned, size, stub_msg, STUB_MSG_MIN_SIZE)
                    || ranges_overlap(aligned, size, alloc_ctx, 0x1c)
                {
                    return Err(BAD);
                }
            }
            if aligned == begin && fixed_patch == 0 {
                let mem_list = read::<usize>(stub_msg, STUB_MEMORY_LIST)?;
                if mem_list == 0 {
                    return Err(INTERNAL_ERROR);
                }
                access(mem_list, 24, true)?;
                if is_executable_range(mem_list, 24)
                    || read::<u32>(mem_list, 0)? != MEML_SIGNATURE
                {
                    return Err(INTERNAL_ERROR);
                }
                let stored = read::<u32>(mem_list, 4)? as usize;
                if mem_list.checked_sub(stored) != Some(aligned) {
                    return Err(INTERNAL_ERROR);
                }
                set(mem_list, 8, pp_arg);
            }
            set(alloc_ctx, 0, next);
            aligned
        } else {
            if size > MAX_OUT_ALLOC {
                return Err(OUT_OF_MEMORY);
            }
            let allocated = stub::allocate(stub_msg, size)? as usize;
            access(pp_arg, size_of::<usize>(), true)?;
            if is_executable_range(pp_arg, size_of::<usize>())
                || (size > 0
                    && (is_executable_range(allocated, size)
                        || ranges_overlap(allocated, size, pp_arg, size_of::<usize>())
                        || ranges_overlap(allocated, size, stub_msg, STUB_MSG_MIN_SIZE)))
            {
                return Err(BAD);
            }
            let mem_list = read::<usize>(stub_msg, STUB_MEMORY_LIST)?;
            if mem_list != 0
                && access(mem_list, 24, true).is_ok()
                && read::<u32>(mem_list, 0) == Ok(MEML_SIGNATURE)
            {
                set(mem_list, 8, pp_arg);
            }
            allocated
        };

        set(pp_arg, 0, ptr_addr);
        if size > 0 {
            ptr::write_bytes(ptr_addr as *mut u8, 0, size);
        }

        if read::<u8>(orig_fmt, 0)? == FC_RP && (read::<u8>(orig_fmt, 1)? & 0x10) != 0 {
            let next_fmt = rel_format(orig_fmt, 2)?;
            if read::<u8>(next_fmt, 0)? == FC_RP {
                pp_arg = ptr_addr;
                format = next_fmt;
                continue;
            }
        }
        return Ok(());
    }
    Err(BAD)
}

// ---------------------------------------------------------------------------
// Core NdrServerUnmarshall implementation
// ---------------------------------------------------------------------------

unsafe fn server_unmarshall(
    p_channel: usize,
    p_rpc_msg: usize,
    p_stub_msg: usize,
    p_stub_desc: usize,
    p_format: usize,
    p_param_list: usize,
) -> Result<i32> {
    if p_rpc_msg == 0 || p_stub_msg == 0 || p_stub_desc == 0 || p_format == 0 || p_param_list == 0
    {
        return Err(BAD);
    }
    access(p_stub_msg, STUB_MSG_MIN_SIZE, true)?;
    if is_executable_range(p_stub_msg, STUB_MSG_MIN_SIZE) {
        return Err(BAD);
    }
    access(p_rpc_msg, RPC_MSG_SIZE, false)?;
    access(p_stub_desc, STUB_DESC_MIN_SIZE, false)?;
    if ranges_overlap(p_stub_msg, STUB_MSG_MIN_SIZE, p_rpc_msg, RPC_MSG_SIZE)
        || ranges_overlap(p_stub_msg, STUB_MSG_MIN_SIZE, p_param_list, size_of::<usize>())
        || ranges_overlap(p_rpc_msg, RPC_MSG_SIZE, p_param_list, size_of::<usize>())
    {
        return Err(BAD);
    }

    // Retire any prior queue bound to this stub message before re-initializing.
    {
        defer_lock(&SERVER_QUEUES).live.remove(&p_stub_msg);
    }
    set(p_stub_msg, STUB_ARG_QUEUE, 0usize);

    // Parse -Oi NDR_PROC_HEADER / NDR_PROC_HEADER_RPC.
    let oi_flags = read::<u8>(p_format, 1)?;
    let f_full_ptr = (oi_flags & OI_FULL_PTR_USED) != 0;
    let f_rpcss = (oi_flags & OI_RPCSS_ALLOC_USED) != 0;
    let f_object = (oi_flags & OI_OBJECT_PROC) != 0;
    let f_has_rpc_flags = (oi_flags & OI_HAS_RPCFLAGS) != 0;

    let header_len = if f_has_rpc_flags { 10usize } else { 6usize };
    let proc_stack_size = read::<u16>(p_format, header_len - 2)? as usize;
    if proc_stack_size > MAX_STACK_BYTES {
        return Err(BAD);
    }
    let mut fmt = p_format.checked_add(header_len).ok_or(BAD)?;

    // Explicit handle descriptor (immediately after NDR_PROC_HEADER).
    let handle_fc = read::<u8>(fmt, 0)?;
    if handle_fc == FC_BIND_PRIMITIVE {
        let h_flags = read::<u8>(fmt, 1)?;
        let h_offset = read::<u16>(fmt, 2)? as usize;
        if h_offset > MAX_STACK_BYTES {
            return Err(BAD);
        }
        let mut target_slot = p_param_list.checked_add(h_offset).ok_or(BAD)?;
        if (h_flags & 0x80) != 0 {
            target_slot = read::<usize>(target_slot, 0)?;
        }
        access(target_slot, size_of::<usize>(), true)?;
        if is_executable_range(target_slot, size_of::<usize>())
            || ranges_overlap(target_slot, size_of::<usize>(), p_stub_msg, STUB_MSG_MIN_SIZE)
        {
            return Err(BAD);
        }
        let rpc_handle = read::<usize>(p_rpc_msg, RPC_MSG_HANDLE)?;
        set(target_slot, 0, rpc_handle);
    }
    if (NDR_TYPE_FLAGS[handle_fc as usize] & 0x0100) != 0 {
        let step = if handle_fc == FC_BIND_PRIMITIVE { 4 } else { 6 };
        fmt = fmt.checked_add(step).ok_or(BAD)?;
    }

    // Initialize MIDL_STUB_MESSAGE (no host lock held across channel->GetDestCtx).
    if p_channel == 0 {
        stub::initialize(p_rpc_msg, p_stub_msg, p_stub_desc, None)?;
    } else {
        channel::stub_initialize(p_rpc_msg, p_stub_msg, p_stub_desc, p_channel)?;
    }
    access(p_stub_msg, STUB_MSG_MIN_SIZE, true)?;
    set(p_stub_msg, STUB_ARG_QUEUE, 0usize);

    let mut guard = UnmarshalGuard::new(p_stub_msg);

    if f_full_ptr {
        let xlat = full_pointer::init(0, 1)?; // XLAT_SERVER = 1
        set(p_stub_msg, STUB_FULL_PTR_XLAT, xlat);
        guard.xlat = Some(xlat);
    }

    set(p_stub_msg, STUB_STACK_TOP, p_param_list);

    if f_rpcss {
        ss::enable_stub(p_stub_msg)?;
        guard.rpcss_enabled = true;
    }

    // Endianness/representation conversion for non-local wire messages.
    let data_rep = read::<u32>(p_rpc_msg, RPC_MSG_DATA_REP)?;
    if (data_rep & 0xffff) != 0x10 {
        convert::convert(p_stub_msg, fmt, None)?;
    }

    let format_types = read::<usize>(p_stub_desc, STUB_DESC_FORMAT_TYPES)?;
    let mut arg_cursor = p_param_list;
    if f_object {
        arg_cursor = arg_cursor.checked_add(size_of::<usize>()).ok_or(BAD)?;
    }

    set(p_stub_msg, STUB_PARAM_NUMBER, 0i32);
    let mut params = Vec::new();
    let mut has_return = false;
    let mut param_index = 0i32;

    loop {
        let dir = read::<u8>(fmt, 0)?;
        if !matches!(
            dir,
            FC_IN_PARAM
                | FC_IN_PARAM_BASETYPE
                | FC_IN_PARAM_NO_FREE_INST
                | FC_IN_OUT_PARAM
                | FC_OUT_PARAM
                | FC_RETURN_PARAM
                | FC_RETURN_PARAM_BASETYPE
        ) {
            break;
        }
        if params.len() >= MAX_PARAMS {
            return Err(BAD);
        }
        params.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;

        match dir {
            FC_IN_PARAM_BASETYPE => {
                let base_fc = read::<u8>(fmt, 1)?;
                if ranges_overlap(arg_cursor, size_of::<u64>(), p_stub_msg, STUB_MSG_MIN_SIZE) {
                    return Err(BAD);
                }
                unmarshall_basetype_slot(p_stub_msg, arg_cursor, base_fc)?;
                params.push(ParamEntry {
                    type_format: fmt.checked_add(1).ok_or(BAD)?,
                    is_basetype: true,
                    basetype_code: base_fc,
                    is_out: false,
                    is_return: false,
                    is_by_value: false,
                    needs_out_init: false,
                    arg_ptr: arg_cursor,
                    arg_slot: arg_cursor,
                    param_index,
                    context_handle: 0,
                });
                arg_cursor = arg_cursor.checked_add(size_of::<usize>()).ok_or(BAD)?;
                fmt = fmt.checked_add(2).ok_or(BAD)?;
            }
            FC_IN_PARAM | FC_IN_PARAM_NO_FREE_INST | FC_IN_OUT_PARAM => {
                let stack_slots = read::<u8>(fmt, 1)? as usize;
                let type_off = read::<u16>(fmt, 2)? as usize;
                if format_types == 0 {
                    return Err(BAD);
                }
                let type_fmt = format_types.checked_add(type_off).ok_or(BAD)?;
                let type_fc = read::<u8>(type_fmt, 0)?;
                let is_by_value = (NDR_TYPE_FLAGS[type_fc as usize] & 0x80) != 0;
                let slot_bytes = stack_slots
                    .max(1)
                    .checked_mul(size_of::<usize>())
                    .ok_or(BAD)?;
                if slot_bytes > MAX_STACK_BYTES {
                    return Err(BAD);
                }
                access(arg_cursor, slot_bytes, true)?;
                if is_executable_range(arg_cursor, slot_bytes)
                    || ranges_overlap(arg_cursor, slot_bytes, p_stub_msg, STUB_MSG_MIN_SIZE)
                {
                    return Err(BAD);
                }
                let resolved = if is_by_value {
                    let mut mem = arg_cursor;
                    types::dispatch(
                        Action::Unmarshal(false),
                        p_stub_msg,
                        ptr::addr_of_mut!(mem) as usize,
                        type_fmt,
                    )?;
                    mem
                } else {
                    set(arg_cursor, 0, 0usize);
                    types::dispatch(Action::Unmarshal(false), p_stub_msg, arg_cursor, type_fmt)?;
                    read::<usize>(arg_cursor, 0)?
                };
                params.push(ParamEntry {
                    type_format: type_fmt,
                    is_basetype: false,
                    basetype_code: 0,
                    is_out: dir == FC_IN_OUT_PARAM,
                    is_return: false,
                    is_by_value,
                    needs_out_init: false,
                    arg_ptr: resolved,
                    arg_slot: arg_cursor,
                    param_index,
                    context_handle: 0,
                });
                arg_cursor = arg_cursor.checked_add(slot_bytes).ok_or(BAD)?;
                fmt = fmt.checked_add(4).ok_or(BAD)?;
            }
            FC_OUT_PARAM => {
                let stack_slots = read::<u8>(fmt, 1)? as usize;
                let type_off = read::<u16>(fmt, 2)? as usize;
                if format_types == 0 {
                    return Err(BAD);
                }
                let type_fmt = format_types.checked_add(type_off).ok_or(BAD)?;
                let type_fc = read::<u8>(type_fmt, 0)?;
                let is_by_value = (NDR_TYPE_FLAGS[type_fc as usize] & 0x80) != 0;
                let slot_bytes = stack_slots
                    .max(1)
                    .checked_mul(size_of::<usize>())
                    .ok_or(BAD)?;
                if slot_bytes > MAX_STACK_BYTES {
                    return Err(BAD);
                }
                access(arg_cursor, slot_bytes, true)?;
                if is_executable_range(arg_cursor, slot_bytes)
                    || ranges_overlap(arg_cursor, slot_bytes, p_stub_msg, STUB_MSG_MIN_SIZE)
                {
                    return Err(BAD);
                }
                set(arg_cursor, 0, 0usize);
                params.push(ParamEntry {
                    type_format: type_fmt,
                    is_basetype: false,
                    basetype_code: 0,
                    is_out: true,
                    is_return: false,
                    is_by_value,
                    needs_out_init: true,
                    arg_ptr: 0,
                    arg_slot: arg_cursor,
                    param_index,
                    context_handle: 0,
                });
                arg_cursor = arg_cursor.checked_add(slot_bytes).ok_or(BAD)?;
                fmt = fmt.checked_add(4).ok_or(BAD)?;
            }
            FC_RETURN_PARAM => {
                let type_off = read::<u16>(fmt, 2)? as usize;
                if format_types == 0 {
                    return Err(BAD);
                }
                let type_fmt = format_types.checked_add(type_off).ok_or(BAD)?;
                let type_fc = read::<u8>(type_fmt, 0)?;
                let is_by_value = (NDR_TYPE_FLAGS[type_fc as usize] & 0x80) != 0;
                access(arg_cursor, size_of::<usize>(), true)?;
                if is_executable_range(arg_cursor, size_of::<usize>())
                    || ranges_overlap(arg_cursor, size_of::<usize>(), p_stub_msg, STUB_MSG_MIN_SIZE)
                {
                    return Err(BAD);
                }
                let mut ctx_handle = 0usize;
                if type_fc == FC_BIND_CONTEXT {
                    ctx_handle = context::server::read_stub(p_stub_msg, Some(type_fmt), true)?;
                    let saved = read::<usize>(p_stub_msg, STUB_SAVED_CTX_HANDLES)?;
                    if saved != 0 {
                        let off = (param_index as usize)
                            .checked_mul(size_of::<usize>())
                            .ok_or(BAD)?;
                        let dst = saved.checked_add(off).ok_or(BAD)?;
                        access(dst, size_of::<usize>(), true)?;
                        set(dst, 0, ctx_handle);
                    }
                }
                params.push(ParamEntry {
                    type_format: type_fmt,
                    is_basetype: false,
                    basetype_code: 0,
                    is_out: true,
                    is_return: true,
                    is_by_value,
                    needs_out_init: false,
                    arg_ptr: if is_by_value { arg_cursor } else { 0 },
                    arg_slot: arg_cursor,
                    param_index,
                    context_handle: ctx_handle,
                });
                has_return = true;
                let bf = read::<u32>(p_stub_msg, STUB_BITFIELDS)?;
                set(p_stub_msg, STUB_BITFIELDS, bf | BITFIELD_HAS_RETURN);
                break;
            }
            FC_RETURN_PARAM_BASETYPE => {
                let base_fc = read::<u8>(fmt, 1)?;
                if base_fc != 0x0f {
                    scalar_layout(base_fc)?;
                }
                access(arg_cursor, size_of::<u64>(), true)?;
                if is_executable_range(arg_cursor, size_of::<u64>())
                    || ranges_overlap(arg_cursor, size_of::<u64>(), p_stub_msg, STUB_MSG_MIN_SIZE)
                {
                    return Err(BAD);
                }
                params.push(ParamEntry {
                    type_format: fmt.checked_add(1).ok_or(BAD)?,
                    is_basetype: true,
                    basetype_code: base_fc,
                    is_out: true,
                    is_return: true,
                    is_by_value: false,
                    needs_out_init: false,
                    arg_ptr: arg_cursor,
                    arg_slot: arg_cursor,
                    param_index,
                    context_handle: 0,
                });
                has_return = true;
                let bf = read::<u32>(p_stub_msg, STUB_BITFIELDS)?;
                set(p_stub_msg, STUB_BITFIELDS, bf | BITFIELD_HAS_RETURN);
                break;
            }
            _ => unreachable!(),
        }

        param_index = param_index.checked_add(1).ok_or(BAD)?;
        set(p_stub_msg, STUB_PARAM_NUMBER, param_index);
    }

    // Second pass: initialize [out] parameters (NdrOutInit semantics).
    for entry in &mut params {
        if !entry.needs_out_init {
            continue;
        }
        set(p_stub_msg, STUB_PARAM_NUMBER, entry.param_index);
        out_init_param(p_stub_msg, entry.type_format, entry.arg_slot)?;
        entry.arg_ptr = read::<usize>(entry.arg_slot, 0)?;
    }

    // Verify wire cursor stayed within pRpcMsg->Buffer[0..BufferLength].
    let buf_cur = read::<usize>(p_stub_msg, STUB_BUFFER)?;
    let msg_buf = read::<usize>(p_rpc_msg, RPC_MSG_BUFFER)?;
    let msg_len = read::<u32>(p_rpc_msg, RPC_MSG_BUFFER_LEN)? as usize;
    let consumed = buf_cur.checked_sub(msg_buf).ok_or(BAD)?;
    if consumed > msg_len {
        return Err(BAD);
    }

    // Publish host-tracked server parameter queue and bind opaque token.
    let token = {
        let mut reg = defer_lock(&SERVER_QUEUES);
        if reg.live.len() >= MAX_LIVE_QUEUES && !reg.live.contains_key(&p_stub_msg) {
            return Err(OUT_OF_MEMORY);
        }
        reg.live.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        reg.next_id = reg.next_id.checked_add(1).ok_or(OUT_OF_MEMORY)?;
        let token = QUEUE_TOKEN_PREFIX | (reg.next_id as usize);
        reg.live.insert(
            p_stub_msg,
            ServerQueue {
                token,
                rpc_msg: p_rpc_msg,
                channel: p_channel,
                params,
            },
        );
        token
    };
    set(p_stub_msg, STUB_ARG_QUEUE, token);
    guard.disarm();
    Ok(i32::from(has_return))
}

// ---------------------------------------------------------------------------
// Core NdrServerMarshall implementation
// ---------------------------------------------------------------------------

unsafe fn server_marshal(
    p_this: usize,
    p_channel: usize,
    p_stub_msg: usize,
    p_format: usize,
) -> Result<()> {
    if p_stub_msg == 0 {
        return Err(BAD);
    }
    access(p_stub_msg, STUB_MSG_MIN_SIZE, true)?;
    if is_executable_range(p_stub_msg, STUB_MSG_MIN_SIZE) {
        return Err(BAD);
    }
    if p_format != 0 {
        access(p_format, 2, false)?;
    }
    let token = read::<usize>(p_stub_msg, STUB_ARG_QUEUE)?;
    if token == 0 {
        return Err(BAD);
    }
    let rpc_msg = read::<usize>(p_stub_msg, STUB_RPC_MSG)?;

    // Consume live queue atomically under lock, then drop lock before any
    // sizing, GetBuffer callback, or marshaling call.
    let mut queue = {
        let mut reg = defer_lock(&SERVER_QUEUES);
        let matches = reg
            .live
            .get(&p_stub_msg)
            .is_some_and(|q| q.token == token && q.rpc_msg == rpc_msg && q.channel == p_channel);
        if !matches {
            return Err(BAD);
        }
        reg.live.remove(&p_stub_msg).ok_or(BAD)?
    };
    set(p_stub_msg, STUB_ARG_QUEUE, 0usize);
    set(p_stub_msg, STUB_MEMORY, 0usize);
    set(p_stub_msg, STUB_BUFFER_LENGTH, 0u32);

    // Pass 1: size all [out] / [in, out] / return parameters.
    for entry in &mut queue.params {
        if !entry.is_out {
            continue;
        }
        if entry.is_return && entry.is_basetype {
            if entry.basetype_code != 0x0f {
                // Match retail NdrServerMarshall (0x8a47c): reserve 16 bytes so
                // any 1..8 byte scalar plus alignment padding fits even if a
                // custom channel returns an unaligned reply buffer.
                let cur = read::<u32>(p_stub_msg, STUB_BUFFER_LENGTH)?;
                let next = cur.checked_add(16).ok_or(BAD)?;
                set(p_stub_msg, STUB_BUFFER_LENGTH, next);
            }
            continue;
        }
        if !entry.is_basetype {
            let resolved = if entry.is_by_value {
                entry.arg_slot
            } else {
                read::<usize>(entry.arg_slot, 0)?
            };
            entry.arg_ptr = resolved;
            if entry.is_return
                && read::<u8>(entry.type_format, 0)? == FC_BIND_CONTEXT
                && entry.context_handle != 0
            {
                let user_slot = entry.context_handle.checked_add(16).ok_or(BAD)?;
                access(user_slot, size_of::<usize>(), true)?;
                set(user_slot, 0, resolved);
                entry.arg_ptr = user_slot;
            }
            types::dispatch(Action::Size, p_stub_msg, entry.arg_ptr, entry.type_format)?;
        }
    }

    // Pass 2: acquire reply buffer (no lock held across channel->GetBuffer).
    let requested = read::<u32>(p_stub_msg, STUB_BUFFER_LENGTH)?;
    if p_channel == 0 {
        access(rpc_msg, RPC_MSG_SIZE, true)?;
        let handle = read::<usize>(rpc_msg, RPC_MSG_HANDLE)?;
        stub::get_buffer(p_stub_msg, requested, handle)?;
    } else {
        if p_this == 0 {
            return Err(BAD);
        }
        channel::stub_get(p_this, p_channel, p_stub_msg)?;
    }

    // Pass 3: marshal all [out] / [in, out] / return parameters.
    for entry in &queue.params {
        if !entry.is_out {
            continue;
        }
        set(p_stub_msg, STUB_PARAM_NUMBER, entry.param_index);
        if entry.is_basetype {
            simple(p_stub_msg, entry.arg_ptr, entry.basetype_code, true)?;
        } else {
            types::dispatch(
                Action::Marshal,
                p_stub_msg,
                entry.arg_ptr,
                entry.type_format,
            )?;
        }
    }

    // Pass 4: commit exact reply byte count to pRpcMsg->BufferLength.
    let rpc_msg = read::<usize>(p_stub_msg, STUB_RPC_MSG)?;
    access(rpc_msg, RPC_MSG_SIZE, true)?;
    let buf_cur = read::<usize>(p_stub_msg, STUB_BUFFER)?;
    let msg_buf = read::<usize>(rpc_msg, RPC_MSG_BUFFER)?;
    let cap = read::<u32>(rpc_msg, RPC_MSG_BUFFER_LEN)? as usize;
    let used = buf_cur.checked_sub(msg_buf).ok_or(BAD)?;
    if used > cap {
        return Err(BAD);
    }
    set(rpc_msg, RPC_MSG_BUFFER_LEN, used as u32);
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NdrServerUnmarshall(
    p_channel: *mut u8,
    p_rpc_msg: *mut u8,
    p_stub_msg: *mut u8,
    p_stub_desc: *const u8,
    p_format: *const u8,
    p_param_list: *mut u8,
) -> i32 {
    match server_unmarshall(
        p_channel as usize,
        p_rpc_msg as usize,
        p_stub_msg as usize,
        p_stub_desc as usize,
        p_format as usize,
        p_param_list as usize,
    ) {
        Ok(has_return) => has_return,
        Err(code) => {
            crate::unwind::raise_export_exception(
                NdrServerUnmarshall as *const () as usize,
                "rpcrt4.dll",
                "NdrServerUnmarshall",
                code as u32,
                &[],
            );
            0
        }
    }
}

pub unsafe extern "win64" fn NdrServerMarshall(
    p_this: *mut u8,
    p_channel: *mut u8,
    p_stub_msg: *mut u8,
    p_format: *const u8,
) {
    if let Err(code) = server_marshal(
        p_this as usize,
        p_channel as usize,
        p_stub_msg as usize,
        p_format as usize,
    ) {
        crate::unwind::raise_export_exception(
            NdrServerMarshall as *const () as usize,
            "rpcrt4.dll",
            "NdrServerMarshall",
            code as u32,
            &[],
        );
    }
}

pub unsafe extern "win64" fn RpcRegisterAsyncInfo(state: usize) -> i32 {
    asynchronous::update(state).err().unwrap_or(OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{
        NdrFreeBuffer, NdrRpcSsDefaultAllocate, NdrRpcSsDefaultFree, RpcBindingFree,
        RpcBindingFromStringBindingA, CANNOT_SUPPORT, INVALID_ARG,
    };
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_EXECUTE_READ, PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    unsafe fn free_meml_chain(stub_msg: usize) {
        let mut node = read::<usize>(stub_msg, STUB_MEMORY_LIST).unwrap_or(0);
        while node != 0 {
            let sig = read::<u32>(node, 0).unwrap_or(0);
            let stored = read::<u32>(node, 4).unwrap_or(0) as usize;
            let prev = read::<usize>(node, 16).unwrap_or(0);
            if sig == MEML_SIGNATURE && stored <= node {
                NdrRpcSsDefaultFree((node - stored) as *mut c_void);
            }
            node = prev;
        }
        set(stub_msg, STUB_MEMORY_LIST, 0usize);
    }

    unsafe fn make_stub_desc(types: *const u8) -> [usize; 12] {
        let mut desc = [0usize; 12];
        desc[1] = NdrRpcSsDefaultAllocate as *const () as usize;
        desc[2] = NdrRpcSsDefaultFree as *const () as usize;
        desc[8] = types as usize; // +0x40 pFormatTypes
        desc[9] = 0x0005_0002usize << 32; // +0x4c Version
        desc
    }

    #[test]
    fn rpc_register_async_info_updates_live_notification_and_rejects_invalid_states() {
        unsafe {
            let ev1 = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
            let ev2 = CreateEventW(ptr::null_mut(), 1, 0, ptr::null());
            assert!(!ev1.is_null() && !ev2.is_null());

            // Odd-aligned (+1 byte) RPC_ASYNC_STATE (112 bytes).
            let mut raw = [0u8; 113];
            let state = raw.as_mut_ptr().add(1) as usize;
            let mut msg = [0u8; 80];
            let msg_ptr = msg.as_mut_ptr() as usize;

            // Uninitialized state is rejected cleanly.
            assert_eq!(RpcRegisterAsyncInfo(0), 1914); // RPC_S_INVALID_ASYNC_HANDLE
            assert_eq!(RpcRegisterAsyncInfo(state), 1914);

            assert_eq!(asynchronous::initialize(state, 112), OK);
            // Initialized but not yet attached to a live call -> INVALID_HANDLE.
            assert_eq!(RpcRegisterAsyncInfo(state), 1914);

            // Attach with Event notification ev1.
            set(state, 44, 1u32); // RpcNotificationTypeEvent
            set(state, 48, ev1 as usize);
            asynchronous::attach(state, msg_ptr, Arc::default()).unwrap();

            // Invalid NotificationType rejected without corrupting live ev1 notification.
            set(state, 44, 99u32);
            assert_eq!(RpcRegisterAsyncInfo(state), INVALID_ARG);

            // Update live notification to ev2 via RpcRegisterAsyncInfo.
            set(state, 44, 1u32);
            set(state, 48, ev2 as usize);
            assert_eq!(RpcRegisterAsyncInfo(state), OK);

            // Completing fires ev2 (not ev1).
            asynchronous::finish(state, OK).unwrap();
            assert_eq!(WaitForSingleObject(ev1, 0), 0x102); // WAIT_TIMEOUT
            assert_eq!(WaitForSingleObject(ev2, 0), 0); // WAIT_OBJECT_0

            // Updating an already-completed call returns RPC_S_INVALID_ASYNC_CALL (1915).
            set(state, 48, ev1 as usize);
            assert_eq!(RpcRegisterAsyncInfo(state), 1915);

            asynchronous::detach(state, msg_ptr);
            assert_eq!(RpcRegisterAsyncInfo(state), 1914);
            CloseHandle(ev1);
            CloseHandle(ev2);
        }
    }

    #[test]
    fn server_unmarshall_and_marshall_roundtrip_unaligned_scalars_ptrs_structs_and_out_init() {
        unsafe {
            // Establish a real local ncalrpc binding so NdrGetBuffer validates the handle.
            let mut binding = 0usize;
            assert_eq!(
                RpcBindingFromStringBindingA(b"ncalrpc:[ndr132_unit_ep]\0".as_ptr(), &mut binding),
                OK
            );
            assert_ne!(binding, 0);

            // Type format string:
            //   +0: FC_RP, FC_SIMPLE_POINTER (0x08), FC_LONG (0x08), FC_PAD (0x5c) -> [in,out] LONG*
            //   +4: FC_UP, FC_SIMPLE_POINTER (0x08), FC_LONG (0x08), FC_PAD (0x5c) -> [in,out] unique LONG*
            //   +8: FC_RP, FC_SIMPLE_POINTER (0x08), FC_HYPER (0x0b), FC_PAD (0x5c) -> [out] HYPER*
            //  +12: FC_STRUCT (0x15), align=3, size=8 (0x08,0x00), FC_LONG, FC_LONG, FC_END
            let type_fmt: [u8; 20] = [
                0x11, 0x08, 0x08, 0x5c, // +0: [ref] LONG*
                0x12, 0x08, 0x08, 0x5c, // +4: [unique] LONG*
                0x11, 0x08, 0x0b, 0x5c, // +8: [ref] HYPER*
                0x15, 0x03, 0x08, 0x00, 0x08, 0x08, 0x5b, 0x00, // +12: struct { i32, i32 }
            ];
            let desc = make_stub_desc(type_fmt.as_ptr());

            // Procedure format string (-Oi, explicit FC_BIND_PRIMITIVE at slot 0,
            // Oi_FULL_PTR_USED | Oi_HAS_RPCFLAGS | Oi_USE_NEW_INIT_ROUTINES = 0x49):
            //   Header (10 bytes): handle=0x00, oi=0x49, rpc_flags=0, proc=1, stack=0x40 (8 slots)
            //   Explicit handle (4 bytes): FC_BIND_PRIMITIVE (0x32), flags=0x00, offset=0x0000
            //   Param 0 (slot 0): FC_IN_PARAM_BASETYPE FC_IGNORE (0x0f)
            //   Param 1 (slot 1): FC_IN_PARAM_BASETYPE FC_LONG (0x08)
            //   Param 2 (slot 2): FC_IN_PARAM_BASETYPE FC_SHORT (0x06)
            //   Param 3 (slot 3): FC_IN_OUT_PARAM (stack=1, off=0 -> [ref] LONG*)
            //   Param 4 (slot 4): FC_IN_OUT_PARAM (stack=1, off=4 -> [unique] LONG*, NULL -> non-NULL)
            //   Param 5 (slot 5): FC_OUT_PARAM    (stack=1, off=8 -> [ref] HYPER*)
            //   Param 6 (slot 6): FC_IN_PARAM     (stack=1, off=12 -> by-value struct { i32, i32 })
            //   Param 7 (slot 7): FC_RETURN_PARAM_BASETYPE FC_LONG (0x08)
            let proc_fmt: [u8; 38] = [
                0x00, 0x49, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x40, 0x00, // header (10)
                0x32, 0x00, 0x00, 0x00, // explicit FC_BIND_PRIMITIVE at offset 0 (4)
                0x4e, 0x0f, // slot 0: FC_IGNORE (2)
                0x4e, 0x08, // slot 1: FC_LONG (2)
                0x4e, 0x06, // slot 2: FC_SHORT (2)
                0x50, 0x01, 0x00, 0x00, // slot 3: [in,out] [ref] LONG* (4)
                0x50, 0x01, 0x04, 0x00, // slot 4: [in,out] [unique] LONG* (4)
                0x51, 0x01, 0x08, 0x00, // slot 5: [out] [ref] HYPER* (4)
                0x4d, 0x01, 0x0c, 0x00, // slot 6: [in] by-value struct { i32, i32 } (4)
                0x53, 0x08, // slot 7: return FC_LONG (2)
            ];

            // Build incoming request wire buffer (8-byte aligned):
            //   +0:  in_long = -42i32
            //   +4:  in_short = 0x1234u16 (2 bytes)
            //   +8:  in_out_ref = 100i32 (aligned 4)
            //   +12: in_out_unique_id = 0u32 (NULL pointer on wire)
            //   +16: byval struct { 7i32, 9i32 }
            let mut req_wire = [0u64; 4];
            let rw = req_wire.as_mut_ptr() as usize;
            set(rw, 0, -42i32);
            set(rw, 4, 0x1234u16);
            set(rw, 8, 100i32);
            set(rw, 12, 0u32);
            set(rw, 16, 7i32);
            set(rw, 20, 9i32);

            // Odd-aligned (+1) RPC_MESSAGE, MIDL_STUB_MESSAGE, and uninitialized param_list.
            let mut rpc_raw = [0u8; RPC_MSG_SIZE + 1];
            let mut stub_raw = [0u8; STUB_MSG_MIN_SIZE + 1];
            let mut params_raw = [0xaau8; 8 * 8 + 1];
            let rpc_msg = rpc_raw.as_mut_ptr().add(1) as usize;
            let stub_msg = stub_raw.as_mut_ptr().add(1) as usize;
            let param_list = params_raw.as_mut_ptr().add(1) as usize;

            set(rpc_msg, RPC_MSG_HANDLE, binding);
            set(rpc_msg, RPC_MSG_DATA_REP, 0x10u32);
            set(rpc_msg, RPC_MSG_BUFFER, rw);
            set(rpc_msg, RPC_MSG_BUFFER_LEN, 24u32);

            let has_ret = server_unmarshall(
                0,
                rpc_msg,
                stub_msg,
                desc.as_ptr() as usize,
                proc_fmt.as_ptr() as usize,
                param_list,
            )
            .unwrap();
            assert_eq!(has_ret, 1);
            assert_ne!(read::<usize>(stub_msg, STUB_FULL_PTR_XLAT).unwrap(), 0);
            assert_eq!(
                read::<u32>(stub_msg, STUB_BITFIELDS).unwrap() & BITFIELD_HAS_RETURN,
                BITFIELD_HAS_RETURN
            );

            // Verify unmarshalled Win64 parameter slots.
            assert_eq!(read::<usize>(param_list, 0).unwrap(), binding);
            assert_eq!(read::<i64>(param_list, 8).unwrap(), -42);
            assert_eq!(read::<u64>(param_list, 16).unwrap(), 0x1234);
            let p_inout_ref = read::<usize>(param_list, 24).unwrap();
            assert_ne!(p_inout_ref, 0);
            assert_eq!(read::<i32>(p_inout_ref, 0).unwrap(), 100);
            assert_eq!(read::<usize>(param_list, 32).unwrap(), 0); // NULL unique ptr
            let p_out_hyper = read::<usize>(param_list, 40).unwrap();
            assert_ne!(p_out_hyper, 0);
            assert_eq!(read::<u64>(p_out_hyper, 0).unwrap(), 0); // zeroed by out_init
            assert_eq!(read::<i32>(param_list, 48).unwrap(), 7);
            assert_eq!(read::<i32>(param_list, 52).unwrap(), 9);

            // Simulate server manager updating [in,out], [out], and return slots.
            let mut updated_ref = 777i32;
            let mut updated_unique = 888i32;
            set(param_list, 24, &mut updated_ref as *mut i32 as usize);
            set(param_list, 32, &mut updated_unique as *mut i32 as usize);
            set(p_out_hyper, 0, 0x0123_4567_89ab_cdefu64);
            set(param_list, 56, 0x55aa_1234u64);

            server_marshal(0, 0, stub_msg, proc_fmt.as_ptr() as usize).unwrap();
            // Queue token cleared on completion; second marshal fails cleanly.
            assert_eq!(read::<usize>(stub_msg, STUB_ARG_QUEUE).unwrap(), 0);
            assert_eq!(
                server_marshal(0, 0, stub_msg, proc_fmt.as_ptr() as usize),
                Err(BAD)
            );

            // Verify marshalled reply wire bytes:
            //   +0:  777i32 ([ref] LONG*)
            //   +4:  non-zero unique ptr id
            //   +8:  888i32 ([unique] LONG*)
            //   +16: 0x0123_4567_89ab_cdefu64 (aligned 8, [out] HYPER*)
            //   +24: 0x55aa_1234u32 (return FC_LONG)
            let reply_buf = read::<usize>(rpc_msg, RPC_MSG_BUFFER).unwrap();
            let reply_len = read::<u32>(rpc_msg, RPC_MSG_BUFFER_LEN).unwrap();
            assert_eq!(reply_len, 28);
            assert_eq!(read::<i32>(reply_buf, 0).unwrap(), 777);
            assert_ne!(read::<u32>(reply_buf, 4).unwrap(), 0);
            assert_eq!(read::<i32>(reply_buf, 8).unwrap(), 888);
            assert_eq!(read::<u64>(reply_buf, 16).unwrap(), 0x0123_4567_89ab_cdef);
            assert_eq!(read::<u32>(reply_buf, 24).unwrap(), 0x55aa_1234);

            // Clean up runtime allocations.
            let xlat = read::<usize>(stub_msg, STUB_FULL_PTR_XLAT).unwrap();
            full_pointer::destroy(xlat);
            free_meml_chain(stub_msg);
            NdrFreeBuffer(stub_msg as *mut u8);
            assert_eq!(RpcBindingFree(&mut binding), OK);
        }
    }

    #[test]
    fn server_unmarshall_and_marshall_object_channel_callbacks_without_holding_locks() {
        static DEST_CTX_CALLS: AtomicUsize = AtomicUsize::new(0);
        static GET_BUFFER_CALLS: AtomicUsize = AtomicUsize::new(0);
        static REPLY_BUF_ADDR: AtomicUsize = AtomicUsize::new(0);
        static STUB_ADDR_FOR_REENTRY: AtomicUsize = AtomicUsize::new(0);
        static REENTRY_RESULT: AtomicUsize = AtomicUsize::new(0);

        unsafe fn dispatch_channel(
            target: u64,
            _self_ptr: u64,
            a1: u64,
            a2: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let tag = target & 0xff;
            if tag == 0x60 {
                // IRpcChannelBuffer::GetDestCtx(this, pdwDestCtx, ppvDestCtx)
                DEST_CTX_CALLS.fetch_add(1, Ordering::SeqCst);
                set(a1 as usize, 0, 3u32); // MSHCTX_INPROC
                set(a2 as usize, 0, 0x1357usize);
                0
            } else if tag == 0x30 {
                // IRpcChannelBuffer::GetBuffer(this, pMsg, riid)
                GET_BUFFER_CALLS.fetch_add(1, Ordering::SeqCst);
                // Re-entering NdrServerMarshall inside GetBuffer must not deadlock
                // and must fail cleanly with BAD (queue already consumed).
                let st = STUB_ADDR_FOR_REENTRY.load(Ordering::SeqCst);
                let re = server_marshal(0, 0, st, 0);
                REENTRY_RESULT.store(usize::from(re == Err(BAD)), Ordering::SeqCst);
                let req_len = read::<u32>(a1 as usize, RPC_MSG_BUFFER_LEN).unwrap();
                assert!(req_len <= 64);
                set(
                    a1 as usize,
                    RPC_MSG_BUFFER,
                    REPLY_BUF_ADDR.load(Ordering::SeqCst),
                );
                set(a1 as usize, RPC_MSG_BUFFER_LEN, 64u32);
                0
            } else {
                0x8000_4001u32 as u64
            }
        }

        unsafe {
            DEST_CTX_CALLS.store(0, Ordering::SeqCst);
            GET_BUFFER_CALLS.store(0, Ordering::SeqCst);
            REENTRY_RESULT.store(0, Ordering::SeqCst);
            let _guard = crate::tests::install_test_guest_dispatcher(Some(dispatch_channel));
            let code_page =
                virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();

            let mut reply_storage = [0u64; 8];
            REPLY_BUF_ADDR.store(reply_storage.as_mut_ptr() as usize, Ordering::SeqCst);

            // Fake IRpcChannelBuffer vtable (slot 3 = GetBuffer, slot 6 = GetDestCtx).
            let mut chan_vtbl = [0usize; 8];
            chan_vtbl[3] = code_page + 0x30;
            chan_vtbl[6] = code_page + 0x60;
            let mut chan_obj = chan_vtbl.as_ptr() as usize;

            // Fake CInterfaceStubVtbl = CInterfaceStubHeader (32B) + IRpcStubBufferVtbl.
            let iid = [0x42u8; 16];
            let mut stub_vtbl_mem = [0usize; 12];
            stub_vtbl_mem[0] = iid.as_ptr() as usize; // CInterfaceStubHeader.piid
            let mut stub_obj = stub_vtbl_mem.as_ptr().add(4) as usize; // points past 32-byte header

            // Big-endian wire request (DataRepresentation = 0x00) to also test NdrConvert!
            let mut req_wire = [0u8; 8];
            req_wire[0..4].copy_from_slice(&0x1122_3344u32.to_be_bytes());

            let desc = make_stub_desc(ptr::null());
            // -Oi object procedure (Oi_OBJECT_PROC | Oi_USE_NEW_INIT_ROUTINES = 0x44):
            //   slot 0: This (skipped by Oi_OBJECT_PROC)
            //   slot 1: FC_IN_PARAM_BASETYPE FC_ULONG (0x09)
            //   slot 2: FC_RETURN_PARAM_BASETYPE FC_LONG (0x08)
            let proc_fmt: [u8; 10] = [
                0x33, 0x44, 0x03, 0x00, 0x18, 0x00, // header (6)
                0x4e, 0x09, // in ULONG
                0x53, 0x08, // return LONG (HRESULT)
            ];

            let mut rpc_msg = [0u64; 10];
            let mut stub_msg = [0u64; 44];
            let mut params = [0u64; 4];
            params[0] = 0xdead_beef_0000_0001; // This must remain untouched!
            let rpc_ptr = rpc_msg.as_mut_ptr() as usize;
            let stub_ptr = stub_msg.as_mut_ptr() as usize;
            STUB_ADDR_FOR_REENTRY.store(stub_ptr, Ordering::SeqCst);

            set(rpc_ptr, RPC_MSG_DATA_REP, 0x0000_0000u32); // big-endian ASCII IEEE
            set(rpc_ptr, RPC_MSG_BUFFER, req_wire.as_mut_ptr() as usize);
            set(rpc_ptr, RPC_MSG_BUFFER_LEN, 4u32);

            let has_ret = server_unmarshall(
                &mut chan_obj as *mut usize as usize,
                rpc_ptr,
                stub_ptr,
                desc.as_ptr() as usize,
                proc_fmt.as_ptr() as usize,
                params.as_mut_ptr() as usize,
            )
            .unwrap();
            assert_eq!(has_ret, 1);
            assert_eq!(DEST_CTX_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(params[0], 0xdead_beef_0000_0001);
            assert_eq!(params[1] as u32, 0x1122_3344); // converted from big-endian!

            // The marshaler reads the saved stack pointer, not a fresh argument.
            params[2] = 0x1234_5678;
            std::hint::black_box(&params);
            server_marshal(
                &mut stub_obj as *mut usize as usize,
                &mut chan_obj as *mut usize as usize,
                stub_ptr,
                proc_fmt.as_ptr() as usize,
            )
            .unwrap();
            assert_eq!(GET_BUFFER_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(REENTRY_RESULT.load(Ordering::SeqCst), 1);
            assert_eq!(read::<u32>(rpc_ptr, RPC_MSG_BUFFER_LEN).unwrap(), 4);
            assert_eq!(reply_storage[0] as u32, 0x1234_5678);

            virtual_free(code_page, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn negative_validation_guards_tampering_overlap_guard_pages_and_rollback() {
        unsafe {
            // Type table with zero-size conformant string for [out] INVALID_BOUND test.
            let type_bad_out: [u8; 6] = [0x11, 0x00, 0x02, 0x00, 0x22, 0x5c]; // FC_RP -> FC_C_CSTRING
            let desc = make_stub_desc(type_bad_out.as_ptr());
            let mut rpc_msg = [0u64; 10];
            let mut stub_msg = [0u64; 44];
            let mut params = [0u64; 4];
            let proc_valid: [u8; 8] = [0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x4e, 0x08];
            let proc_bad_base: [u8; 8] = [0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x4e, 0xfe];
            let proc_rpcss_and_fp: [u8; 8] = [0x33, 0x43, 0x00, 0x00, 0x08, 0x00, 0x4e, 0x08];
            let proc_bad_out_str: [u8; 10] = [
                0x33, 0x40, 0x00, 0x00, 0x08, 0x00, 0x51, 0x01, 0x00, 0x00,
            ];

            let rpc_ptr = rpc_msg.as_mut_ptr() as usize;
            let stub_ptr = stub_msg.as_mut_ptr() as usize;
            let param_ptr = params.as_mut_ptr() as usize;

            // Null & overlapping descriptors rejected.
            assert_eq!(
                server_unmarshall(
                    0,
                    0,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    param_ptr,
                ),
                Err(BAD)
            );
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    0,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    param_ptr,
                ),
                Err(BAD)
            );
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    stub_ptr + 8,
                ),
                Err(BAD)
            );
            assert_eq!(server_marshal(0, 0, 0, proc_valid.as_ptr() as usize), Err(BAD));
            assert_eq!(
                server_marshal(0, 0, stub_ptr, proc_valid.as_ptr() as usize),
                Err(BAD)
            );

            // Truncated wire buffer raises BAD.
            let mut short_wire = [0u8; 2];
            set(rpc_ptr, RPC_MSG_DATA_REP, 0x10u32);
            set(rpc_ptr, RPC_MSG_BUFFER, short_wire.as_mut_ptr() as usize);
            set(rpc_ptr, RPC_MSG_BUFFER_LEN, 2u32);
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    param_ptr,
                ),
                Err(BAD)
            );
            assert_eq!(read::<usize>(stub_ptr, STUB_ARG_QUEUE).unwrap(), 0);

            // Unknown basetype code raises RPC_S_INTERNAL_ERROR (1766).
            let mut wire4 = [0u8; 4];
            set(rpc_ptr, RPC_MSG_BUFFER, wire4.as_mut_ptr() as usize);
            set(rpc_ptr, RPC_MSG_BUFFER_LEN, 4u32);
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_bad_base.as_ptr() as usize,
                    param_ptr,
                ),
                Err(INTERNAL_ERROR)
            );

            // [out] conformant string without conformance raises INVALID_BOUND (1734).
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_bad_out_str.as_ptr() as usize,
                    param_ptr,
                ),
                Err(INVALID_BOUND)
            );

            // Oi_RPCSS_ALLOC_USED without loaded rpcrt4 PE fails cleanly and rolls back FullPtrXlatTables.
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_rpcss_and_fp.as_ptr() as usize,
                    param_ptr,
                ),
                Err(CANNOT_SUPPORT)
            );
            assert_eq!(read::<usize>(stub_ptr, STUB_FULL_PTR_XLAT).unwrap(), 0);

            // Token tampering on pArgQueue rejected cleanly.
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    stub_ptr,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    param_ptr,
                ),
                Ok(0)
            );
            let tok = read::<usize>(stub_ptr, STUB_ARG_QUEUE).unwrap();
            assert_ne!(tok, 0);
            set(stub_ptr, STUB_ARG_QUEUE, tok ^ 1);
            assert_eq!(
                server_marshal(0, 0, stub_ptr, proc_valid.as_ptr() as usize),
                Err(BAD)
            );
            defer_lock(&SERVER_QUEUES).live.remove(&stub_ptr);

            // Guard-page straddling descriptors rejected cleanly.
            let pages = virtual_alloc(0, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).unwrap();
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    (pages + 0x4000) as *mut c_void,
                    0x4000,
                    PAGE_NOACCESS,
                    &mut old_prot,
                ),
                0
            );
            let straddle = pages + 0x4000 - 16;
            assert_eq!(
                server_unmarshall(
                    0,
                    rpc_ptr,
                    straddle,
                    desc.as_ptr() as usize,
                    proc_valid.as_ptr() as usize,
                    param_ptr,
                ),
                Err(BAD)
            );
            assert_eq!(
                server_marshal(0, 0, straddle, proc_valid.as_ptr() as usize),
                Err(BAD)
            );
            assert_eq!(RpcRegisterAsyncInfo(straddle), 1914);
            virtual_free(pages, 0, MEM_RELEASE).unwrap();
        }
    }
}
