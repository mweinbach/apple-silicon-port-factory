//! MMDevAPI 10.0.10240.16384 ordinal 13, RVA 4de30. The debug line
//! continues across calls; the timestamp and thread ID start a new line.
use crate::kernel32::{process, time};
use crate::types::SYSTEMTIME;
use crate::va::win64_varargs_thunk;
use std::sync::atomic::{AtomicBool, Ordering};

static LINE_START: AtomicBool = AtomicBool::new(true);
const SIZE: usize = 4096;

unsafe fn record(slots: *const u64, count: usize, start: bool) -> Option<(Vec<u8>, bool)> {
    let mut data = if start {
        let mut t = SYSTEMTIME::default();
        time::GetLocalTime(&mut t);
        format!(
            "{:02}/{:02} {:02}:{:02}:{:02}.{:04} T:{:04x} ",
            t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds,
            crate::teb::thread_id()
        ).into_bytes()
    } else {
        Vec::new()
    };
    data.extend(crate::ucrt::printf::diagnostic_record(slots, count, SIZE - 1 - data.len())?);
    let newline = data.last() == Some(&b'\n');
    if newline && SIZE - data.len() > 2 {
        data.pop();
        data.extend_from_slice(b"\r\n");
    }
    data.push(0);
    Some((data, newline))
}

unsafe extern "win64" fn trace_impl(slots: *const u64) {
    if process::IsDebuggerPresent() == 0 {
        return;
    }
    let (lo, hi) = crate::incoming_rsp();
    let count = if lo != 0 && lo == slots as u64 {
        (hi.saturating_sub(lo) / 8) as usize
    } else {
        // The native ARM64 fallback thunk supplies twelve local slots.
        12
    };
    if let Some((data, newline)) = record(slots, count, LINE_START.load(Ordering::Relaxed)) {
        LINE_START.store(newline, Ordering::Relaxed);
        process::OutputDebugStringA(data.as_ptr());
    }
}

win64_varargs_thunk!(trace => trace_impl, ());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_formats_only_validated_slots_and_bounds_the_terminator() {
        unsafe {
            let wide = [0u8, b'A', 0, 0, 0];
            let args = [c"%*s:%S:%I64x%%\n".as_ptr() as u64, 3, c"ok".as_ptr() as u64,
                wide.as_ptr().add(1) as u64, 0x1122334455667788];
            let (line, next) = record(args.as_ptr(), args.len(), false).unwrap();
            assert_eq!(line, b" ok:A:1122334455667788%\r\n\0");
            assert!(next);
            assert!(record(args.as_ptr(), args.len() - 1, true).is_none());
            let bad = [c"%s".as_ptr() as u64, 1];
            assert!(record(bad.as_ptr(), 2, false).is_none());
            let long = [c"%05000d".as_ptr() as u64, 1];
            let (line, next) = record(long.as_ptr(), 2, true).unwrap();
            assert_eq!(line.len(), SIZE);
            assert_eq!(line.last(), Some(&0));
            assert!(!next);
        }
    }
}
