//! Shell stopwatch events. Calling conventions and the default disabled
//! mode follow Wine 12 dlls/shlwapi/stopwatch.c, Copyright 2004 Jon Griffiths.
//! Mode bits and the DWORD flush result use the Windows SDK's Shlwapi.h.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_alloc::GetPerfTime;
use crate::misc::shell32::checked_units;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use std::cell::Cell;

const CHANNEL: &str = "shlwapi::stopwatch";
const SPMODE_SHELL: u32 = 1;
const SPMODE_DEBUGOUT: u32 = 2;
const SPMODE_FLUSH: u32 = 0x10;

thread_local! {
    static LAST_LOCATION: Cell<u32> = const { Cell::new(0) };
}

pub(super) unsafe extern "win64" fn StopWatchMode() -> u32 {
    if log::log_enabled!(target: CHANNEL, log::Level::Trace) {
        SPMODE_SHELL | SPMODE_DEBUGOUT
    } else {
        0
    }
}

pub(super) unsafe extern "win64" fn StopWatchFlush() -> u32 {
    // No separate host file is created. The configured logger owns buffering.
    log::logger().flush();
    err::ERROR_SUCCESS
}

unsafe fn label_w(label: LPCWSTR) -> Result<String, u32> {
    if label.is_null() {
        return Ok(String::new());
    }
    let wide = checked_units(label, DEFAULT_MAX_STR_LEN)?;
    if wide.len() == DEFAULT_MAX_STR_LEN {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(String::from_utf16_lossy(&wide))
}

unsafe fn label_a(label: LPCSTR) -> Result<String, u32> {
    if label.is_null() {
        return Ok(String::new());
    }
    let bytes = checked_units(label, DEFAULT_MAX_STR_LEN)?;
    if bytes.len() == DEFAULT_MAX_STR_LEN {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let wide = crate::kernel32::string::mb_to_wide(0, 0, &bytes)?;
    Ok(String::from_utf16_lossy(&wide))
}

unsafe fn record(
    class: u32,
    label: Result<String, u32>,
    data: u32,
    mode: u32,
    timestamp: u32,
) -> u32 {
    let label = match label {
        Ok(text) => text,
        Err(status) => return status,
    };
    // A disabled stopwatch consumes no events. A and W report the same
    // validation status even if the logger is filtering this channel.
    if StopWatchMode() != 0 {
        log::trace!(target: CHANNEL,
            "time={timestamp} class={class:#x} data={data:#x} mode={mode:#x} location={:#x} text={label:?}",
            LAST_LOCATION.get());
        if mode & SPMODE_FLUSH != 0 {
            return StopWatchFlush();
        }
    }
    err::ERROR_SUCCESS
}

pub(super) unsafe extern "win64" fn StopWatchA(
    class: u32,
    label: LPCSTR,
    data: u32,
    mode: u32,
    timestamp: u32,
) -> u32 {
    record(class, label_a(label), data, mode, timestamp)
}

pub(super) unsafe extern "win64" fn StopWatchW(
    class: u32,
    label: LPCWSTR,
    data: u32,
    mode: u32,
    timestamp: u32,
) -> u32 {
    record(class, label_w(label), data, mode, timestamp)
}

pub(super) unsafe extern "win64" fn StopWatch_TimerHandler(
    hwnd: HWND,
    data: LPVOID,
    flag: BOOL,
    class_window: *const HWND,
) {
    if StopWatchMode() == 0 {
        return;
    }
    let class = if super::wine_com::valid_buffer(class_window, size_of::<HWND>(), false) {
        Some(class_window.read_unaligned())
    } else {
        None
    };
    log::trace!(target: CHANNEL, "timer time={} hwnd={hwnd:p} data={data:p} flag={flag} class={class:?} location={:#x}",
        GetPerfTime(), LAST_LOCATION.get());
}

pub(super) unsafe extern "win64" fn StopWatch_MarkFrameStart(name: LPCSTR) {
    log::trace!(target: CHANNEL, "frame start time={} location={:#x} name={:?}",
        GetPerfTime(), LAST_LOCATION.get(), label_a(name));
}

pub(super) unsafe extern "win64" fn StopWatch_MarkJavaStop(
    name: LPCWSTR,
    hwnd: HWND,
    reserved: u32,
) {
    log::trace!(target: CHANNEL, "java stop time={} location={:#x} hwnd={hwnd:p} reserved={reserved:#x} name={:?}",
        GetPerfTime(), LAST_LOCATION.get(), label_w(name));
}

pub(super) unsafe extern "win64" fn StopWatch_SetMsgLastLocation(location: u32) -> u32 {
    LAST_LOCATION.set(location);
    location
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn stopwatch_is_thread_local_and_checks_event_text() {
        unsafe {
            let before = LAST_LOCATION.get();
            assert_eq!(StopWatch_SetMsgLastLocation(u32::MAX), u32::MAX);
            assert_eq!(
                std::thread::spawn(|| LAST_LOCATION.get()).join().unwrap(),
                0
            );
            assert_eq!(LAST_LOCATION.get(), u32::MAX);
            StopWatch_SetMsgLastLocation(before);
            assert_eq!(StopWatchMode() & !(SPMODE_SHELL | SPMODE_DEBUGOUT), 0);
            let utf16 = [0xee, b'x', 0, 0, 0];
            let name = utf16.as_ptr().add(1).cast();
            assert_eq!(label_w(name), Ok("x".into()));
            assert_eq!(StopWatchW(2, name, 1, SPMODE_FLUSH, 42), 0);
            assert_eq!(StopWatchA(2, null(), 1, 0, 42), 0);
            assert_ne!(StopWatchA(2, 1usize as LPCSTR, 1, 0, 42), 0);
            assert_eq!(StopWatchFlush(), 0);
        }
    }
}
