//! Apphelp shim diagnostic logging (`ShimDbgPrint`).
//!
//! Primary references:
//! - ReactOS `dll/appcompat/apphelp/apphelp.c` (`ApphelppInitDebugLevel`,
//!   `ShimDbgPrint`) and `dll/appcompat/apphelp/sdbpapi.h` (`SHIM_LOG_LEVEL`:
//!   `SHIM_ERR = 0`, `SHIM_WARN = 1`, `SHIM_INFO = 2`).
//! - Windows internal symbol signature:
//!   `int __cdecl ShimDbgPrint(int iLevelAndFlags, PCH pszFunctionName, PCH Format, ...)`.
//!
//! Scope and limits:
//! - Reads the guest process environment variable `SHIM_DEBUG_LEVEL` via the
//!   virtual process environment (`crate::process::get_env`), defaulting to
//!   `SHIM_ERR` (`0`) when unset or non-numeric. No host environment, host
//!   identity, or network access is performed.
//! - Routes formatted output through `ntdll::vDbgPrintExWithPrefix` to the
//!   runtime's local `debugstr` sink with the Windows 512-byte payload limit
//!   (including the `[Err |Warn|Info|User][%-20s] ` prefix) and preserves
//!   guest `LastError` across all calls.
//! - `ApphelpGetFileAttributes`, `ApphelpFreeFileAttributes`, and the remaining
//!   undocumented SDB accessors in `db/wine12_exports.tsv` lack corroborated
//!   primary-source signatures/layouts across Wine 12, ReactOS, Microsoft Learn,
//!   and public SDK headers and remain withheld.

use crate::kernel32::memory::{guest_io_accessible, read_terminated_text};
use crate::ntdll::{vDbgPrintExWithPrefix, STATUS_SUCCESS};
use crate::process::get_env;
use crate::teb;
use crate::types::{BOOL, FALSE, TRUE};
use crate::va::{win64_varargs_thunk, VaList};

const SHIM_ERR: u32 = 0;
const SHIM_WARN: u32 = 1;
const SHIM_INFO: u32 = 2;

const MAX_FUNC_NAME_BYTES: usize = 256;
const MAX_FUNC_PREFIX_CHARS: usize = 64;
const MAX_FMT_BYTES: usize = 4096;

fn with_preserved_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    let result = f();
    if let Some(err) = saved {
        teb::set_last_error(err);
    }
    result
}

fn parse_debug_level(raw: Option<&str>) -> u32 {
    let Some(text) = raw else {
        return SHIM_ERR;
    };
    let trimmed = text.trim_ascii();
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    digits.parse::<u32>().unwrap_or(SHIM_ERR)
}

fn current_debug_level() -> u32 {
    parse_debug_level(get_env("SHIM_DEBUG_LEVEL").as_deref())
}

fn level_tag(level: u32) -> &'static str {
    match level {
        SHIM_ERR => "Err ",
        SHIM_WARN => "Warn",
        SHIM_INFO => "Info",
        _ => "User",
    }
}

fn sanitize_func_name(name: &str) -> String {
    let mut clean = String::with_capacity(name.len().min(MAX_FUNC_PREFIX_CHARS));
    for ch in name.chars().take(MAX_FUNC_PREFIX_CHARS) {
        if ch.is_control() {
            clean.push(' ');
        } else {
            clean.push(ch);
        }
    }
    clean
}

fn format_prefix(level: u32, func_name: &str) -> Vec<u8> {
    let tag = level_tag(level);
    let clean = sanitize_func_name(func_name);
    let mut bytes = format!("[{tag}][{clean:<20}] ").into_bytes();
    bytes.push(0);
    bytes
}

unsafe fn shim_dbg_print_with_threshold(slots: *const u64, threshold: u32) -> BOOL {
    with_preserved_last_error(|| {
        if slots.is_null() {
            return FALSE;
        }
        let mut args = VaList::new(slots.cast());
        let level = args.next_u64() as u32;
        let func_ptr: *const u8 = args.next_ptr();
        let fmt_ptr: *const u8 = args.next_ptr();

        if level > threshold {
            return FALSE;
        }

        let func_name = if func_ptr.is_null() {
            String::from("(null)")
        } else if !guest_io_accessible(func_ptr as usize, 1, false) {
            return FALSE;
        } else {
            match read_terminated_text(func_ptr as usize, false, MAX_FUNC_NAME_BYTES) {
                Ok(text) => text,
                Err(_) => return FALSE,
            }
        };

        if fmt_ptr.is_null()
            || !guest_io_accessible(fmt_ptr as usize, 1, false)
            || read_terminated_text(fmt_ptr as usize, false, MAX_FMT_BYTES).is_err()
        {
            return FALSE;
        }

        let prefix = format_prefix(level, &func_name);
        let status = vDbgPrintExWithPrefix(prefix.as_ptr(), 0, 0, fmt_ptr, args.as_ptr());
        if status == STATUS_SUCCESS {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn shim_dbg_print(slots: *const u64) -> BOOL {
    shim_dbg_print_with_threshold(slots, current_debug_level())
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

win64_varargs_thunk!(ShimDbgPrint => shim_dbg_print, BOOL);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::strings::to_wide_z;
    use std::ptr;

    struct ShimDebugEnvGuard {
        previous: Option<String>,
    }

    impl ShimDebugEnvGuard {
        fn capture() -> Self {
            Self {
                previous: get_env("SHIM_DEBUG_LEVEL"),
            }
        }

        fn set(&self, value: Option<&str>) {
            let key = to_wide_z("SHIM_DEBUG_LEVEL");
            unsafe {
                match value {
                    Some(v) => {
                        let wv = to_wide_z(v);
                        assert_eq!(SetEnvironmentVariableW(key.as_ptr(), wv.as_ptr()), TRUE);
                    }
                    None => {
                        let _ = SetEnvironmentVariableW(key.as_ptr(), ptr::null());
                    }
                }
            }
        }
    }

    impl Drop for ShimDebugEnvGuard {
        fn drop(&mut self) {
            self.set(self.previous.as_deref());
        }
    }

    #[test]
    fn parse_debug_level_and_prefix_formatting() {
        assert_eq!(parse_debug_level(None), SHIM_ERR);
        assert_eq!(parse_debug_level(Some("")), SHIM_ERR);
        assert_eq!(parse_debug_level(Some("invalid")), SHIM_ERR);
        assert_eq!(parse_debug_level(Some("-1")), SHIM_ERR);
        assert_eq!(parse_debug_level(Some("99999999999999999999")), SHIM_ERR);
        assert_eq!(parse_debug_level(Some("0")), 0);
        assert_eq!(parse_debug_level(Some("1")), 1);
        assert_eq!(parse_debug_level(Some("  2  ")), 2);
        assert_eq!(parse_debug_level(Some("+4")), 4);

        assert_eq!(
            format_prefix(SHIM_ERR, "SdbOpen"),
            b"[Err ][SdbOpen             ] \0"
        );
        assert_eq!(
            format_prefix(SHIM_WARN, "Sdb%s\nName"),
            b"[Warn][Sdb%s Name          ] \0"
        );
        assert_eq!(
            format_prefix(SHIM_INFO, "SdbFindFirstTag"),
            b"[Info][SdbFindFirstTag     ] \0"
        );
        assert_eq!(
            format_prefix(7, "CustomFn"),
            b"[User][CustomFn            ] \0"
        );

        let long = "A".repeat(100);
        let p = format_prefix(SHIM_ERR, &long);
        assert_eq!(p.last(), Some(&0));
        assert_eq!(p.len(), 6 + 1 + MAX_FUNC_PREFIX_CHARS + 2 + 1);
    }

    #[test]
    fn shim_dbg_print_filters_formats_unaligned_and_preserves_last_error() {
        #[cfg(target_arch = "x86_64")]
        type Thunk = unsafe extern "win64" fn();
        #[cfg(not(target_arch = "x86_64"))]
        type Thunk = unsafe extern "win64" fn(
            u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
        ) -> BOOL;
        let _: Thunk = ShimDbgPrint;

        let env = ShimDebugEnvGuard::capture();
        let saved_err = teb::last_error();
        teb::set_last_error(0x5A3C_1234);

        unsafe {
            // Default (unset): SHIM_ERR (0) emits; SHIM_WARN (1) and SHIM_INFO (2) are filtered.
            env.set(None);

            // Unaligned FunctionName, unaligned Format, unaligned %n destination.
            let mut fn_raw = [0xAAu8; 16];
            fn_raw[1..10].copy_from_slice(b"Sdb%sFn\0\0");
            let mut fmt_raw = [0xBBu8; 24];
            fmt_raw[1..14].copy_from_slice(b"tag=%s:%04X%n");
            fmt_raw[14] = 0;
            let mut cnt_raw = [0xCCu8; 6];
            let cnt_ptr = cnt_raw.as_mut_ptr().add(1).cast::<i32>();
            cnt_ptr.write_unaligned(-1);

            let slots = [
                SHIM_ERR as u64,
                fn_raw.as_ptr().add(1) as u64,
                fmt_raw.as_ptr().add(1) as u64,
                b"exe\0".as_ptr() as u64,
                0x2a,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(slots.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), 12);
            assert_eq!((cnt_raw[0], cnt_raw[5]), (0xCC, 0xCC));
            assert_eq!(teb::last_error(), 0x5A3C_1234);

            // Filtered levels return FALSE without reading format or updating %n.
            cnt_ptr.write_unaligned(-1);
            let filtered_warn = [SHIM_WARN as u64, 0, 0, cnt_ptr as u64];
            assert_eq!(shim_dbg_print(filtered_warn.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            let filtered_info = [
                SHIM_INFO as u64,
                b"Fn\0".as_ptr() as u64,
                b"ok%n\0".as_ptr() as u64,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(filtered_info.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            // Dynamic SHIM_DEBUG_LEVEL updates take effect cleanly.
            env.set(Some("1"));
            let warn_slots = [
                SHIM_WARN as u64,
                b"WarnFn\0".as_ptr() as u64,
                b"w=%u%n\0".as_ptr() as u64,
                7,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(warn_slots.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), 3);
            assert_eq!(shim_dbg_print(filtered_info.as_ptr()), FALSE);

            env.set(Some("2"));
            cnt_ptr.write_unaligned(-1);
            assert_eq!(shim_dbg_print(filtered_info.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), 2);

            let user_slots = [
                4u64,
                b"UserFn\0".as_ptr() as u64,
                b"u%n\0".as_ptr() as u64,
                cnt_ptr as u64,
            ];
            cnt_ptr.write_unaligned(-1);
            assert_eq!(shim_dbg_print(user_slots.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            env.set(Some("4"));
            assert_eq!(shim_dbg_print(user_slots.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), 1);

            // Non-numeric SHIM_DEBUG_LEVEL falls back to SHIM_ERR (0).
            env.set(Some("not-a-number"));
            assert_eq!(shim_dbg_print(warn_slots.as_ptr()), FALSE);

            #[cfg(not(target_arch = "x86_64"))]
            {
                let mut direct_count = -1i32;
                let rc = ShimDbgPrint(
                    SHIM_ERR as u64,
                    b"DirectFn\0".as_ptr() as u64,
                    b"%u:%x%n\0".as_ptr() as u64,
                    9,
                    0xbc,
                    ptr::addr_of_mut!(direct_count) as u64,
                    0, 0, 0, 0, 0, 0,
                );
                assert_eq!(rc, TRUE);
                assert_eq!(direct_count, 4);
            }

            // NULL FunctionName formats safely as "(null)".
            cnt_ptr.write_unaligned(-1);
            let null_fn_slots = [
                SHIM_ERR as u64,
                0,
                b"nullfn%n\0".as_ptr() as u64,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(null_fn_slots.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), 6);

            // Negative guards: unreadable func/fmt, NULL fmt, %f, NULL %n, >512 truncation.
            cnt_ptr.write_unaligned(-1);
            let bad_fn = [
                SHIM_ERR as u64,
                0x1000,
                b"ok%n\0".as_ptr() as u64,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(bad_fn.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            let null_fmt = [SHIM_ERR as u64, b"Fn\0".as_ptr() as u64, 0, cnt_ptr as u64];
            assert_eq!(shim_dbg_print(null_fmt.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            let bad_fmt = [
                SHIM_ERR as u64,
                b"Fn\0".as_ptr() as u64,
                0x1000,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(bad_fmt.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            let float_fmt = [
                SHIM_ERR as u64,
                b"Fn\0".as_ptr() as u64,
                b"%f%n\0".as_ptr() as u64,
                0,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(float_fmt.as_ptr()), FALSE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            let null_n = [
                SHIM_ERR as u64,
                b"Fn\0".as_ptr() as u64,
                b"abc%n\0".as_ptr() as u64,
                0,
            ];
            assert_eq!(shim_dbg_print(null_n.as_ptr()), FALSE);

            let mut long_fmt = [b'x'; 520];
            long_fmt[515] = b'%';
            long_fmt[516] = b'n';
            long_fmt[517] = 0;
            let long_slots = [
                SHIM_ERR as u64,
                b"LongFn\0".as_ptr() as u64,
                long_fmt.as_ptr() as u64,
                cnt_ptr as u64,
            ];
            assert_eq!(shim_dbg_print(long_slots.as_ptr()), TRUE);
            assert_eq!(cnt_ptr.read_unaligned(), -1);

            assert_eq!(teb::last_error(), 0x5A3C_1234);
        }

        teb::set_last_error(saved_err);
    }
}
