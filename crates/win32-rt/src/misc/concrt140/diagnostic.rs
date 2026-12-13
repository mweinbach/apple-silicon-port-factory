//! Legacy ConcRT diagnostics. The x64 release runtime formats a bounded
//! wide line, including an optional execution-context prefix. Its debugger
//! flag word is independent of EnableTracing's classic ETW subscription.
//! Deliver breakpoints to the translated guest, never to the host debugger.

use crate::kernel32::process::OutputDebugStringW;
use crate::ucrt::{printf, stdio};
use crate::va::{win64_varargs_thunk, VaList};
use std::sync::atomic::{AtomicU32, Ordering};

const CAPACITY: usize = 1024;
const CORE: &str = "?_ConcRT_CoreAssert@details@Concurrency@@YAXPEBD0H@Z";
const ASSERT: &str = "?_ConcRT_Assert@details@Concurrency@@YAXPEBD0H@Z";

// A debugger can opt in by changing the runtime's private mask. The release
// DLLs have no exported setter. A disabled trace must not fetch varargs.
static TRACE_FLAGS: AtomicU32 = AtomicU32::new(0);

unsafe fn prefix() -> Vec<u16> {
    let Some(context) = super::try_get_current_context() else {
        return Vec::new();
    };
    if super::ext_ctx_get_vproc_id(context) == u32::MAX {
        return Vec::new();
    }
    format!(
        "[{}:{}:{}:{}({})] ",
        super::ext_ctx_get_vproc_id(context) as i32,
        super::ext_ctx_get_id(context) as i32,
        super::ext_ctx_get_sched_group_id(context) as i32,
        super::current_scheduler_id() as i32,
        crate::kernel32::threads::GetCurrentThreadId() as i32,
    )
    .encode_utf16()
    .collect()
}

unsafe fn line(mut buffer: Vec<u16>, fmt: *const u16, args: *const u8) -> Option<Vec<u16>> {
    let remaining = CAPACITY.checked_sub(buffer.len())?;
    let (units, count) = printf::format_legacy_bounded(
        printf::Fmt::Wide(fmt),
        printf::LEGACY_WIDE_SPECIFIERS | printf::LEGACY_MSVCRT_COMPATIBILITY,
        std::ptr::null_mut(),
        args,
        false,
        true,
        false,
        remaining,
    )
    .ok()?;
    if count > remaining {
        // The secure formatter does not retain an overlong conversion.
        return None;
    }
    buffer.extend(
        units
            .into_iter()
            .map(|unit| unit as u16)
            .take_while(|&unit| unit != 0),
    );
    if !buffer.is_empty() && buffer.last() != Some(&10) {
        buffer.truncate(CAPACITY - 1);
        buffer.push(10);
    }
    buffer.push(0);
    Some(buffer)
}

unsafe fn output(mut args: VaList, dump: bool) {
    let fmt = args.next_ptr::<u16>();
    let Some(buffer) = line(prefix(), fmt, args.as_ptr()) else {
        log::warn!("ConcRT: invalid or overlong wide diagnostic");
        return;
    };
    OutputDebugStringW(buffer.as_ptr());
    if dump {
        stdio::write_stream_wide(
            stdio::__acrt_iob_func(2).cast(),
            &buffer[..buffer.len() - 1],
        );
    }
}

unsafe extern "win64" fn trace_args(slots: *const u64) {
    let mut args = VaList::new(slots.cast());
    if (args.next_i32() as u32 & TRACE_FLAGS.load(Ordering::Relaxed)) != 0 {
        output(args, false);
    }
}

unsafe extern "win64" fn dump_args(slots: *const u64) {
    output(VaList::new(slots.cast()), true);
}

win64_varargs_thunk!(concrt_trace => trace_args, ());
win64_varargs_thunk!(dump_message => dump_args, ());

unsafe fn breakpoint(host: *const (), name: &str, version: u32) {
    let dll = match version {
        100 => "msvcr100.dll",
        110 => "msvcr110.dll",
        120 => "msvcr120.dll",
        _ => "concrt140.dll",
    };
    crate::unwind::raise_export_exception(
        host as usize,
        dll,
        name,
        crate::unwind::STATUS_BREAKPOINT,
        &[],
    );
}

pub(in crate::misc) unsafe extern "win64" fn core_assert<const VC: u32>(
    _expression: *const u8,
    _file: *const u8,
    _line: i32,
) {
    breakpoint(core_assert::<VC> as *const (), CORE, VC);
}

pub(in crate::misc) unsafe extern "win64" fn assertion<const VC: u32>(
    expression: *const u8,
    file: *const u8,
    number: i32,
) {
    // The VC10 release assertion reports the expression, breaks, and
    // exits with -8 if the debugger resumes execution after the breakpoint.
    let mut diagnostic = prefix();
    if diagnostic.is_empty() {
        diagnostic.extend(
            format!(
                "[{}] ",
                crate::kernel32::threads::GetCurrentThreadId() as i32
            )
            .encode_utf16(),
        );
    }
    let text = crate::strings::read_ansi_z(expression, CAPACITY);
    let path = crate::strings::read_ansi_z(file, CAPACITY);
    diagnostic.extend(format!("{text}: !!!!!!!Assert Failed({path}: {number})\n").encode_utf16());
    diagnostic.truncate(CAPACITY);
    diagnostic.push(0);
    OutputDebugStringW(diagnostic.as_ptr());
    drop(diagnostic);
    drop(text);
    drop(path);
    breakpoint(assertion::<VC> as *const (), ASSERT, VC);
    crate::ucrt::runtime::exit(-8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_decodes_mixed_arguments_and_keeps_one_line_terminator() {
        unsafe {
            let fmt: Vec<u16> = "%S %d %.1f %I64x\n\0".encode_utf16().collect();
            let slots = [
                c"thread".as_ptr() as u64,
                41,
                2.5f64.to_bits(),
                0x1234_5678_9abc,
            ];
            let output = line(vec![b'!' as u16], fmt.as_ptr(), slots.as_ptr().cast()).unwrap();
            assert_eq!(
                String::from_utf16(&output).unwrap(),
                "!thread 41 2.5 123456789abc\n\0"
            );
            let mut text = vec![b'x' as u16; CAPACITY + 1];
            text.push(0);
            assert!(line(Vec::new(), text.as_ptr(), std::ptr::null()).is_none());
            let max = line(Vec::new(), text.as_ptr().add(1), std::ptr::null()).unwrap();
            assert_eq!(max.len(), CAPACITY + 1);
            assert_eq!(&max[CAPACITY - 1..], &[10, 0]);
            // One slot suffices while the flag mask is disabled.
            trace_args(&u64::MAX);
        }
    }
}
