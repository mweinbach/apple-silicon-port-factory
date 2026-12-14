//! Frame selection adapted from Wine 12.0-rc2 dlls/ntdll/{signal_x86_64,
//! exception}.c, tested against dlls/ntdll/tests/exception.c.
//! Copyright 1999 Turchanov Sergey, 1999, 2005 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Walk only checked Win64 guest frames. A guest-to-host boundary, absent
//! unwind metadata for a foreign address, or an unreadable stack ends the
//! walk. Function table callbacks are never run from the snapshot reader.

use crate::crash;
use crate::kernel32::memory::{guest_io_accessible, write_guest_io_bytes};
use crate::unwind::{in_pe_image, lookup_function_entry_no_callbacks, Context, R8, RCX, RDX};
use std::ptr::addr_of;

/// Use the same upper bound as the runtime's EH record walk. The crash
/// reporter's guest-only reader recovers .pdata and leaf frames, checking
/// each access and never scanning for plausible return addresses.
pub(crate) fn guest_backtrace(ctx: &Context, max: usize) -> Vec<u64> {
    if max == 0 || ctx.rip < 0x10000 {
        return Vec::new();
    }
    if !in_pe_image(ctx.rip)
        && lookup_function_entry_no_callbacks(ctx.rip).is_none()
        && lookup_function_entry_no_callbacks(ctx.rip - 1).is_none()
    {
        return Vec::new();
    }
    let ranges = crash::current_stack_ranges();
    if !ranges
        .iter()
        .any(|range| (range.0..range.1).contains(&ctx.rsp()))
    {
        return Vec::new();
    }
    crash::walk_guest_state(Some((ctx.gpr, ctx.rip)), &ranges, max.min(100_000))
        .frames
        .into_iter()
        .take_while(|frame| frame.in_pe)
        .map(|frame| frame.pc)
        .collect()
}

// On x86-64 the naked capture shim only initializes a subset of CONTEXT.
// Both bridges populate every GPR and RIP.
unsafe fn captured(input: *const Context) -> Context {
    let mut ctx = Context::zeroed();
    ctx.gpr = addr_of!((*input).gpr).read_unaligned();
    ctx.rip = addr_of!((*input).rip).read_unaligned();
    ctx
}

// ULONG RtlWalkFrameChain(void **output, ULONG count, ULONG flags)
crate::context_capturing_export!(RtlWalkFrameChain => walk);

unsafe extern "win64" fn walk(input: *mut Context, _cursor: usize) -> u64 {
    let ctx = captured(input);
    let out = ctx.gpr[RCX] as *mut u8;
    let count = ctx.gpr[RDX] as u32 as usize;
    let skip = (ctx.gpr[R8] as u32 >> 8) as usize;
    if skip >= count || out.is_null() {
        return 0;
    }
    // count bounds the number of frames inspected, including skipped ones.
    let frames = guest_backtrace(&ctx, count);
    let Some(selected) = frames.get(skip..) else {
        return 0;
    };
    let size = size_of_val(selected);
    if !guest_io_accessible(out as usize, size, true) {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(selected.as_ptr().cast::<u8>(), size);
    if write_guest_io_bytes(out, bytes).is_err() {
        return 0;
    }
    if !selected.is_empty() {
        let _ = super::backtraces::record_guest_backtrace(selected);
    }
    selected.len() as u64
}

// void RtlGetCallersAddress(void **caller, void **parent)
crate::context_capturing_export!(RtlGetCallersAddress => callers);

unsafe extern "win64" fn callers(input: *mut Context, _cursor: usize) -> u64 {
    let ctx = captured(input);
    let caller = ctx.gpr[RCX] as *mut u8;
    let parent = ctx.gpr[RDX] as *mut u8;
    if !guest_io_accessible(caller as usize, 8, true)
        || !guest_io_accessible(parent as usize, 8, true)
    {
        return 0;
    }
    // The entry shim has already removed this helper's own frame. Index 0
    // is the PC immediately following the guest's call to this function.
    let frames = guest_backtrace(&ctx, 3);
    let address = |i: usize| frames.get(i).copied().unwrap_or(0).to_le_bytes();
    if write_guest_io_bytes(caller, &address(1)).is_ok()
        && write_guest_io_bytes(parent, &address(2)).is_ok()
        && !frames.is_empty()
    {
        let _ = super::backtraces::record_guest_backtrace(&frames);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwind::{RtlAddFunctionTable, RtlDeleteFunctionTable, RSP};
    use pe_image::RuntimeFunction;

    #[test]
    fn capture_shims_are_direct_exports() {
        for name in ["RtlWalkFrameChain", "RtlGetCallersAddress"] {
            let entry = crate::ntdll::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0));
        }
        #[cfg(target_arch = "x86_64")]
        type Capture = unsafe extern "win64" fn();
        #[cfg(not(target_arch = "x86_64"))]
        type Capture = unsafe extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64;
        let _: [Capture; 2] = [RtlWalkFrameChain, RtlGetCallersAddress];
    }

    #[test]
    fn frame_counts_include_skips_and_caller_pair_starts_one_frame_up() {
        struct Registration(*const RuntimeFunction);
        impl Drop for Registration {
            fn drop(&mut self) {
                assert_eq!(unsafe { RtlDeleteFunctionTable(self.0) }, 1);
            }
        }

        let mut image = [0x90u8; 96];
        // A four-byte prologue allocating 32 bytes at each level.
        image[80..86].copy_from_slice(&[1, 4, 1, 0, 4, 0x32]);
        let base = image.as_ptr() as u64;
        let function = RuntimeFunction {
            begin_rva: 0,
            end_rva: 64,
            unwind_rva: 80,
        };
        let mut stack = [0u8; 128];
        stack[33..41].copy_from_slice(&(base + 21).to_le_bytes());
        stack[73..81].copy_from_slice(&(base + 31).to_le_bytes());
        let mut ctx = Context::zeroed();
        ctx.rip = base + 11;
        ctx.gpr[RSP] = stack.as_ptr() as u64 + 1;
        unsafe {
            assert_eq!(RtlAddFunctionTable(&function, 1, base), 1);
            let _registration = Registration(&function);
            assert_eq!(
                guest_backtrace(&ctx, usize::MAX),
                [base + 11, base + 21, base + 31]
            );
            let mut output = [0xa5u8; 26];
            ctx.gpr[RCX] = output.as_mut_ptr().add(1) as u64;
            ctx.gpr[RDX] = (1u64 << 32) | 3;
            ctx.gpr[R8] = (1u64 << 32) | 0x1ff;
            assert_eq!(walk(&mut ctx, 0), 2);
            assert_eq!(output[1..9], (base + 21).to_le_bytes());
            assert_eq!(output[9..17], (base + 31).to_le_bytes());
            assert_eq!(output[0], 0xa5);
            assert_eq!(output[17..], [0xa5; 9]);
            ctx.gpr[RDX] = 1;
            assert_eq!(walk(&mut ctx, 0), 0);
            output.fill(0x77);
            ctx.gpr[RDX] = output.as_mut_ptr().add(9) as u64;
            callers(&mut ctx, 0);
            assert_eq!(output[1..9], (base + 21).to_le_bytes());
            assert_eq!(output[9..17], (base + 31).to_le_bytes());
            assert_eq!(output[0], 0x77);
            assert_eq!(output[17..], [0x77; 9]);
            ctx.rip = 0;
            callers(&mut ctx, 0);
            assert_eq!(output[1..17], [0; 16]);
            ctx.rip = base + 11;
            ctx.gpr[RSP] = 1;
            assert!(guest_backtrace(&ctx, 3).is_empty());
            ctx.gpr[RSP] = stack.as_ptr() as u64 + 1;
            ctx.gpr[RCX] = 1;
            ctx.gpr[RDX] = 2;
            assert_eq!(walk(&mut ctx, 0), 0);
        }
    }
}
