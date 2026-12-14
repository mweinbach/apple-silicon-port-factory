//! Guest-local NetAPI assertion diagnostic helper (`NetpAssertFailed`).
//!
//! Corroborated ABI & behavioral references:
//! - MinGW-w64 `lib32/netapi32.def` (`NetpAssertFailed@16`, 4 x 4-byte stdcall
//!   arguments on x86) and `lib-common/netapi32.def`
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec`
//! - OpenNT / Windows NT `netdebug.h` and `netlib/debug.c`:
//!   `VOID NetpAssertFailed(LPDEBUG_STRING FailedAssertion, LPDEBUG_STRING FileName, DWORD LineNumber, LPDEBUG_STRING Message)`
//! - In-tree non-debugger assertion & NetAPI diagnostic conventions:
//!   `crate::ntdll::RtlAssert` and `super::debug_output`
//!
//! Scope and limits:
//! - Routes formatted assertion diagnostics strictly through the runtime's
//!   local `debugstr` sink (`log::info!(target: "debugstr", ...)`) with no
//!   host file, network, or identity access, no process termination, and no
//!   debugger breakpoint trap.
//! - Preserves guest `LastError` across all calls (including foreign threads
//!   without an initialized guest TEB).
//! - Validates guest pointers via checked bounded unaligned reads
//!   (`read_terminated_text`, `guest_io_accessible`, `read_guest_io_bytes`),
//!   sanitizes control characters, and caps each ANSI string at 1024 bytes.
//! - `netapi32.dll!NetpAccessCheckAndAudit` (MinGW `@20`) remains blocked:
//!   its contract requires `SeAuditPrivilege` and a Security Event Log audit
//!   sink (`NtAccessCheckAndAuditAlarm`), which the standalone guest refuses
//!   to bypass with unaudited access checks and cannot satisfy non-failingly.
//! - All 22 `srvcli.dll!Local*` exports remain blocked: they are undocumented
//!   internal Win10+/Server 2012+ `srvcli.dll` helpers absent from public
//!   Windows SDK/WDK headers, MinGW `srvcli.def`, MS-SRVS, OpenNT, ReactOS,
//!   Samba, and Wine (`srvcli.spec` bare `@ stub`).

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, read_terminated_text};
use crate::teb;
use crate::types::err::ERROR_INSUFFICIENT_BUFFER;
use crate::types::{DWORD, LPCSTR};

const MAX_ASSERT_BYTES: usize = 1024;

fn with_preserved_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    let result = f();
    if let Some(err) = saved {
        teb::set_last_error(err);
    }
    result
}

fn sanitize_line_text(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            clean.extend(ch.escape_default());
        } else {
            clean.push(ch);
        }
    }
    clean
}

unsafe fn read_ansi_bounded(ptr: LPCSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    match read_terminated_text(ptr as usize, false, MAX_ASSERT_BYTES) {
        Ok(text) => Some(sanitize_line_text(&text)),
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            let prefix_len = MAX_ASSERT_BYTES - 1;
            let mut buf = vec![0u8; prefix_len];
            if guest_io_accessible(ptr as usize, prefix_len, false)
                && read_guest_io_bytes(ptr, &mut buf).is_ok()
            {
                let raw = String::from_utf8_lossy(&buf);
                let mut clean = sanitize_line_text(&raw);
                clean.push_str("...");
                Some(clean)
            } else {
                Some("<unreadable>".to_string())
            }
        }
        Err(_) => Some("<unreadable>".to_string()),
    }
}

unsafe fn assert_failed_with_sink(
    failed_assertion: LPCSTR,
    file_name: LPCSTR,
    line_number: DWORD,
    message: LPCSTR,
    mut sink: impl FnMut(&str),
) {
    with_preserved_last_error(|| {
        let assertion =
            read_ansi_bounded(failed_assertion).unwrap_or_else(|| "(null)".to_string());
        let file = read_ansi_bounded(file_name).unwrap_or_else(|| "(null)".to_string());
        let line = match read_ansi_bounded(message) {
            Some(msg) if !msg.is_empty() => format!(
                "NetpAssertFailed: Assertion failed: {assertion} in file {file} line {line_number} ({msg})"
            ),
            _ => format!(
                "NetpAssertFailed: Assertion failed: {assertion} in file {file} line {line_number}"
            ),
        };
        sink(&line);
    });
}

// ---------------------------------------------------------------------------
// Exported Win64 entry point
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetpAssertFailed(
    failed_assertion: LPCSTR,
    file_name: LPCSTR,
    line_number: DWORD,
    message: LPCSTR,
) {
    assert_failed_with_sink(failed_assertion, file_name, line_number, message, |line| {
        log::info!(target: "debugstr", "{line}");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn netp_assert_failed_formats_unaligned_and_optional_message() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0x2468_1357);

            // Positive: unaligned buffers with canary bytes and full message.
            let mut expr_buf = [0xA5u8; 32];
            let expr = b"ptr != NULL\0";
            expr_buf[1..1 + expr.len()].copy_from_slice(expr);

            let mut file_buf = [0x5Au8; 32];
            let file = b"netlib\\assert.c\0";
            file_buf[1..1 + file.len()].copy_from_slice(file);

            let mut msg_buf = [0x3Cu8; 32];
            let msg = b"invalid state\0";
            msg_buf[1..1 + msg.len()].copy_from_slice(msg);

            let mut lines = Vec::new();
            assert_failed_with_sink(
                expr_buf.as_ptr().add(1),
                file_buf.as_ptr().add(1),
                42,
                msg_buf.as_ptr().add(1),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(lines.len(), 1);
            assert_eq!(
                lines[0],
                "NetpAssertFailed: Assertion failed: ptr != NULL in file netlib\\assert.c line 42 (invalid state)"
            );
            assert_eq!((expr_buf[0], expr_buf[1 + expr.len()]), (0xA5, 0xA5));
            assert_eq!((file_buf[0], file_buf[1 + file.len()]), (0x5A, 0x5A));
            assert_eq!((msg_buf[0], msg_buf[1 + msg.len()]), (0x3C, 0x3C));
            assert_eq!(teb::last_error(), 0x2468_1357);

            // Positive: NULL and empty optional messages omit parenthesized suffix.
            lines.clear();
            assert_failed_with_sink(
                expr_buf.as_ptr().add(1),
                file_buf.as_ptr().add(1),
                0,
                null(),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(
                lines[0],
                "NetpAssertFailed: Assertion failed: ptr != NULL in file netlib\\assert.c line 0"
            );

            lines.clear();
            assert_failed_with_sink(
                expr_buf.as_ptr().add(1),
                file_buf.as_ptr().add(1),
                u32::MAX,
                b"\0".as_ptr(),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(
                lines[0],
                "NetpAssertFailed: Assertion failed: ptr != NULL in file netlib\\assert.c line 4294967295"
            );

            // Direct Win64 export completes cleanly without changing LastError.
            NetpAssertFailed(
                expr_buf.as_ptr().add(1),
                file_buf.as_ptr().add(1),
                42,
                msg_buf.as_ptr().add(1),
            );
            assert_eq!(teb::last_error(), 0x2468_1357);

            teb::set_last_error(old);
        }
    }

    #[test]
    fn netp_assert_failed_sanitizes_truncates_and_guards_invalid_pointers() {
        unsafe {
            let old = teb::last_error();
            teb::set_last_error(0xCAFE_BABE);

            // Control characters are escaped to prevent log injection.
            let mut lines = Vec::new();
            assert_failed_with_sink(
                b"a\nb\rc\x1bd\0".as_ptr(),
                b"f\t1.c\0".as_ptr(),
                7,
                b"m\x07\nend\0".as_ptr(),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(lines.len(), 1);
            assert!(!lines[0].contains('\n') && !lines[0].contains('\r'));
            assert!(lines[0].contains("\\n"));
            assert!(lines[0].contains("\\t"));

            // Oversized string is bounded and marked truncated.
            let mut long_expr = vec![b'X'; MAX_ASSERT_BYTES + 128];
            long_expr.push(0);
            lines.clear();
            assert_failed_with_sink(
                long_expr.as_ptr(),
                b"long.c\0".as_ptr(),
                99,
                null(),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(lines.len(), 1);
            assert!(lines[0].contains("XXX... in file long.c line 99"));
            assert!(lines[0].len() < MAX_ASSERT_BYTES + 128);

            // Negative: NULL and unreadable pointers never trap.
            lines.clear();
            assert_failed_with_sink(null(), null(), 1, null(), |line| {
                lines.push(line.to_string());
            });
            assert_eq!(
                lines[0],
                "NetpAssertFailed: Assertion failed: (null) in file (null) line 1"
            );

            let bad = 0x1000usize as LPCSTR;
            lines.clear();
            assert_failed_with_sink(bad, bad, 2, bad, |line| {
                lines.push(line.to_string());
            });
            assert_eq!(
                lines[0],
                "NetpAssertFailed: Assertion failed: <unreadable> in file <unreadable> line 2 (<unreadable>)"
            );
            assert_eq!(teb::last_error(), 0xCAFE_BABE);

            teb::set_last_error(old);
        }
    }
}
