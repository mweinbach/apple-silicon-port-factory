//! Guest exception entry points and caller context handling. Adapted from
//! Wine 12.0-rc2 dlls/ntdll/{exception,signal_x86_64,unix/server}.c.
//! Copyright 1998, 1999, 2005 Alexandre Julliard and 1999 Turchanov Sergey.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    nt_continue_with_callers, STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::kernel32::memory::inaccessible;
use crate::types::NTSTATUS;
use crate::unwind::{self, Context, ExceptionRecord, RAX, RCX};
use std::ptr::{addr_of, addr_of_mut};

/// The guest machine is always AMD64, including on an Apple Silicon host.
/// Neither native host code nor emulated x64 code is guest ARM64EC.
pub unsafe extern "win64" fn RtlIsEcCode(_address: usize) -> u8 {
    0
}

// Wine's x64 entry returns with *all* registers, including RAX, intact.
// The translated path additionally routes through the runtime stack guard.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn __chkstk() {
    std::arch::naked_asm!("ret")
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn __chkstk() -> u64 {
    // The size is in RAX, never RCX. This fallback handles embedders
    // that call the builtin directly with a guest EH callout.
    let mut ctx = Context::zeroed();
    let Some(cur) = unwind::guest_caller_context(__chkstk as *const () as usize, &mut ctx) else {
        log::warn!("__chkstk requires an active guest callout");
        return 0;
    };
    let size = ctx.gpr[RAX];
    let stack = crate::crash::current_stack_ranges();
    let limit = stack
        .into_iter()
        .find_map(|(lo, hi)| (lo..=hi).contains(&ctx.rsp()).then_some(lo))
        .unwrap_or(0x10000);
    if ctx
        .rsp()
        .checked_sub(size)
        .is_none_or(|new_sp| new_sp < limit)
    {
        let mut rec = unwind::guest_exception_record(0xc000_00fd, ctx.rip, &[]);
        rec.flags = unwind::EXCEPTION_NONCONTINUABLE;
        unwind::dispatch_exception_at(&mut rec, &mut ctx, cur);
    }
    size
}

pub unsafe extern "win64" fn DbgBreakPoint() {
    unwind::raise_export_exception(
        DbgBreakPoint as *const () as usize,
        "ntdll.dll",
        "DbgBreakPoint",
        unwind::STATUS_BREAKPOINT,
        &[],
    );
}

pub unsafe extern "win64" fn DbgUserBreakPoint() {
    unwind::raise_export_exception(
        DbgUserBreakPoint as *const () as usize,
        "ntdll.dll",
        "DbgUserBreakPoint",
        unwind::STATUS_BREAKPOINT,
        &[],
    );
}

// The x64 capture shim only initializes these parts of CONTEXT. Preserve
// populated registers without reading the remaining uninitialized words.
#[cfg(target_arch = "x86_64")]
unsafe fn captured(p: *const Context) -> Context {
    let mut ctx = Context::zeroed();
    ctx.context_flags = addr_of!((*p).context_flags).read_unaligned();
    ctx.gpr = addr_of!((*p).gpr).read_unaligned();
    ctx.rip = addr_of!((*p).rip).read_unaligned();
    ctx.eflags = addr_of!((*p).eflags).read_unaligned();
    ctx.mx_csr = addr_of!((*p).mx_csr).read_unaligned();
    ctx.seg_cs = addr_of!((*p).seg_cs).read_unaligned();
    ctx.seg_ss = addr_of!((*p).seg_ss).read_unaligned();
    ctx.flt_save = addr_of!((*p).flt_save).read_unaligned();
    ctx
}

#[cfg(not(target_arch = "x86_64"))]
unsafe fn captured(p: *const Context) -> Context {
    p.read_unaligned()
}

/// Only the declared parameter slots are initialized by callers.
unsafe fn prepare_record(source: *mut ExceptionRecord, rip: u64) -> ExceptionRecord {
    if source.is_null()
        || inaccessible(source as usize, 28, false).is_some()
        || inaccessible(source as usize + 16, 8, true).is_some()
    {
        return unwind::guest_exception_record(
            unwind::STATUS_ACCESS_VIOLATION,
            rip,
            &[1, (source as u64).wrapping_add(16)],
        );
    }
    let n = addr_of!((*source).number_parameters)
        .read_unaligned()
        .min(15);
    let info = addr_of!((*source).information).cast::<u64>();
    if n != 0 && inaccessible(info as usize, n as usize * 8, false).is_some() {
        return unwind::guest_exception_record(
            unwind::STATUS_ACCESS_VIOLATION,
            rip,
            &[0, info as u64],
        );
    }
    addr_of_mut!((*source).address).write_unaligned(rip as *mut _);
    let mut rec =
        unwind::guest_exception_record(addr_of!((*source).code).read_unaligned(), rip, &[]);
    rec.flags = addr_of!((*source).flags).read_unaligned();
    rec.record = addr_of!((*source).record).read_unaligned();
    rec.number_parameters = n;
    for (i, value) in rec.information[..n as usize].iter_mut().enumerate() {
        *value = info.add(i).read_unaligned();
    }
    rec
}

crate::context_capturing_export!(RtlRaiseException => raise_record);
unsafe extern "win64" fn raise_record(input: *mut Context, cursor: usize) -> u64 {
    let mut ctx = captured(input);
    let mut rec = prepare_record(ctx.gpr[RCX] as *mut ExceptionRecord, ctx.rip);
    unwind::dispatch_exception_at(&mut rec, &mut ctx, unwind::cur_from_raw(cursor));
    unwind::restore_context(&ctx)
}

crate::context_capturing_export!(RtlRaiseStatus => raise_status);
unsafe extern "win64" fn raise_status(input: *mut Context, cursor: usize) -> u64 {
    let mut ctx = captured(input);
    let mut rec = unwind::guest_exception_record(ctx.gpr[RCX] as u32, ctx.rip, &[]);
    rec.flags = unwind::EXCEPTION_NONCONTINUABLE;
    rec.number_parameters = 0;
    loop {
        unwind::dispatch_exception_at(&mut rec, &mut ctx, unwind::cur_from_raw(cursor));
    }
}

crate::context_capturing_export!(KiRaiseUserExceptionDispatcher => raise_teb_code);
unsafe extern "win64" fn raise_teb_code(input: *mut Context, cursor: usize) -> u64 {
    let mut ctx = captured(input);
    let code = crate::teb::field::<u32>(crate::teb::current(), 0x2c0);
    ctx.gpr[RAX] = u64::from(code);
    let mut rec = unwind::guest_exception_record(code, ctx.rip, &[]);
    rec.number_parameters = 0;
    unwind::dispatch_exception_at(&mut rec, &mut ctx, unwind::cur_from_raw(cursor));
    u64::from(code)
}

unsafe fn continue_alert(args: *const u8) -> Result<u8, NTSTATUS> {
    // A small integer is the legacy Boolean argument to NtContinue.
    if args as usize <= 0xff {
        return Ok(u8::from(!args.is_null()));
    }
    if inaccessible(args as usize, 8, false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok((args.add(4).cast::<u32>().read_unaligned() & 1) as u8)
}

pub unsafe extern "win64" fn NtContinueEx(context: *const Context, args: *const u8) -> NTSTATUS {
    if context.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let alert = match continue_alert(args) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if inaccessible(context as usize, size_of::<Context>(), false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    nt_continue_with_callers(context, alert, &[NtContinueEx as *const () as usize])
}

pub unsafe extern "win64" fn NtTestAlert() -> NTSTATUS {
    if crate::thread::has_pending_apc() {
        crate::thread::run_pending_apcs();
    }
    STATUS_SUCCESS
}

// The non-debug NTDLL assertion entry only emits a diagnostic. Read
// bounded strings so even an invalid assertion message remains reportable.
pub unsafe extern "win64" fn RtlAssert(
    assertion: *const u8,
    file: *const u8,
    line: u32,
    message: *const u8,
) {
    let text = |arg: *const u8| {
        if arg.is_null() {
            return String::new();
        }
        super::loader_info::nul_terminated::<1>(arg as usize, 4096)
            .map(|s| String::from_utf8_lossy(&s).into_owned())
            .unwrap_or_else(|| "<unreadable>".into())
    };
    log::error!(
        "RtlAssert {}:{line}: {} {}",
        text(file),
        text(assertion),
        text(message)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_exception_record_retains_declared_fields_and_uses_caller_address() {
        let mut bytes = [0xacu8; size_of::<ExceptionRecord>() + 2];
        unsafe {
            let p = bytes.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            addr_of_mut!((*p).code).write_unaligned(0xe000_0001);
            addr_of_mut!((*p).record).write_unaligned(std::ptr::null_mut());
            addr_of_mut!((*p).flags).write_unaligned(1);
            addr_of_mut!((*p).number_parameters).write_unaligned(1);
            addr_of_mut!((*p).information)
                .cast::<u64>()
                .write_unaligned(0x11223344);
            let r = prepare_record(p, 0x1234);
            assert_eq!(r.code, 0xe000_0001);
            assert_eq!((r.flags, r.number_parameters), (1, 1));
            assert_eq!((r.information[0], r.information[1]), (0x11223344, 0));
            assert_eq!(addr_of!((*p).address).read_unaligned() as usize, 0x1234);
            assert_eq!(bytes[0], 0xac);
            assert_eq!(&bytes[41..], &[0xac; size_of::<ExceptionRecord>() + 2 - 41]);
            assert_eq!(
                prepare_record(std::ptr::null_mut(), 33).code,
                unwind::STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn continue_alert_supports_both_argument_encodings() {
        unsafe {
            let mut args = [0u8; 9];
            args[5] = 3;
            assert_eq!(continue_alert(args.as_ptr().add(1)), Ok(1));
            args[5] = 2;
            assert_eq!(continue_alert(args.as_ptr().add(1)), Ok(0));
            assert_eq!(continue_alert(std::ptr::null()), Ok(0));
            assert_eq!(continue_alert(255usize as *const _), Ok(1));
            assert_eq!(
                continue_alert(256usize as *const _),
                Err(STATUS_ACCESS_VIOLATION)
            );
            assert_eq!(
                NtContinueEx(std::ptr::null(), std::ptr::null()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlIsEcCode(usize::MAX), 0);
        }
    }
}
