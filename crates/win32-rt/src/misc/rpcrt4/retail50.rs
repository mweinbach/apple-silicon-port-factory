//! Verified guest-local retail Windows 10 x64 `rpcrt4.dll` exports replacing
//! Wine 12 stub entries in `db/wine12_exports.tsv`.
//!
//! # Factual ABI & behavior evidence (retail Windows 10 x64 `rpcrt4.dll`, `xcrun llvm-objdump -p/-d/-s`)
//! - `NdrTypeFlags` (retail `#1337`, `.rdata` RVA `0xeb4e0`):
//!   Read-only 256-entry `u32` format-character classification table (`0x0001` basic type,
//!   `0x0002` pointer, `0x0004` struct, `0x0008` array, `0x0010` string, `0x0020` union,
//!   `0x0040` xmit/rep/user-marshal, `0x0080` by-value, `0x0100` handle, `0x0200` non-IP
//!   pointer; populated for `0x01..=0x32`, `0xb1..=0xb4`, `0xb8..=0xb9`).
//! - `NdrGetTypeFlags` (retail `#1247`, `.text` RVA `0x80e60..0x80e6e`):
//!   `(format_char: u8) -> u32`. Leaf lookup `NdrTypeFlags[format_char as usize]`.
//! - `NdrUnmarshallBasetypeInline` (retail `#1342`, `.text` RVA `0x16d90..0x16f43`):
//!   `(pStubMsg: PMIDL_STUB_MESSAGE, pArg: *mut u8, FormatChar: u8) -> ()`.
//!   Aligns `pStubMsg->Buffer` (`+0x08`) to wire width (`1/2/4/8`), checks bounds against
//!   `pStubMsg->BufferEnd` (`+0x18`, raising `RPC_X_BAD_STUB_DATA` `0x6f7` on overrun or wrap),
//!   and stores the scalar into the 8-byte Win64 stack argument slot `*pArg`:
//!   - `0x01..=0x04`: 1-byte wire, zero-extended `u64`
//!   - `0x05..=0x07 | 0x0d`: 2-byte aligned wire, zero-extended `u64`
//!   - `0x08..=0x0a | 0x0e | 0x10 | 0xb8`: 4-byte aligned wire, sign-extended `i32 -> i64`
//!   - `0xb9`: 4-byte aligned wire, zero-extended `u32 -> u64`
//!   - `0x0b | 0x0c`: 8-byte aligned wire, raw 8-byte copy
//!   - Other codes (including `0x0f` `FC_IGNORE`): checks `Buffer <= BufferEnd` without writing `*pArg`.
//! - `NdrpMemoryIncrement` (retail `#1364`, `.text` RVA `0xc960..0xcf2f`):
//!   `(pStubMsg: PMIDL_STUB_MESSAGE, pMemory: *mut u8, pFormat: PFORMAT_STRING) -> *mut u8`.
//!   Computes the memory advance for NDR32 complex/aggregate format descriptors (`0x11..=0x30`,
//!   `0x3c`, `0xb1`, `0xb4`, `0xb6`, `0xb7`), honoring `CorrDespIncrement` (`+0x60`), `uFlags`
//!   (`+0x61`: `0x04` on conformant structs, `0x09` on bogus/hard structs), `pArrayInfo` (`+0xe8`),
//!   and conformance evaluation with `0x7fff_ffff` checked multiplication (raising
//!   `RPC_S_INVALID_BOUND` `0x6c6` on bound overflow and `RPC_S_INTERNAL_ERROR` `0x6e6` on
//!   unsupported format characters).
//! - `NdrOutInit` (retail `#1288`, `.text` RVA `0x1a7b0..0x1aafa`):
//!   `(pStubMsg: PMIDL_STUB_MESSAGE, pFormat: PFORMAT_STRING, ppArg: *mut *mut u8) -> ()`.
//!   Unwraps top-level pointer descriptors (`NdrTypeFlags[fc] & 0x200 != 0`, handling
//!   `FC_SIMPLE_POINTER` `0x08`, `FC_POINTER_DEREF` `0x10`, and relative `i16` pointee offsets),
//!   handles `FC_SUPPLEMENT` (`0xb6`) and `FC_BIND_CONTEXT` (`0x30`, initializing an empty server
//!   context handle via `context::server::read_stub`), sizes other types with
//!   `NdrpMemoryIncrement(pStubMsg, NULL, pFormat)` (rejecting zero-length `0x22/0x23/0x25`
//!   strings with `0x6c6`), allocates from `pAllocAllNodesContext` (`+0x40`) or `NdrAllocate`
//!   (`pfnAllocate` + `MEML` trailer in `pMemoryList` `+0x138` recording `ppArg` at `+0x08`),
//!   stores `*ppArg = ptr`, zeroes the block, and loops for nested `FC_RP` + `FC_POINTER_DEREF`
//!   pointing to another `FC_RP`.
//! - `RpcUserFree` (retail `#1540`, `.text` RVA `0xc6930..0xc6980`; Windows SDK `rpcndr.h`):
//!   `(AsyncHandle: handle_t, pBuffer: *mut c_void) -> ()`.
//!   Resolves the active `MIDL_STUB_MESSAGE` from a validated `RPC_ASYNC_STATE` (`Size == 0x70`,
//!   `Signature == 0x43595341`, `StubInfo` pointing to `NDR_ASYNC_MESSAGE` with `Size == 0x538`,
//!   `Signature == 0x63797341`, `StubMsg` at `+0x70`) or from the current local server call when
//!   `AsyncHandle == NULL` (or an active `asynchronous` runtime handle). Skips freeing when
//!   `BufferStart <= pBuffer <= BufferEnd` (borrowed wire buffer); otherwise invokes the
//!   validated `pfnFree` (`+0x80`) via `ss::free_callback`.
//!
//! # Withheld Wine 12 exceptions (2 of 8 remain withheld)
//! - `NdrStubInitializeMarshall` (retail `#1336`, `.text` RVA `0xc53d0..0xc5430`):
//!   In retail `rpcrt4.dll` this is only a 3-register `(rcx, rdx, r8)` forwarder thunk to
//!   `pNdrOleExportForwardTable[0xf8]` (`combase.dll!NdrOleInitializeExtension`). Neither retail
//!   `combase.dll` nor public SDK headers/docs corroborate its parameter contract or state updates.
//! - `NdrpVarVtOfTypeDesc` (retail `#1367`, `.text` RVA `0x55070..0x550d6`):
//!   In retail `rpcrt4.dll` this is only a 3-register `(rcx, rdx, r8) -> HRESULT` forwarder thunk
//!   to `pNdrOleExportForwardTable[0x138]` in `combase.dll`. Neither retail `combase.dll` nor
//!   public SDK headers/docs corroborate its parameter order or `TYPEDESC -> VARTYPE` mapping.
//!
//! # Scope and limitations
//! - Pure guest-local NDR32 runtime logic using existing `rpcrt4::{asynchronous, calls, context,
//!   ndr, ss}` providers; no host mutation, network access, or external services.
//! - Conformance expressions in `NdrpMemoryIncrement` support constant, normal/pointer/top-level
//!   descriptors and standard unary operators (`FC_DEREFERENCE`, `FC_DIV_2`, `FC_MULT_2`,
//!   `FC_ADD_1`, `FC_SUB_1`), and reject unsupported callback/expr descriptors cleanly.
//! - `NdrOutInit` caps heap-backed `[out]` allocations at `MAX_OUT_ALLOC` (16 MiB) and bounds
//!   format recursion/chaining at `MAX_DEPTH` (64).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::asynchronous;
use super::calls;
use super::context;
use super::ndr::{
    read,
    stub::{self, access, set},
    tables::MEMORY_BYTES,
};
use super::ss;
use super::{accessible, BAD_STUB_DATA as BAD, CANNOT_SUPPORT as UNSUPPORTED, OUT_OF_MEMORY};
use std::ffi::c_void;
use std::ptr;

type Result<T> = std::result::Result<T, i32>;

const INVALID_BOUND: i32 = 1734; // 0x6c6 RPC_S_INVALID_BOUND
const INTERNAL_ERROR: i32 = 1766; // 0x6e6 RPC_S_INTERNAL_ERROR
const INVALID_ASYNC_HANDLE: i32 = 1914; // RPC_S_INVALID_ASYNC_HANDLE

const MAX_DEPTH: usize = 64;
const MAX_INCREMENT: u64 = 0x7fff_ffff;
const MAX_OUT_ALLOC: usize = 16 << 20;

const MEML_SIGNATURE: u32 = 0x4d45_4d4c;
const RPC_ASYNC_STATE_SIZE: u32 = 0x70;
const RPC_ASYNC_SIGNATURE: u32 = 0x4359_5341;
const NDR_ASYNC_MESSAGE_SIZE: u32 = 0x538;
const NDR_ASYNC_SIGNATURE: u32 = 0x6379_7341;
const ASYNC_STUB_MSG_OFFSET: usize = 0x70;

const STUB_BUFFER: usize = 8;
const STUB_BUFFER_START: usize = 16;
const STUB_BUFFER_END: usize = 24;
const STUB_MEMORY: usize = 48;
const STUB_ALLOC_ALL_NODES: usize = 64;
const STUB_CORR_INC: usize = 96;
const STUB_UFLAGS: usize = 97;
const STUB_MAX_COUNT: usize = 104;
const STUB_PFN_FREE: usize = 128;
const STUB_STACK_TOP: usize = 136;
const STUB_ARRAY_INFO: usize = 232;
const STUB_MEMORY_LIST: usize = 312;

const fn build_type_flags() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0x01;
    while i <= 0x10 {
        table[i] = 0x0001; // basic scalar / FC_IGNORE / FC_ERROR_STATUS_T
        i += 1;
    }
    let mut i = 0x11;
    while i <= 0x14 {
        table[i] = 0x0202; // FC_RP, FC_UP, FC_OP, FC_FP
        i += 1;
    }
    let mut i = 0x15;
    while i <= 0x1a {
        table[i] = 0x0084; // structures
        i += 1;
    }
    let mut i = 0x1b;
    while i <= 0x21 {
        table[i] = 0x0008; // arrays
        i += 1;
    }
    let mut i = 0x22;
    while i <= 0x29 {
        table[i] = 0x0010; // strings
        i += 1;
    }
    table[0x2a] = 0x00a0; // FC_ENCAPSULATED_UNION
    table[0x2b] = 0x00a0; // FC_NON_ENCAPSULATED_UNION
    table[0x2d] = 0x00c0; // FC_TRANSMIT_AS
    table[0x2e] = 0x00c0; // FC_REPRESENT_AS
    table[0x2f] = 0x0002; // FC_IP
    table[0x30] = 0x0100; // FC_BIND_CONTEXT
    table[0x31] = 0x0100; // FC_BIND_GENERIC
    table[0x32] = 0x0100; // FC_BIND_PRIMITIVE
    table[0xb1] = 0x0084; // FC_HARD_STRUCT
    table[0xb2] = 0x00c0; // FC_TRANSMIT_AS_PTR
    table[0xb3] = 0x00c0; // FC_REPRESENT_AS_PTR
    table[0xb4] = 0x00c0; // FC_USER_MARSHAL
    table[0xb8] = 0x0001; // FC_INT3264
    table[0xb9] = 0x0001; // FC_UINT3264
    table
}

/// Exported via `rpcrt4::EXTRA_EXPORTS` as `"NdrTypeFlags"`.
pub static NDR_TYPE_FLAGS: [u32; 256] = build_type_flags();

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

fn checked_ndr_mul(a: u64, b: u64) -> Result<usize> {
    if a > MAX_INCREMENT || b > MAX_INCREMENT {
        return Err(INVALID_BOUND);
    }
    let prod = a.checked_mul(b).ok_or(INVALID_BOUND)?;
    if prod > MAX_INCREMENT {
        return Err(INVALID_BOUND);
    }
    Ok(prod as usize)
}

fn checked_add_mem(memory: usize, delta: usize) -> Result<usize> {
    memory.checked_add(delta).ok_or(INVALID_BOUND)
}

unsafe fn rel_format(base: usize, offset_pos: usize) -> Result<usize> {
    let field = base.checked_add(offset_pos).ok_or(BAD)?;
    let rel = read::<i16>(field, 0)?;
    field.checked_add_signed(rel as isize).ok_or(BAD)
}

unsafe fn array_info_conformance(stub: usize) -> Result<Option<u64>> {
    let info = read::<usize>(stub, STUB_ARRAY_INFO)?;
    if info == 0 {
        return Ok(None);
    }
    let max_count_array = read::<usize>(info, 0x18)?;
    let conf_mark = read::<usize>(info, 0x08)?;
    if max_count_array == 0 || max_count_array != conf_mark {
        return Ok(None);
    }
    let dim = read::<i32>(info, 0)?;
    if dim < 0 {
        return Err(BAD);
    }
    let offset = (dim as usize).checked_mul(4).ok_or(BAD)?;
    let count = read::<u32>(max_count_array, offset)? as u64;
    Ok(Some(count))
}

unsafe fn compute_conformance(stub: usize, memory: usize, format: usize, at: usize) -> Result<u64> {
    let [ty, op, lo, hi] = read::<[u8; 4]>(format, at)?;
    let count: u64 = if ty == 0x40 {
        // FC_CONSTANT_CONFORMANCE: 24-bit unsigned constant
        u32::from_le_bytes([lo, hi, op, 0]) as u64
    } else {
        let kind = ty & 0xf0;
        let base = match kind {
            0x00 => {
                if memory == 0 {
                    return Err(BAD);
                }
                memory
            }
            0x10 => {
                let m = read::<usize>(stub, STUB_MEMORY)?;
                if m == 0 {
                    return Err(BAD);
                }
                m
            }
            0x20 | 0x80 => {
                let stack = read::<usize>(stub, STUB_STACK_TOP)?;
                if stack == 0 && kind == 0x20 {
                    // Non-interpreted stubs may supply MaxCount directly.
                    return Ok(read::<usize>(stub, STUB_MAX_COUNT)? as u64);
                }
                if stack == 0 {
                    return Err(BAD);
                }
                stack
            }
            _ => return Err(UNSUPPORTED),
        };
        let mut source = if matches!(kind, 0x20 | 0x80) {
            base.checked_add(u16::from_le_bytes([lo, hi]) as usize)
                .ok_or(BAD)?
        } else {
            base.checked_add_signed(i16::from_le_bytes([lo, hi]) as isize)
                .ok_or(BAD)?
        };
        if op == 0x54 {
            source = read::<usize>(source, 0)?;
            if source == 0 {
                return Err(BAD);
            }
        }
        let raw: i64 = match ty & 0x0f {
            1 | 4 => i64::from(read::<u8>(source, 0)?),
            2 | 3 => i64::from(read::<i8>(source, 0)?),
            6 => i64::from(read::<i16>(source, 0)?),
            7 => i64::from(read::<u16>(source, 0)?),
            8 => i64::from(read::<i32>(source, 0)?),
            9 => i64::from(read::<u32>(source, 0)?),
            11 => read::<i64>(source, 0)?,
            _ => return Err(UNSUPPORTED),
        };
        let val = match op {
            0 | 0x54 => raw,
            0x55 => raw / 2,
            0x56 => raw.checked_mul(2).ok_or(INVALID_BOUND)?,
            0x57 => raw.checked_add(1).ok_or(INVALID_BOUND)?,
            0x58 => raw.checked_sub(1).ok_or(INVALID_BOUND)?,
            _ => return Err(UNSUPPORTED),
        };
        if val < 0 {
            return Err(INVALID_BOUND);
        }
        val as u64
    };
    if access(stub, STUB_MAX_COUNT + size_of::<usize>(), true).is_ok()
        && !is_executable_range(stub + STUB_MAX_COUNT, size_of::<usize>())
    {
        set(stub, STUB_MAX_COUNT, count as usize);
    }
    Ok(count)
}

unsafe fn memory_increment(
    stub: usize,
    memory: usize,
    format: usize,
    depth: usize,
) -> Result<usize> {
    if depth >= MAX_DEPTH || stub == 0 || format == 0 {
        return Err(BAD);
    }
    let fc = read::<u8>(format, 0)?;
    match fc {
        // Pointers, interface pointer, context handle, embedded pointer slot
        0x11..=0x14 | 0x2f | 0x30 | 0x3c => checked_add_mem(memory, size_of::<usize>()),
        // FC_STRUCT, FC_PSTRUCT, FC_SMFARRAY, FC_SMVARRAY
        0x15 | 0x16 | 0x1d | 0x1f => checked_add_mem(memory, read::<u16>(format, 2)? as usize),
        // FC_CSTRUCT, FC_CPSTRUCT, FC_CVSTRUCT
        0x17..=0x19 => {
            let mut next = checked_add_mem(memory, read::<u16>(format, 2)? as usize)?;
            let tail = rel_format(format, 4)?;
            if read::<u8>(stub, STUB_UFLAGS)? & 0x04 == 0 {
                next = memory_increment(stub, next, tail, depth + 1)?;
            }
            Ok(next)
        }
        // FC_BOGUS_STRUCT, FC_HARD_STRUCT
        0x1a | 0xb1 => {
            let mut next = checked_add_mem(memory, read::<u16>(format, 2)? as usize)?;
            let rel = read::<i16>(format, 4)?;
            if rel != 0 && (read::<u8>(stub, STUB_UFLAGS)? & 0x09) == 0 {
                let tail = format
                    .checked_add(4)
                    .and_then(|b| b.checked_add_signed(rel as isize))
                    .ok_or(BAD)?;
                next = memory_increment(stub, next, tail, depth + 1)?;
            }
            Ok(next)
        }
        // FC_CARRAY, FC_CVARRAY
        0x1b | 0x1c => {
            let count = compute_conformance(stub, memory, format, 4)?;
            let elem = read::<u16>(format, 2)? as u64;
            let delta = checked_ndr_mul(count, elem)?;
            checked_add_mem(memory, delta)
        }
        // FC_LGFARRAY, FC_LGVARRAY
        0x1e | 0x20 => checked_add_mem(memory, read::<u32>(format, 2)? as usize),
        // FC_BOGUS_ARRAY
        0x21 => {
            let array_info = read::<usize>(stub, STUB_ARRAY_INFO)?;
            let count = if read::<i32>(format, 4)? == -1 {
                read::<u16>(format, 2)? as u64
            } else if let Some(c) = array_info_conformance(stub)? {
                c
            } else {
                compute_conformance(stub, memory, format, 4)?
            };
            let corr_inc = read::<u8>(stub, STUB_CORR_INC)? as usize;
            let elem_base = format.checked_add(corr_inc * 2).ok_or(BAD)?;
            let elem_fc = read::<u8>(elem_base, 12)?;
            let elem_size: u64 = match elem_fc {
                0x4c => {
                    let inner = rel_format(elem_base, 14)?;
                    let inner_fc = read::<u8>(inner, 0)?;
                    if matches!(inner_fc, 0x2d | 0x2e | 0xb4) {
                        read::<u16>(inner, 4)? as u64
                    } else if array_info != 0 {
                        access(array_info, 4, true)?;
                        if is_executable_range(array_info, 4) {
                            return Err(BAD);
                        }
                        let dim = read::<i32>(array_info, 0)?;
                        let next_dim = dim.checked_add(1).ok_or(BAD)?;
                        set(array_info, 0, next_dim);
                        let res = memory_increment(stub, memory, inner, depth + 1);
                        if access(array_info, 4, true).is_ok() {
                            set(array_info, 0, dim);
                        }
                        let end = res?;
                        end.checked_sub(memory).ok_or(BAD)? as u64
                    } else {
                        let end = memory_increment(stub, memory, inner, depth + 1)?;
                        end.checked_sub(memory).ok_or(BAD)? as u64
                    }
                }
                0x30 | 0x11..=0x14 => size_of::<usize>() as u64,
                0x0d => 4,
                0xb7 => MEMORY_BYTES[(read::<u8>(elem_base, 13)? & 0x0f) as usize] as u64,
                c if NDR_TYPE_FLAGS[c as usize] & 0x01 != 0 => MEMORY_BYTES[c as usize] as u64,
                _ => return Err(INTERNAL_ERROR),
            };
            let delta = checked_ndr_mul(count, elem_size)?;
            checked_add_mem(memory, delta)
        }
        // FC_C_CSTRING, FC_C_BSTRING, FC_C_WSTRING
        0x22 | 0x23 | 0x25 => {
            let count = if let Some(c) = array_info_conformance(stub)? {
                c
            } else {
                if read::<u8>(format, 1)? != 0x44 {
                    return Err(BAD);
                }
                compute_conformance(stub, memory, format, 2)?
            };
            let unit = if fc == 0x25 { 2 } else { 1 };
            let delta = checked_ndr_mul(count, unit)?;
            checked_add_mem(memory, delta)
        }
        // FC_C_SSTRING
        0x24 => {
            let elem_size = read::<u8>(format, 1)? as u64;
            let count = if let Some(c) = array_info_conformance(stub)? {
                c
            } else {
                if read::<u8>(format, 2)? != 0x44 {
                    return Err(BAD);
                }
                compute_conformance(stub, memory, format, 4)?
            };
            let delta = checked_ndr_mul(count, elem_size)?;
            checked_add_mem(memory, delta)
        }
        // FC_CSTRING, FC_BSTRING, FC_WSTRING
        0x26 | 0x27 | 0x29 => {
            let count = read::<u16>(format, 2)? as u64;
            let unit = if fc == 0x29 { 2 } else { 1 };
            let delta = checked_ndr_mul(count, unit)?;
            checked_add_mem(memory, delta)
        }
        // FC_SSTRING
        0x28 => {
            let elem_size = read::<u8>(format, 1)? as u64;
            let count = read::<u16>(format, 2)? as u64;
            let delta = checked_ndr_mul(elem_size, count)?;
            checked_add_mem(memory, delta)
        }
        // FC_ENCAPSULATED_UNION
        0x2a => {
            let inc = (read::<u8>(format, 1)? >> 4) as usize;
            let union_size = read::<u16>(format, 2)? as usize;
            let total = union_size.checked_add(inc).ok_or(INVALID_BOUND)?;
            checked_add_mem(memory, total)
        }
        // FC_NON_ENCAPSULATED_UNION
        0x2b => {
            let corr_inc = read::<u8>(stub, STUB_CORR_INC)? as usize;
            let arms = rel_format(format, corr_inc + 6)?;
            let union_size = read::<u16>(arms, 0)? as usize;
            checked_add_mem(memory, union_size)
        }
        // FC_BYTE_COUNT_POINTER
        0x2c => {
            let kind = read::<u8>(format, 1)?;
            let p1 = if kind == 0x5c {
                let corr_inc = read::<u8>(stub, STUB_CORR_INC)? as usize;
                let pointee = rel_format(format, corr_inc + 6)?;
                memory_increment(stub, memory, pointee, depth + 1)?
            } else {
                checked_add_mem(memory, MEMORY_BYTES[kind as usize] as usize)?
            };
            let count = compute_conformance(stub, memory, format, 2)?;
            if count > MAX_INCREMENT {
                return Err(INVALID_BOUND);
            }
            let p2 = checked_add_mem(memory, count as usize)?;
            Ok(p1.max(p2))
        }
        // FC_TRANSMIT_AS, FC_REPRESENT_AS, FC_USER_MARSHAL
        0x2d | 0x2e | 0xb4 => checked_add_mem(memory, read::<u16>(format, 4)? as usize),
        // FC_SUPPLEMENT
        0xb6 => {
            let inner = rel_format(format, 2)?;
            memory_increment(stub, memory, inner, depth + 1)
        }
        // FC_RANGE
        0xb7 => {
            let base = (read::<u8>(format, 1)? & 0x0f) as usize;
            checked_add_mem(memory, MEMORY_BYTES[base] as usize)
        }
        _ => Err(INTERNAL_ERROR),
    }
}

#[derive(Clone, Copy)]
enum InlineScalar {
    ZeroU8,
    ZeroU16,
    SignI32,
    ZeroU32,
    RawU64,
}

unsafe fn unmarshall_basetype_inline(stub: usize, arg: usize, format: u8) -> Result<()> {
    let spec = match format {
        0x01..=0x04 => Some((1usize, 1usize, InlineScalar::ZeroU8)),
        0x05..=0x07 | 0x0d => Some((2, 2, InlineScalar::ZeroU16)),
        0x08..=0x0a | 0x0e | 0x10 | 0xb8 => Some((4, 4, InlineScalar::SignI32)),
        0xb9 => Some((4, 4, InlineScalar::ZeroU32)),
        0x0b | 0x0c => Some((8, 8, InlineScalar::RawU64)),
        _ => None,
    };
    let Some((align, wire, kind)) = spec else {
        access(stub, STUB_BUFFER_END + size_of::<usize>(), false)?;
        let cursor = read::<usize>(stub, STUB_BUFFER)?;
        let start = read::<usize>(stub, STUB_BUFFER_START)?;
        let end = read::<usize>(stub, STUB_BUFFER_END)?;
        if cursor > end || (start != 0 && cursor < start) {
            return Err(BAD);
        }
        return Ok(());
    };
    access(arg, size_of::<u64>(), true)?;
    if is_executable_range(arg, size_of::<u64>()) {
        return Err(BAD);
    }
    let range = stub::window(stub, align, wire, false)?;
    let value: u64 = match kind {
        InlineScalar::ZeroU8 => u64::from((range.aligned as *const u8).read_unaligned()),
        InlineScalar::ZeroU16 => u64::from((range.aligned as *const u16).read_unaligned()),
        InlineScalar::SignI32 => i64::from((range.aligned as *const i32).read_unaligned()) as u64,
        InlineScalar::ZeroU32 => u64::from((range.aligned as *const u32).read_unaligned()),
        InlineScalar::RawU64 => (range.aligned as *const u64).read_unaligned(),
    };
    (arg as *mut u64).write_unaligned(value);
    set(stub, STUB_BUFFER, range.next);
    Ok(())
}

unsafe fn out_init(stub: usize, mut format: usize, mut pp_arg: usize) -> Result<()> {
    if stub == 0 || format == 0 || pp_arg == 0 {
        return Err(BAD);
    }
    for _ in 0..MAX_DEPTH {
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
            if fc == 0xb6 {
                fmt = rel_format(fmt, 2)?;
                fc = read::<u8>(fmt, 0)?;
            }
            if fc == 0x30 {
                // FC_BIND_CONTEXT: allocate empty server context handle
                let attr = read::<u8>(fmt, 1)?;
                let descriptor = context::server::read_stub(stub, Some(fmt), true)?;
                let value = if attr & 0x80 != 0 {
                    descriptor + 16
                } else {
                    read::<usize>(descriptor, 16)?
                };
                access(pp_arg, size_of::<usize>(), true)?;
                set(pp_arg, 0, value);
                return Ok(());
            }
            let size = memory_increment(stub, 0, fmt, 0)?;
            if (size as isize) < 0 {
                return Err(INVALID_BOUND);
            }
            if size == 0 && matches!(fc, 0x22 | 0x23 | 0x25) {
                return Err(INVALID_BOUND);
            }
            computed_size = Some(size);
        }

        let size = computed_size.unwrap();
        let alloc_ctx = read::<usize>(stub, STUB_ALLOC_ALL_NODES)?;
        let ptr_addr = if alloc_ctx != 0 {
            access(alloc_ctx, 0x1c, true)?;
            if is_executable_range(alloc_ctx, 0x1c) {
                return Err(BAD);
            }
            let cur = read::<usize>(alloc_ctx, 0)?;
            let begin = read::<usize>(alloc_ctx, 0x08)?;
            let end = read::<usize>(alloc_ctx, 0x10)?;
            let fixed_patch = read::<u32>(alloc_ctx, 0x18)?;
            let overflow_err = if fixed_patch != 0 {
                BAD
            } else {
                INTERNAL_ERROR
            };
            let aligned = cur.checked_next_multiple_of(8).ok_or(overflow_err)?;
            let next = aligned.checked_add(size).ok_or(overflow_err)?;
            if aligned < begin || next < begin || next > end {
                return Err(overflow_err);
            }
            if size > 0 {
                access(aligned, size, true)?;
                if is_executable_range(aligned, size)
                    || ranges_overlap(aligned, size, pp_arg, size_of::<usize>())
                    || ranges_overlap(aligned, size, stub, STUB_MEMORY_LIST + size_of::<usize>())
                    || ranges_overlap(aligned, size, alloc_ctx, 0x1c)
                {
                    return Err(BAD);
                }
            }
            if aligned == begin && fixed_patch == 0 {
                let mem_list = read::<usize>(stub, STUB_MEMORY_LIST)?;
                if mem_list == 0 {
                    return Err(INTERNAL_ERROR);
                }
                access(mem_list, 24, true)?;
                if is_executable_range(mem_list, 24) || read::<u32>(mem_list, 0)? != MEML_SIGNATURE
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
            let allocated = stub::allocate(stub, size)? as usize;
            // Re-validate pp_arg after a potentially reentrant guest pfnAllocate callback.
            access(pp_arg, size_of::<usize>(), true)?;
            if is_executable_range(pp_arg, size_of::<usize>())
                || (size > 0
                    && (is_executable_range(allocated, size)
                        || ranges_overlap(allocated, size, pp_arg, size_of::<usize>())
                        || ranges_overlap(
                            allocated,
                            size,
                            stub,
                            STUB_MEMORY_LIST + size_of::<usize>(),
                        )))
            {
                return Err(BAD);
            }
            let mem_list = read::<usize>(stub, STUB_MEMORY_LIST)?;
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

        if read::<u8>(orig_fmt, 0)? == 0x11 && (read::<u8>(orig_fmt, 1)? & 0x10) != 0 {
            let next_fmt = rel_format(orig_fmt, 2)?;
            if read::<u8>(next_fmt, 0)? == 0x11 {
                pp_arg = ptr_addr;
                format = next_fmt;
                continue;
            }
        }
        return Ok(());
    }
    Err(BAD)
}

unsafe fn active_server_stub_params() -> Option<(usize, usize, usize)> {
    let frame = calls::current()?;
    let msg = frame.message;
    let buf_start = read::<usize>(msg, 16).ok()?;
    let buf_len = read::<u32>(msg, 24).ok()? as usize;
    let buf_end = buf_start.checked_add(buf_len)?;
    let iface = read::<usize>(msg, 40).ok()?;
    let server_info = read::<usize>(iface, 80).ok()?;
    let stub_desc = read::<usize>(server_info, 0).ok()?;
    let pfn_free = read::<usize>(stub_desc, 16).ok()?;
    Some((buf_start, buf_end, pfn_free))
}

unsafe fn free_if_not_borrowed(
    buf_start: usize,
    buf_end: usize,
    pfn_free: usize,
    buffer: usize,
) -> bool {
    if buf_start <= buf_end && buffer >= buf_start && buffer <= buf_end {
        return false;
    }
    if pfn_free != 0 && ss::valid_free_callback(pfn_free) {
        return ss::free_callback(pfn_free, buffer).is_ok();
    }
    false
}

unsafe fn user_free(async_handle: usize, buffer: usize) -> bool {
    if async_handle != 0 {
        if !accessible(async_handle, RPC_ASYNC_STATE_SIZE as usize, false) {
            return false;
        }
        let Ok([size, sig]) = read::<[u32; 2]>(async_handle, 0) else {
            return false;
        };
        if size != RPC_ASYNC_STATE_SIZE || sig != RPC_ASYNC_SIGNATURE {
            return false;
        }
        let Ok(stub_info) = read::<usize>(async_handle, 0x10) else {
            return false;
        };
        if stub_info != 0 && accessible(stub_info, NDR_ASYNC_MESSAGE_SIZE as usize, false) {
            if let Ok([msg_size, msg_sig]) = read::<[u32; 2]>(stub_info, 0) {
                if msg_size == NDR_ASYNC_MESSAGE_SIZE && msg_sig == NDR_ASYNC_SIGNATURE {
                    let stub_msg = stub_info + ASYNC_STUB_MSG_OFFSET;
                    let Ok(buf_start) = read::<usize>(stub_msg, STUB_BUFFER_START) else {
                        return false;
                    };
                    let Ok(buf_end) = read::<usize>(stub_msg, STUB_BUFFER_END) else {
                        return false;
                    };
                    let Ok(pfn_free) = read::<usize>(stub_msg, STUB_PFN_FREE) else {
                        return false;
                    };
                    return free_if_not_borrowed(buf_start, buf_end, pfn_free, buffer);
                }
            }
        }
        if asynchronous::status(async_handle) != INVALID_ASYNC_HANDLE {
            if let Some((buf_start, buf_end, pfn_free)) = active_server_stub_params() {
                return free_if_not_borrowed(buf_start, buf_end, pfn_free, buffer);
            }
        }
        return false;
    }

    if let Some((buf_start, buf_end, pfn_free)) = active_server_stub_params() {
        return free_if_not_borrowed(buf_start, buf_end, pfn_free, buffer);
    }
    false
}

pub extern "win64" fn NdrGetTypeFlags(format_char: u8) -> u32 {
    NDR_TYPE_FLAGS[format_char as usize]
}

pub unsafe extern "win64" fn NdrUnmarshallBasetypeInline(stub: *mut u8, arg: *mut u8, format: u8) {
    if let Err(code) = unmarshall_basetype_inline(stub as usize, arg as usize, format) {
        crate::unwind::raise_export_exception(
            NdrUnmarshallBasetypeInline as *const () as usize,
            "rpcrt4.dll",
            "NdrUnmarshallBasetypeInline",
            code as u32,
            &[],
        );
    }
}

pub unsafe extern "win64" fn NdrpMemoryIncrement(
    stub: *mut u8,
    memory: *mut u8,
    format: *const u8,
) -> *mut u8 {
    match memory_increment(stub as usize, memory as usize, format as usize, 0) {
        Ok(next) => next as *mut u8,
        Err(code) => {
            crate::unwind::raise_export_exception(
                NdrpMemoryIncrement as *const () as usize,
                "rpcrt4.dll",
                "NdrpMemoryIncrement",
                code as u32,
                &[],
            );
            ptr::null_mut()
        }
    }
}

pub unsafe extern "win64" fn NdrOutInit(stub: *mut u8, format: *const u8, pp_arg: *mut *mut u8) {
    if let Err(code) = out_init(stub as usize, format as usize, pp_arg as usize) {
        crate::unwind::raise_export_exception(
            NdrOutInit as *const () as usize,
            "rpcrt4.dll",
            "NdrOutInit",
            code as u32,
            &[],
        );
    }
}

pub unsafe extern "win64" fn RpcUserFree(async_handle: usize, buffer: *mut c_void) {
    let _ = user_free(async_handle, buffer as usize);
}

#[cfg(test)]
mod tests {
    use super::super::{NdrRpcSsDefaultAllocate, NdrRpcSsDefaultFree};
    use super::*;
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe fn free_meml_chain(stub: usize) {
        let mut node = read::<usize>(stub, STUB_MEMORY_LIST).unwrap_or(0);
        while node != 0 {
            let sig = read::<u32>(node, 0).unwrap_or(0);
            let stored = read::<u32>(node, 4).unwrap_or(0) as usize;
            let prev = read::<usize>(node, 16).unwrap_or(0);
            if sig == MEML_SIGNATURE && stored <= node {
                NdrRpcSsDefaultFree((node - stored) as *mut c_void);
            }
            node = prev;
        }
        set(stub, STUB_MEMORY_LIST, 0usize);
    }

    #[test]
    fn ndr_type_flags_and_getter_match_retail_table() {
        assert_eq!(NDR_TYPE_FLAGS[0x00], 0);
        for fc in 0x01u8..=0x10 {
            assert_eq!(NdrGetTypeFlags(fc), 0x0001, "fc={fc:#x}");
        }
        for fc in 0x11u8..=0x14 {
            assert_eq!(NdrGetTypeFlags(fc), 0x0202, "fc={fc:#x}");
        }
        for fc in 0x15u8..=0x1a {
            assert_eq!(NdrGetTypeFlags(fc), 0x0084, "fc={fc:#x}");
        }
        for fc in 0x1bu8..=0x21 {
            assert_eq!(NdrGetTypeFlags(fc), 0x0008, "fc={fc:#x}");
        }
        for fc in 0x22u8..=0x29 {
            assert_eq!(NdrGetTypeFlags(fc), 0x0010, "fc={fc:#x}");
        }
        assert_eq!(NdrGetTypeFlags(0x2a), 0x00a0);
        assert_eq!(NdrGetTypeFlags(0x2b), 0x00a0);
        assert_eq!(NdrGetTypeFlags(0x2c), 0x0000);
        assert_eq!(NdrGetTypeFlags(0x2d), 0x00c0);
        assert_eq!(NdrGetTypeFlags(0x2e), 0x00c0);
        assert_eq!(NdrGetTypeFlags(0x2f), 0x0002);
        for fc in 0x30u8..=0x32 {
            assert_eq!(NdrGetTypeFlags(fc), 0x0100, "fc={fc:#x}");
        }
        assert_eq!(NdrGetTypeFlags(0xb1), 0x0084);
        assert_eq!(NdrGetTypeFlags(0xb2), 0x00c0);
        assert_eq!(NdrGetTypeFlags(0xb3), 0x00c0);
        assert_eq!(NdrGetTypeFlags(0xb4), 0x00c0);
        assert_eq!(NdrGetTypeFlags(0xb7), 0x0000);
        assert_eq!(NdrGetTypeFlags(0xb8), 0x0001);
        assert_eq!(NdrGetTypeFlags(0xb9), 0x0001);
        assert_eq!(NdrGetTypeFlags(0xff), 0x0000);
        for fc in 0..=u8::MAX {
            assert_eq!(NdrGetTypeFlags(fc), NDR_TYPE_FLAGS[fc as usize]);
        }
    }

    #[test]
    fn unmarshall_basetype_inline_handles_widths_extension_unaligned_and_bounds() {
        unsafe {
            let mut stub_buf = [0u8; 401];
            let stub = stub_buf.as_mut_ptr().add(1) as usize;
            let mut wire = [0u64; 4];
            let base = wire.as_mut_ptr() as usize;
            let bytes = wire.as_mut_ptr().cast::<u8>();
            // Byte 0: 0xfe (u8), Bytes 2..4: 0x8001 (u16), Bytes 4..8: 0x80000002 (i32/u32),
            // Bytes 8..16: 0x1122334455667788 (u64), Bytes 16..20: 0x80000003 (FC_UINT3264)
            bytes.add(0).write(0xfe);
            bytes.add(2).cast::<u16>().write_unaligned(0x8001);
            bytes.add(4).cast::<u32>().write_unaligned(0x8000_0002);
            bytes
                .add(8)
                .cast::<u64>()
                .write_unaligned(0x1122_3344_5566_7788);
            bytes.add(16).cast::<u32>().write_unaligned(0x8000_0003);

            set(stub, STUB_BUFFER, [base, base, base + 20]);
            let mut slot_raw = [0xa5u8; 10];
            let slot = slot_raw.as_mut_ptr().add(1) as usize;

            unmarshall_basetype_inline(stub, slot, 0x01).unwrap();
            assert_eq!(read::<u64>(slot, 0), Ok(0x0000_0000_0000_00fe));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 1));

            unmarshall_basetype_inline(stub, slot, 0x0d).unwrap(); // FC_ENUM16 aligns to +2
            assert_eq!(read::<u64>(slot, 0), Ok(0x0000_0000_0000_8001));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 4));

            unmarshall_basetype_inline(stub, slot, 0x08).unwrap(); // FC_LONG sign-extends
            assert_eq!(read::<u64>(slot, 0), Ok(0xffff_ffff_8000_0002));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 8));

            unmarshall_basetype_inline(stub, slot, 0x0b).unwrap(); // FC_HYPER 8-byte aligned
            assert_eq!(read::<u64>(slot, 0), Ok(0x1122_3344_5566_7788));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 16));

            unmarshall_basetype_inline(stub, slot, 0xb9).unwrap(); // FC_UINT3264 zero-extends
            assert_eq!(read::<u64>(slot, 0), Ok(0x0000_0000_8000_0003));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 20));
            assert_eq!((slot_raw[0], slot_raw[9]), (0xa5, 0xa5));

            // FC_IGNORE checks Buffer <= BufferEnd without modifying slot.
            unmarshall_basetype_inline(stub, 0, 0x0f).unwrap();
            assert_eq!(read::<u64>(slot, 0), Ok(0x0000_0000_8000_0003));

            // Short buffer fails with BAD without modifying slot or cursor.
            assert_eq!(unmarshall_basetype_inline(stub, slot, 0x01), Err(BAD));
            assert_eq!(read::<u64>(slot, 0), Ok(0x0000_0000_8000_0003));
            assert_eq!(read::<usize>(stub, STUB_BUFFER), Ok(base + 20));

            // Cursor past end fails even for FC_IGNORE.
            set(stub, STUB_BUFFER, base + 21);
            assert_eq!(unmarshall_basetype_inline(stub, slot, 0x0f), Err(BAD));
        }
    }

    #[test]
    fn memory_increment_covers_aggregates_conformance_array_info_and_errors() {
        unsafe {
            let mut stub_buf = [0u8; 401];
            let stub = stub_buf.as_mut_ptr().add(1) as usize;
            let mem = 0x1000usize;

            let f_rp = [0x11u8, 0x08, 0x08, 0x5c];
            assert_eq!(
                memory_increment(stub, mem, f_rp.as_ptr() as usize, 0),
                Ok(mem + 8)
            );

            let f_struct = [0x15u8, 0x03, 0x18, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_struct.as_ptr() as usize, 0),
                Ok(mem + 0x18)
            );

            let f_lg = [0x1eu8, 0x03, 0x40, 0x01, 0x00, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_lg.as_ptr() as usize, 0),
                Ok(mem + 0x140)
            );

            // FC_CARRAY with top-level StackTop conformance (count=5, elem_size=6 -> 30)
            let stack_val: u32 = 5;
            set(stub, STUB_STACK_TOP, ptr::addr_of!(stack_val) as usize);
            let f_carray = [0x1bu8, 0x01, 0x06, 0x00, 0x29, 0x00, 0x00, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_carray.as_ptr() as usize, 0),
                Ok(mem + 30)
            );
            assert_eq!(read::<usize>(stub, STUB_MAX_COUNT), Ok(5));

            // FC_CSTRUCT (fixed=12) + tail FC_CARRAY (count=5, elem=6)
            let f_cstruct = [
                0x17u8, 0x03, 0x0c, 0x00, 0x02, 0x00, // offset +2 -> byte 6
                0x1b, 0x01, 0x06, 0x00, 0x29, 0x00, 0x00, 0x00,
            ];
            assert_eq!(
                memory_increment(stub, mem, f_cstruct.as_ptr() as usize, 0),
                Ok(mem + 42)
            );
            set(stub, STUB_UFLAGS, 0x04u8);
            assert_eq!(
                memory_increment(stub, mem, f_cstruct.as_ptr() as usize, 0),
                Ok(mem + 12)
            );
            set(stub, STUB_UFLAGS, 0u8);

            // FC_BOGUS_ARRAY with pArrayInfo + embedded FC_STRUCT (size 12), count=3 -> 36
            let counts = [3u32, 7u32];
            let mut arr_info = [0usize; 6];
            arr_info[0] = 0; // Dimension = 0
            arr_info[1] = counts.as_ptr() as usize; // BufferConformanceMark
            arr_info[3] = counts.as_ptr() as usize; // MaxCountArray
            set(stub, STUB_ARRAY_INFO, arr_info.as_mut_ptr() as usize);
            let f_bogus_arr = [
                0x21u8, 0x03, 0x00, 0x00, // header
                0x29, 0x00, 0x00, 0x00, // conf desc (ignored because pArrayInfo matches)
                0xff, 0xff, 0xff, 0xff, // var desc
                0x4c, 0x00, 0x02, 0x00, // FC_EMBEDDED_COMPLEX -> +2 -> byte 16
                0x15, 0x03, 0x0c, 0x00, // FC_STRUCT size=12
            ];
            assert_eq!(
                memory_increment(stub, mem, f_bogus_arr.as_ptr() as usize, 0),
                Ok(mem + 36)
            );
            assert_eq!(arr_info[0], 0); // Dimension restored
            set(stub, STUB_ARRAY_INFO, 0usize);

            // FC_C_WSTRING sized with constant conformance 10 -> 20 bytes
            let f_cwstr = [0x25u8, 0x44, 0x40, 0x00, 0x0a, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_cwstr.as_ptr() as usize, 0),
                Ok(mem + 20)
            );

            // FC_ENCAPSULATED_UNION (inc = 4, union_size = 16 -> 20)
            let f_eunion = [0x2au8, 0x48, 0x10, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_eunion.as_ptr() as usize, 0),
                Ok(mem + 20)
            );

            // FC_NON_ENCAPSULATED_UNION (corr_inc=0, arms offset at +6 -> +2 -> byte 8: size=24)
            let f_neunion = [0x2bu8, 0x08, 0x29, 0x00, 0x00, 0x00, 0x02, 0x00, 0x18, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_neunion.as_ptr() as usize, 0),
                Ok(mem + 24)
            );

            // FC_USER_MARSHAL (presented size at +4 = 32)
            let f_um = [0xb4u8, 0x00, 0x00, 0x00, 0x20, 0x00];
            assert_eq!(
                memory_increment(stub, mem, f_um.as_ptr() as usize, 0),
                Ok(mem + 32)
            );

            // FC_RANGE (FC_ENUM16 -> memory size 4)
            let f_range = [0xb7u8, 0x0d, 0, 0, 0, 0, 10, 0, 0, 0];
            assert_eq!(
                memory_increment(stub, mem, f_range.as_ptr() as usize, 0),
                Ok(mem + 4)
            );

            // Overflow > 0x7fffffff raises INVALID_BOUND
            let big_count: u32 = 0x4000_0000;
            set(stub, STUB_STACK_TOP, ptr::addr_of!(big_count) as usize);
            assert_eq!(
                memory_increment(stub, mem, f_carray.as_ptr() as usize, 0),
                Err(INVALID_BOUND)
            );

            // Unsupported format char raises INTERNAL_ERROR
            let f_bad = [0x08u8, 0];
            assert_eq!(
                memory_increment(stub, mem, f_bad.as_ptr() as usize, 0),
                Err(INTERNAL_ERROR)
            );

            // Cyclic FC_SUPPLEMENT terminates with BAD
            let f_cycle = [0xb6u8, 0x00, 0xfe, 0xff]; // rel -2 -> points back to +0
            assert_eq!(
                memory_increment(stub, mem, f_cycle.as_ptr() as usize, 0),
                Err(BAD)
            );
        }
    }

    #[test]
    fn out_init_allocates_zeroes_tracks_meml_handles_nested_ref_and_arena() {
        unsafe {
            let mut stub_buf = [0u8; 401];
            let stub = stub_buf.as_mut_ptr().add(1) as usize;
            set(
                stub,
                120,
                [
                    NdrRpcSsDefaultAllocate as *const () as usize,
                    NdrRpcSsDefaultFree as *const () as usize,
                ],
            );

            // 1. Simple [out] long*
            let mut out_raw = [0xccu8; 10];
            let pp_arg = out_raw.as_mut_ptr().add(1) as usize;
            let f_simple_long = [0x11u8, 0x08, 0x08, 0x5c];
            out_init(stub, f_simple_long.as_ptr() as usize, pp_arg).unwrap();
            let p1 = read::<usize>(pp_arg, 0).unwrap();
            assert_ne!(p1, 0);
            assert_eq!(read::<u32>(p1, 0), Ok(0));
            assert_eq!((out_raw[0], out_raw[9]), (0xcc, 0xcc));
            let mem_node = read::<usize>(stub, STUB_MEMORY_LIST).unwrap();
            assert_eq!(read::<u32>(mem_node, 0), Ok(MEML_SIGNATURE));
            assert_eq!(read::<usize>(mem_node, 8), Ok(pp_arg));

            // 2. Nested [out] long** (FC_RP|FC_POINTER_DEREF -> FC_RP|FC_SIMPLE_POINTER FC_LONG)
            let f_nested_ref = [
                0x11u8, 0x10, 0x02, 0x00, // offset +2 -> byte 4
                0x11, 0x08, 0x08, 0x5c,
            ];
            let mut outer_ptr = 0usize;
            out_init(
                stub,
                f_nested_ref.as_ptr() as usize,
                ptr::addr_of_mut!(outer_ptr) as usize,
            )
            .unwrap();
            assert_ne!(outer_ptr, 0);
            let inner_ptr = read::<usize>(outer_ptr, 0).unwrap();
            assert_ne!(inner_ptr, 0);
            assert_eq!(read::<u32>(inner_ptr, 0), Ok(0));

            // 3. Zero-sized conformant string rejects with INVALID_BOUND
            let f_zero_str = [0x11u8, 0x00, 0x02, 0x00, 0x22, 0x44, 0x40, 0x00, 0x00, 0x00];
            let mut str_out = 0x1234usize;
            assert_eq!(
                out_init(
                    stub,
                    f_zero_str.as_ptr() as usize,
                    ptr::addr_of_mut!(str_out) as usize,
                ),
                Err(INVALID_BOUND)
            );
            assert_eq!(str_out, 0x1234);

            free_meml_chain(stub);

            // 4. pAllocAllNodesContext bump arena path (FixedPatch = 1)
            let mut arena = [0x5au8; 64];
            let arena_begin = arena.as_mut_ptr() as usize;
            let mut ctx = [arena_begin, arena_begin, arena_begin + 32, 1usize];
            set(stub, STUB_ALLOC_ALL_NODES, ctx.as_mut_ptr() as usize);
            let f_struct16 = [0x11u8, 0x00, 0x02, 0x00, 0x15, 0x03, 0x10, 0x00];
            let mut arena_out = 0usize;
            out_init(
                stub,
                f_struct16.as_ptr() as usize,
                ptr::addr_of_mut!(arena_out) as usize,
            )
            .unwrap();
            assert!(arena_out >= arena_begin && arena_out + 16 <= arena_begin + 32);
            assert_eq!(read::<[u8; 16]>(arena_out, 0), Ok([0u8; 16]));
            // Exceeding arena end raises BAD when FixedPatch != 0.
            let f_struct24 = [0x11u8, 0x00, 0x02, 0x00, 0x15, 0x03, 0x18, 0x00];
            assert_eq!(
                out_init(
                    stub,
                    f_struct24.as_ptr() as usize,
                    ptr::addr_of_mut!(arena_out) as usize,
                ),
                Err(BAD)
            );
            set(stub, STUB_ALLOC_ALL_NODES, 0usize);

            // 5. Executable page pp_arg is rejected
            let exec_page =
                virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();
            assert_eq!(
                out_init(stub, f_simple_long.as_ptr() as usize, exec_page),
                Err(BAD)
            );
            virtual_free(exec_page, 0, MEM_RELEASE).unwrap();
        }
    }

    #[test]
    fn rpc_user_free_skips_wire_buffer_and_invokes_validated_free() {
        static FREED_ADDR: AtomicUsize = AtomicUsize::new(0);
        unsafe fn test_dispatch(
            _target: u64,
            arg0: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            FREED_ADDR.store(arg0 as usize, Ordering::SeqCst);
            0
        }

        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(Some(test_dispatch));
            let code = virtual_alloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ).unwrap();

            let mut async_msg = [0u8; NDR_ASYNC_MESSAGE_SIZE as usize + 1];
            let msg_ptr = async_msg.as_mut_ptr().add(1) as usize;
            set(msg_ptr, 0, [NDR_ASYNC_MESSAGE_SIZE, NDR_ASYNC_SIGNATURE]);
            let stub_msg = msg_ptr + ASYNC_STUB_MSG_OFFSET;

            let wire = [0u8; 32];
            let wire_start = wire.as_ptr() as usize;
            let wire_end = wire_start + wire.len();
            set(stub_msg, STUB_BUFFER_START, [wire_start, wire_end]);
            set(stub_msg, STUB_PFN_FREE, code);

            let mut async_state = [0u8; RPC_ASYNC_STATE_SIZE as usize + 1];
            let state_ptr = async_state.as_mut_ptr().add(1) as usize;
            set(state_ptr, 0, [RPC_ASYNC_STATE_SIZE, RPC_ASYNC_SIGNATURE]);
            set(state_ptr, 0x10, msg_ptr);

            // Borrowed wire pointer must NOT be freed.
            FREED_ADDR.store(0, Ordering::SeqCst);
            assert!(!user_free(state_ptr, wire_start + 8));
            assert_eq!(FREED_ADDR.load(Ordering::SeqCst), 0);

            // External buffer IS freed via validated callback.
            let target_buf = 0x1234_5678usize;
            assert!(user_free(state_ptr, target_buf));
            assert_eq!(FREED_ADDR.load(Ordering::SeqCst), target_buf);

            // Builtin NdrRpcSsDefaultFree frees a real heap block cleanly.
            set(
                stub_msg,
                STUB_PFN_FREE,
                NdrRpcSsDefaultFree as *const () as usize,
            );
            let block = NdrRpcSsDefaultAllocate(24);
            assert!(!block.is_null());
            assert!(user_free(state_ptr, block as usize));

            // Non-executable / invalid pfnFree is rejected.
            FREED_ADDR.store(0, Ordering::SeqCst);
            set(stub_msg, STUB_PFN_FREE, wire_start);
            assert!(!user_free(state_ptr, target_buf));
            assert_eq!(FREED_ADDR.load(Ordering::SeqCst), 0);

            // Corrupted signature is rejected.
            set(stub_msg, STUB_PFN_FREE, code);
            set(state_ptr, 4, 0u32);
            assert!(!user_free(state_ptr, target_buf));
            assert_eq!(FREED_ADDR.load(Ordering::SeqCst), 0);

            // NULL AsyncHandle outside an active server call is a safe no-op.
            assert!(!user_free(0, target_buf));

            virtual_free(code, 0, MEM_RELEASE).unwrap();
        }
    }
}
