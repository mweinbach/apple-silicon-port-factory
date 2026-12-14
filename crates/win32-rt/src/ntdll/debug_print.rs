//! User-mode debug output adapted from Wine 12.0-rc2
//! dlls/ntdll/rtl.c and dlls/ntdll/tests/rtl.c.
//! Copyright 1996-1998 Marcus Meissner
//! Copyright 1999 Alex Korobka
//! Copyright 2003 Thomas Mertes
//! Copyright 2025 Zhiyi Zhang for CodeWeavers
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Output uses the same local debugstr log target as OutputDebugStringA.
//! This runtime has no attached kernel debugger or debugger exception path.

use super::{
    crt_format::debug_buffer, crt_text::strnlen, NtQueryInformationProcess,
    RtlGetSystemTimePrecise, RtlTimeToElapsedTimeFields, TimeFields, STATUS_INVALID_PARAMETER,
    STATUS_SUCCESS,
};
use crate::{
    handles::CURRENT_PROCESS,
    teb,
    types::{HANDLE, NTSTATUS},
    va::{win64_varargs_thunk, VaList},
};
use std::{
    fmt, ptr,
    sync::atomic::{AtomicU32, Ordering},
};

// The Windows DbgPrintEx payload limit includes any caller-supplied prefix.
// Components with no configured override inherit the WIN2000 filter mask.
const PAYLOAD_LIMIT: usize = 512;
// Guest-only filter masks, indexed by DPFLTR_TYPE (include/dpfilter.h).
// This does not affect host log levels or the logging backend.
const COMPONENT_COUNT: usize = 155;
static FILTERS: [AtomicU32; COMPONENT_COUNT] = [const { AtomicU32::new(0) }; COMPONENT_COUNT];
static WIN2000: AtomicU32 = AtomicU32::new(1);

fn filter(component: u32) -> u32 {
    WIN2000.load(Ordering::Relaxed)
        | FILTERS
            .get(component as usize)
            .map_or(0, |slot| slot.load(Ordering::Relaxed))
}

pub unsafe extern "win64" fn NtSetDebugFilterState(
    component: u32,
    level: u32,
    state: u8,
) -> NTSTATUS {
    let slot = match component {
        u32::MAX => &WIN2000,
        value => {
            let Some(slot) = FILTERS.get(value as usize) else {
                return STATUS_INVALID_PARAMETER;
            };
            slot
        }
    };
    if state != 0 {
        slot.fetch_or(importance(level), Ordering::Relaxed);
    } else {
        slot.fetch_and(!importance(level), Ordering::Relaxed);
    }
    STATUS_SUCCESS
}

fn importance(level: u32) -> u32 {
    if level < 32 {
        1u32 << level
    } else {
        level
    }
}

struct Record<'a> {
    component: u32,
    mask: u32,
    payload: &'a [u8],
}

impl fmt::Display for Record<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The logger adds its own line ending. Preserve other whitespace.
        let text = String::from_utf8_lossy(self.payload);
        let line = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(&text);
        write!(
            formatter,
            "{:08x}:{:08x}: {}",
            self.component, self.mask, line
        )
    }
}

unsafe fn print(
    prefix: *const u8,
    component: u32,
    level: u32,
    format: *const u8,
    args: *const u8,
    sink: impl FnOnce(Record<'_>),
) -> NTSTATUS {
    let mask = importance(level);
    if mask & filter(component) == 0 {
        return STATUS_SUCCESS;
    }
    if prefix.is_null() || format.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut data = [0u8; PAYLOAD_LIMIT];
    let start = strnlen(prefix, data.len());
    ptr::copy_nonoverlapping(prefix, data.as_mut_ptr(), start);
    let Ok(written) = debug_buffer(&mut data[start..], format, args) else {
        return STATUS_INVALID_PARAMETER;
    };
    let data = &data[..start + written];
    let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
    // A host logging callback must not change the caller's LastError.
    // Avoid adopting a foreign thread solely for a log record.
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    sink(Record {
        component,
        mask,
        payload: &data[..end],
    });
    if let Some(error) = saved {
        teb::set_last_error(error);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn vDbgPrintExWithPrefix(
    prefix: *const u8,
    component: u32,
    level: u32,
    format: *const u8,
    args: *const u8,
) -> NTSTATUS {
    print(prefix, component, level, format, args, |record| {
        log::info!(target: "debugstr", "{record}");
    })
}

pub unsafe extern "win64" fn vDbgPrintEx(
    component: u32,
    level: u32,
    format: *const u8,
    args: *const u8,
) -> NTSTATUS {
    vDbgPrintExWithPrefix(b"\0".as_ptr(), component, level, format, args)
}

unsafe extern "win64" fn dbg_print(slots: *const u64) -> NTSTATUS {
    let mut args = VaList::new(slots.cast());
    // Wine's user-mode NTDLL entry point uses component zero, ERROR.
    vDbgPrintEx(0, 0, args.next_ptr(), args.as_ptr())
}

unsafe extern "win64" fn dbg_print_ex(slots: *const u64) -> NTSTATUS {
    let mut args = VaList::new(slots.cast());
    let component = args.next_u64() as u32;
    let level = args.next_u64() as u32;
    vDbgPrintEx(component, level, args.next_ptr(), args.as_ptr())
}

win64_varargs_thunk!(DbgPrint => dbg_print);
win64_varargs_thunk!(DbgPrintEx => dbg_print_ex);

const PROCESS_TIMES_CLASS: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct KernelUserTimes {
    creation_time: i64,
    exit_time: i64,
    kernel_time: i64,
    user_time: i64,
}
const _: () = assert!(std::mem::size_of::<KernelUserTimes>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct RawTimeFields {
    year: i16,
    month: i16,
    day: i16,
    hour: i16,
    minute: i16,
    second: i16,
    milliseconds: i16,
    weekday: i16,
}
const _: () = assert!(std::mem::size_of::<RawTimeFields>() == std::mem::size_of::<TimeFields>());

unsafe fn elapsed_fields(ticks: i64) -> RawTimeFields {
    let clamped = ticks.max(0);
    let mut raw = RawTimeFields::default();
    RtlTimeToElapsedTimeFields(
        &clamped,
        (&mut raw as *mut RawTimeFields).cast::<TimeFields>(),
    );
    raw
}

unsafe fn print_process_times(process: HANDLE, sink: impl FnOnce(Record<'_>)) -> NTSTATUS {
    let mut times = KernelUserTimes::default();
    let status = NtQueryInformationProcess(
        process,
        PROCESS_TIMES_CLASS,
        (&mut times as *mut KernelUserTimes).cast::<u8>(),
        std::mem::size_of::<KernelUserTimes>() as u32,
        ptr::null_mut(),
    );
    if status != STATUS_SUCCESS {
        return status;
    }
    let now = RtlGetSystemTimePrecise();
    let elapsed = elapsed_fields(now.saturating_sub(times.creation_time));
    let kernel = elapsed_fields(times.kernel_time);
    let user = elapsed_fields(times.user_time);
    let msg = format!(
        "Elapsed Time: {} {:02}:{:02}:{:02}.{:03}; Kernel Time: {} {:02}:{:02}:{:02}.{:03}; User Time: {} {:02}:{:02}:{:02}.{:03}\0",
        elapsed.day,
        elapsed.hour,
        elapsed.minute,
        elapsed.second,
        elapsed.milliseconds,
        kernel.day,
        kernel.hour,
        kernel.minute,
        kernel.second,
        kernel.milliseconds,
        user.day,
        user.hour,
        user.minute,
        user.second,
        user.milliseconds,
    );
    let slots = [msg.as_ptr() as u64];
    print(
        b"\0".as_ptr(),
        0,
        0,
        b"%s\0".as_ptr(),
        slots.as_ptr().cast(),
        sink,
    )
}

/// Prints elapsed, kernel, and user times for the current process to the
/// local `debugstr` sink without raising a debugger trap.
///
/// Corroborated against System Informer `phnt` `ntrtl.h`
/// (`NTSYSAPI NTSTATUS NTAPI RtlDebugPrintTimes(VOID)`), MinGW-w64
/// `lib32/ntdll.def` (`RtlDebugPrintTimes@0`), `lib-common/ntdll.def.in`,
/// and Wine 12 `dlls/ntdll/ntdll.spec`.
pub unsafe extern "win64" fn RtlDebugPrintTimes() -> NTSTATUS {
    print_process_times(CURRENT_PROCESS, |record| {
        log::info!(target: "debugstr", "{record}");
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{ANSI_STRING, UNICODE_STRING};

    unsafe fn capture(
        prefix: *const u8,
        level: u32,
        format: *const u8,
        args: *const u8,
    ) -> (NTSTATUS, Option<String>) {
        let mut output = None;
        let status = print(prefix, 0x5a, level, format, args, |record| {
            output = Some(record.to_string());
        });
        (status, output)
    }

    #[test]
    fn debug_print_exports_have_win64_thunks_and_direct_va_list_arguments() {
        #[cfg(target_arch = "x86_64")]
        type Thunk = unsafe extern "win64" fn();
        #[cfg(not(target_arch = "x86_64"))]
        type Thunk = unsafe extern "win64" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
        ) -> NTSTATUS;
        type Print = unsafe extern "win64" fn(u32, u32, *const u8, *const u8) -> NTSTATUS;
        type WithPrefix =
            unsafe extern "win64" fn(*const u8, u32, u32, *const u8, *const u8) -> NTSTATUS;
        let _: Thunk = crate::ntdll::DbgPrint;
        let _: Thunk = crate::ntdll::DbgPrintEx;
        let _: Print = crate::ntdll::vDbgPrintEx;
        let _: WithPrefix = crate::ntdll::vDbgPrintExWithPrefix;
        for name in [
            "DbgPrint",
            "DbgPrintEx",
            "vDbgPrintEx",
            "vDbgPrintExWithPrefix",
        ] {
            let entry = crate::ntdll::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            assert!(!entry.ptr.0.is_null());
            assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0));
        }
        unsafe {
            let call: Print =
                std::mem::transmute(crate::lookup("ntdll.dll", "vDbgPrintEx").unwrap());
            let mut slots = [0u8; 25];
            let va = slots.as_mut_ptr().add(1).cast::<u64>();
            let mut bytes = [0xccu8; 6];
            let count = bytes.as_mut_ptr().add(1).cast::<i32>();
            va.write_unaligned(0xbeef);
            va.add(1).write_unaligned(0x123456789);
            va.add(2).write_unaligned(count as u64);
            let format = b"%08X/%I64x%n\0".as_ptr();
            assert_eq!(call(1, 1, format, va.cast()), STATUS_SUCCESS);
            assert_eq!(bytes, [0xcc; 6]);
            assert_eq!(call(1, 0, format, va.cast()), STATUS_SUCCESS);
            assert_eq!(count.read_unaligned(), 18);
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn filter_changes_stay_local_to_the_target_component() {
        unsafe {
            assert_eq!(NtSetDebugFilterState(151, 5, 1), STATUS_SUCCESS);
            assert_eq!(filter(151), 33);
            assert_eq!(filter(152), 1);
            assert_eq!(NtSetDebugFilterState(151, 32, 0), STATUS_SUCCESS);
            assert_eq!(filter(151), 1);
            assert_eq!(NtSetDebugFilterState(155, 1, 1), STATUS_INVALID_PARAMETER);
        }
    }

    #[test]
    fn masks_filter_before_reading_strings_and_preserve_guest_last_error() {
        unsafe {
            for bit in 0..32 {
                assert_eq!(importance(bit), 1u32 << bit);
            }
            for level in [32, 0x80000001, 0x80000002, u32::MAX] {
                assert_eq!(importance(level), level);
            }
            let null = ptr::null();
            for level in [1, 2, 3, 31, 32, 0x80000002, 0xfffffffe] {
                assert_eq!(capture(null, level, null, null), (STATUS_SUCCESS, None));
            }
            let fmt = b"%s %08X %s \r\n\0".as_ptr();
            let args = [b"one\0".as_ptr() as u64, 0xab, b"two\0".as_ptr() as u64];
            let (status, text) = capture(b"[%] \0".as_ptr(), 0x80000001, fmt, args.as_ptr().cast());
            assert_eq!(status, STATUS_SUCCESS);
            assert_eq!(
                text.as_deref(),
                Some("0000005a:80000001: [%] one 000000AB two ")
            );
            let old = teb::last_error();
            teb::set_last_error(0xdeadbeef);
            let status = print(b"\0".as_ptr(), 0, 0, fmt, args.as_ptr().cast(), |_| {
                teb::set_last_error(5);
            });
            let observed = teb::last_error();
            teb::set_last_error(old);
            assert_eq!((status, observed), (STATUS_SUCCESS, 0xdeadbeef));
        }
    }

    #[test]
    fn debug_print_counts_prefix_toward_limit_and_stops_before_later_slots() {
        unsafe {
            let mut prefix = [b'p'; PAYLOAD_LIMIT + 2];
            prefix[PAYLOAD_LIMIT + 1] = 0;
            let mut count = -1i32;
            let va = [ptr::addr_of_mut!(count) as u64];
            for start in [512, 511, 510] {
                prefix[start] = 0;
                let status = print(
                    prefix.as_ptr(),
                    0,
                    0,
                    b"XY%n\0".as_ptr(),
                    va.as_ptr().cast(),
                    |r| {
                        assert_eq!(r.payload.len(), PAYLOAD_LIMIT);
                        assert_eq!(&r.payload[..start], &prefix[..start]);
                        assert_eq!(&r.payload[start..], &b"XY"[..PAYLOAD_LIMIT - start]);
                    },
                );
                assert_eq!(status, STATUS_SUCCESS);
                assert_eq!(count, -1);
            }
            // Right alignment depends on the *source* width even when the
            // remaining record is shorter than both the field and string.
            let mut source = [b'x'; 521];
            source[520] = 0;
            let value = [source.as_ptr() as u64];
            let empty = b"\0".as_ptr();
            let (_, text) = capture(empty, 0, b"%522s\0".as_ptr(), value.as_ptr().cast());
            assert_eq!(
                text.unwrap(),
                format!("0000005a:00000001:   {}", "x".repeat(510))
            );
            let (_, text) = capture(empty, u32::MAX, empty, ptr::null());
            assert_eq!(text.as_deref(), Some("0000005a:ffffffff: "));
            let (_, text) = capture(empty, 0, b"ok%cafter\0".as_ptr(), [0u64].as_ptr().cast());
            assert_eq!(text.as_deref(), Some("0000005a:00000001: ok"));
            let (_, text) = capture(
                empty,
                0,
                b"%02000000000u\0".as_ptr(),
                [42u64].as_ptr().cast(),
            );
            assert_eq!(
                text.unwrap(),
                format!("0000005a:00000001: {}", "0".repeat(512))
            );
        }
    }

    #[test]
    fn counted_debug_strings_read_only_their_declared_bytes() {
        unsafe {
            let mut bytes = *b"abc";
            let narrow = ANSI_STRING {
                len: 3,
                max: 3,
                buf: bytes.as_mut_ptr(),
            };
            let mut data = [0u8; 5];
            let buf = data.as_mut_ptr().add(1).cast::<u16>();
            buf.write_unaligned(0x3a9);
            buf.add(1).write_unaligned(0x3b2);
            let mut descriptor = [0u8; 17];
            let wide = descriptor.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            wide.write_unaligned(UNICODE_STRING {
                len: 4,
                max: 4,
                buf,
            });
            let a = ptr::addr_of!(narrow) as u64;
            let w = wide as u64;
            let slots = [a, w, a, w, 0x33];
            let (_, text) = capture(
                b"\0".as_ptr(),
                0,
                b"%Z-%wZ-%5.2hZ-%lZ %x\0".as_ptr(),
                slots.as_ptr().cast(),
            );
            assert_eq!(
                text.as_deref(),
                Some("0000005a:00000001: abc-Ωβ-   ab-Ωβ 33")
            );
            for len in [3, 6] {
                wide.write_unaligned(UNICODE_STRING { len, max: 4, buf });
                let result = capture(b"\0".as_ptr(), 0, b"%wZ\0".as_ptr(), [w].as_ptr().cast());
                assert_eq!(result, (STATUS_INVALID_PARAMETER, None));
            }
        }
    }

    #[test]
    fn debug_implementations_advance_past_fixed_slots_and_reject_invalid_input() {
        unsafe {
            let mut count = -1i32;
            let c = ptr::addr_of_mut!(count) as u64;
            let f = b"%u:%I64X%n\0".as_ptr() as u64;
            let args = [f, 42, 0x100000001, c];
            assert_eq!(dbg_print(args.as_ptr()), STATUS_SUCCESS);
            assert_eq!(count, 12);
            count = -1;
            let slots = [
                0xdeadbeef00000000,
                0xfeedface00000000,
                f,
                42,
                0x100000001,
                c,
            ];
            assert_eq!(dbg_print_ex(slots.as_ptr()), STATUS_SUCCESS);
            assert_eq!(count, 12);
            let null = ptr::null();
            let empty = b"\0".as_ptr();
            for (prefix, fmt) in [
                (null, empty),
                (empty, null),
                (empty, b"%d\0".as_ptr()),
                (empty, b"%f %s\0".as_ptr()),
            ] {
                assert_eq!(
                    capture(prefix, 0, fmt, null),
                    (STATUS_INVALID_PARAMETER, None)
                );
            }
        }
    }

    #[test]
    fn rtl_debug_print_times_emits_process_times_and_propagates_handle_errors() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0x13572468);

            let mut output = None;
            let status = print_process_times(CURRENT_PROCESS, |record| {
                output = Some(record.to_string());
            });
            assert_eq!(status, STATUS_SUCCESS);
            let text = output.expect("expected process times debug output");
            assert!(text.contains("Elapsed Time: "), "missing elapsed: {text}");
            assert!(text.contains("Kernel Time: "), "missing kernel: {text}");
            assert!(text.contains("User Time: "), "missing user: {text}");
            assert_eq!(teb::last_error(), 0x13572468);

            // Direct Win64 export succeeds and preserves LastError.
            assert_eq!(RtlDebugPrintTimes(), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x13572468);

            // Negative: invalid process handle propagates STATUS_INVALID_HANDLE with no output.
            let mut bad_output = None;
            let bad_status = print_process_times(0xDEADusize as HANDLE, |record| {
                bad_output = Some(record.to_string());
            });
            assert_eq!(bad_status, super::super::STATUS_INVALID_HANDLE);
            assert!(bad_output.is_none());

            // Negative ticks clamp to zero rather than underflowing fields.
            let clamped = elapsed_fields(-50_000_000);
            assert_eq!(
                (
                    clamped.day,
                    clamped.hour,
                    clamped.minute,
                    clamped.second,
                    clamped.milliseconds
                ),
                (0, 0, 0, 0, 0)
            );
            teb::set_last_error(old);
        }
    }
}
