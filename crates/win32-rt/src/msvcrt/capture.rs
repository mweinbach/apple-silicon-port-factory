//! VC110/120 previous-context capture and desktop PPL call stacks on Win64.
//! Adapted from Wine 12.0-rc2, dlls/msvcrt/except_x86_64.c.
//! Copyright 2011 Alexandre Julliard. LGPL-2.1-or-later.

use crate::kernel32::memory::inaccessible;
use crate::unwind::{lookup_function_entry, safe_virtual_unwind, Context, RCX};
use pe_image::RuntimeFunction;

// RCX = CONTEXT*. Only VC110 and VC120 expose this helper.
crate::context_capturing_export!(__crtCapturePreviousContext => capture_previous);

// The x86-64 naked bridge captures only selected fields. In particular, the
// home slots, debug registers and reserved FXSAVE fields are not initialized.
// Never copy that part of the bridge's own stack into the caller's buffer.
#[cfg(target_arch = "x86_64")]
unsafe fn captured_context(input: *const Context) -> Context {
    use std::ptr::addr_of;
    let mut ctx = Context::zeroed();
    ctx.context_flags = addr_of!((*input).context_flags).read_unaligned();
    ctx.mx_csr = addr_of!((*input).mx_csr).read_unaligned();
    ctx.seg_cs = addr_of!((*input).seg_cs).read_unaligned();
    ctx.seg_ss = addr_of!((*input).seg_ss).read_unaligned();
    ctx.eflags = addr_of!((*input).eflags).read_unaligned();
    ctx.gpr = addr_of!((*input).gpr).read_unaligned();
    ctx.rip = addr_of!((*input).rip).read_unaligned();
    let fp = addr_of!((*input).flt_save).cast::<u8>();
    let mut copy = |start: usize, count: usize| {
        std::ptr::copy_nonoverlapping(fp.add(start), ctx.flt_save.as_mut_ptr().add(start), count);
    };
    // FCW, FSW, FTW, FOP, FIP, FDP, MXCSR, MXCSR mask and XMM0..15.
    for (start, count) in [(0, 5), (6, 6), (16, 4), (24, 8), (160, 256)] {
        copy(start, count);
    }
    for i in 0..8 {
        copy(32 + 16 * i, 10); // ST(i) without padding
    }
    ctx
}

#[cfg(not(target_arch = "x86_64"))]
unsafe fn captured_context(input: *const Context) -> Context {
    input.read_unaligned()
}

unsafe extern "win64" fn capture_previous(input: *mut Context, _cursor: usize) -> u64 {
    let mut ctx = captured_context(input);
    let output = ctx.gpr[RCX] as *mut Context;
    if inaccessible(output as usize, size_of::<Context>(), true).is_some() {
        log::warn!("__crtCapturePreviousContext: inaccessible output buffer");
        return 0;
    }
    // Wine captures inside this helper, then walks two entries. The bridge
    // has already captured our immediate caller, leaving just one step.
    // No .pdata means stop here, without guessing a leaf return address.
    let pc = ctx.rip;
    if let Some((base, entry)) = lookup_function_entry(pc) {
        // A dynamic table callback can supply an invalid record. The checked
        // unwinder reads the guest's metadata and stack without dispatching a
        // language handler. A failed walk must not publish partial changes.
        let mut next = ctx;
        if inaccessible(entry as usize, size_of::<RuntimeFunction>(), false).is_none()
            && safe_virtual_unwind(base, pc, entry.read_unaligned(), &mut next, true)
        {
            ctx = next;
        }
    }
    output.write_unaligned(ctx);
    0
}

// Desktop PPL CaptureCallstack(void **out, size_t skip, size_t count).
// VC 14.16 crt/src/stl/ppltasks.cpp narrows the counts to DWORD and adds
// one to skip its own wrapper in RtlCaptureStackBackTrace. Our entry has
// already captured that wrapper's caller, so frame 0 is the caller itself.
crate::context_capturing_export!(capture_callstack => capture_stack_trace);

unsafe extern "win64" fn capture_stack_trace(input: *mut Context, _cursor: usize) -> u64 {
    use crate::kernel32::memory::{guest_io_accessible, write_guest_io_bytes};
    use crate::unwind::{R8, RDX};

    let ctx = captured_context(input);
    let out = ctx.gpr[RCX] as *mut u8;
    let skip = ctx.gpr[RDX] as u32 as usize;
    let count = ctx.gpr[R8] as u32 as usize;
    if out.is_null() || count == 0 {
        return 0;
    }
    let frames = crate::ntdll::guest_backtrace(&ctx, skip.saturating_add(count));
    let Some(frames) = frames.get(skip..) else {
        return 0;
    };
    let size = size_of_val(frames);
    if !guest_io_accessible(out as usize, size, true) {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(frames.as_ptr().cast::<u8>(), size);
    if write_guest_io_bytes(out, bytes).is_err() {
        return 0;
    }
    // RtlCaptureStackBackTrace returns USHORT, widened to size_t by PPL.
    frames.len() as u16 as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwind::{
        RtlAddFunctionTable, RtlCaptureContext, RtlDeleteFunctionTable, CONTEXT_FULL, CONTEXT_SIZE,
        RBX, RSP,
    };

    #[repr(align(16))]
    struct Buffer([u8; CONTEXT_SIZE + 2]);

    #[test]
    fn previous_capture_unwinds_one_registered_frame_and_stops_without_metadata() {
        let mut image = [0x90u8; 128];
        // Version 1. PUSH RBX then SUB RSP, 32.
        image[80..88].copy_from_slice(&[1, 5, 2, 0, 5, 0x32, 1, 0x30]);
        let base = image.as_ptr() as u64;
        let entry = RuntimeFunction {
            begin_rva: 0,
            end_rva: 40,
            unwind_rva: 80,
        };
        let mut stack = [0u8; 128];
        stack[33..41].copy_from_slice(&0x8877_6655_4433_2211u64.to_le_bytes());
        stack[41..49].copy_from_slice(&(base + 18).to_le_bytes());
        let mut buffer = Buffer([0xcc; CONTEXT_SIZE + 2]);
        let out = buffer.0.as_mut_ptr().wrapping_add(1).cast::<Context>();
        let mut caller = Context::zeroed();
        caller.context_flags = CONTEXT_FULL;
        caller.gpr[RCX] = out as u64;
        caller.gpr[RBX] = 123;
        caller.gpr[RSP] = stack.as_ptr() as u64 + 1;
        caller.rip = base + 9;
        unsafe {
            assert_eq!(RtlAddFunctionTable(&entry, 1, base), 1);
            capture_previous(&mut caller, 0);
            let saved = out.read_unaligned();
            let mut bad_stack = caller;
            bad_stack.gpr[RSP] = 1;
            capture_previous(&mut bad_stack, 0);
            let failed = out.read_unaligned();
            assert_eq!(RtlDeleteFunctionTable(&entry), 1);
            assert_eq!(saved.rip, base + 18);
            assert_eq!(saved.gpr[RBX], 0x8877_6655_4433_2211);
            assert_eq!(saved.rsp(), caller.rsp() + 48);
            assert_eq!(saved.context_flags, CONTEXT_FULL);
            assert_eq!(failed.rip, caller.rip);
            assert_eq!(failed.rsp(), 1);
            assert_eq!(failed.gpr[RBX], 123);

            capture_previous(&mut caller, 0);
            let leaf = out.read_unaligned();
            assert_eq!(leaf.rip, base + 9);
            assert_eq!(leaf.gpr[RBX], 123);
            assert_eq!(leaf.rsp(), caller.rsp());
        }
        assert_eq!(buffer.0[0], 0xcc);
        assert_eq!(buffer.0[CONTEXT_SIZE + 1], 0xcc);
    }

    #[test]
    fn capture_callstack_counts_only_registered_guest_frames() {
        use crate::unwind::{R8, R9, RDX};

        let mut image = [0x90u8; 128];
        image[80..88].copy_from_slice(&[1, 4, 1, 0, 4, 0x42, 0, 0]); // SUB RSP,40
        let base = image.as_ptr() as u64;
        let entry = RuntimeFunction {
            begin_rva: 0,
            end_rva: 40,
            unwind_rva: 80,
        };
        let mut stack = [0u8; 144];
        stack[41..49].copy_from_slice(&(base + 18).to_le_bytes());
        stack[89..97].copy_from_slice(&(base + 26).to_le_bytes());
        let mut buffer = [0xccu8; 26];
        let mut guard = 0x1122_3344u32;
        let mut caller = Context::zeroed();
        caller.context_flags = CONTEXT_FULL;
        caller.gpr[RCX] = buffer.as_mut_ptr().wrapping_add(1) as u64;
        caller.gpr[R8] = 3;
        caller.gpr[R9] = (&mut guard as *mut u32) as u64;
        caller.gpr[RSP] = stack.as_ptr() as u64 + 1;
        caller.rip = base + 9;
        unsafe {
            assert_eq!(RtlAddFunctionTable(&entry, 1, base), 1);
            let n = capture_stack_trace(&mut caller, 0);
            let saved = buffer;
            buffer.fill(0xcc);
            caller.gpr[RCX] = buffer.as_mut_ptr().add(1) as u64;
            caller.gpr[RDX] = (1 << 32) | 1;
            caller.gpr[R8] = (1 << 32) | 1;
            let n_skip = capture_stack_trace(&mut caller, 0);
            let skipped = buffer;
            buffer.fill(0xcc);
            caller.gpr[RCX] = buffer.as_mut_ptr().add(1) as u64;
            caller.gpr[RDX] = 3;
            let n_empty = capture_stack_trace(&mut caller, 0);
            caller.gpr[RDX] = 0;
            caller.gpr[R8] = 1 << 32;
            let n_zero = capture_stack_trace(&mut caller, 0);
            caller.gpr[R8] = 1;
            caller.gpr[RCX] = 1;
            let n_invalid = capture_stack_trace(&mut caller, 0);
            assert_eq!(RtlDeleteFunctionTable(&entry), 1);

            assert_eq!((n, n_skip, n_empty, n_zero, n_invalid), (3, 1, 0, 0, 0));
            assert_eq!((saved[0], saved[25]), (0xcc, 0xcc));
            for (i, pc) in [base + 9, base + 18, base + 26].into_iter().enumerate() {
                assert_eq!(&saved[1 + i * 8..9 + i * 8], &pc.to_le_bytes());
            }
            assert_eq!(&skipped[1..9], &(base + 18).to_le_bytes());
            assert_eq!(skipped[0], 0xcc);
            assert_eq!(&skipped[9..], &[0xcc; 17]);
            assert_eq!(buffer, [0xcc; 26]);
            assert_eq!(guard, 0x1122_3344);

            caller.gpr[RCX] = buffer.as_mut_ptr().add(1) as u64;
            caller.rip = capture_stack_trace as *const () as u64;
            assert_eq!(capture_stack_trace(&mut caller, 0), 0);
            assert_eq!(buffer, [0xcc; 26]);
        }
        assert_eq!(
            crate::lookup(
                "msvcr120.dll",
                "?CaptureCallstack@platform@details@Concurrency@@YA_KPEAPEAX_K1@Z"
            ),
            Some(capture_callstack as *const ()),
        );
    }

    #[test]
    fn capture_exports_distinguish_the_immediate_caller_from_its_parent() {
        assert_eq!(
            crate::lookup("msvcr120.dll", "__crtCaptureCurrentContext"),
            Some(RtlCaptureContext as *const ()),
        );
        assert_eq!(
            crate::lookup("msvcr120.dll", "__crtCapturePreviousContext"),
            Some(__crtCapturePreviousContext as *const ()),
        );
    }
}
