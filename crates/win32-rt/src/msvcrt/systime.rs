//! Local clock snapshots for the CRTs and Win64 MSVCR120 OS wrappers.
//!
//! Wine 12.0-rc2 lists the clock and private NLS entry points as stubs.
//! The clock declaration is in include/msvcrt/time.h (Copyright 2000
//! Francois Gouget). Process wrappers and parameter validation follow
//! dlls/msvcrt/{misc.c,errno.c} (Copyright 2000 Jon Griffiths) and process.c
//! (Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen, 1997, 2000
//! Uwe Bonnes, 2000 Jon Griffiths, 2007 Hans Leidekker).
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.
//!
//! The private NLS signatures follow the CRT awint.h declarations, whose
//! reserved arguments are supplied by the CRT.

use crate::kernel32::{process, string as nls};
use crate::types::{now_filetime, BOOL, EPOCH_DIFF_100NS, LPCWSTR, LPWSTR, SYSTEMTIME};
use crate::ucrt::{errno, runtime, time};
use std::ffi::c_void;
use std::ptr;

const _: () = assert!(std::mem::size_of::<time::Tm>() == 36);

// Read a single FILETIME so the millisecond return value and every field
// of the local calendar, including DST and weekday, describe one instant.
// This also respects the frozen clock used for shadow execution.
unsafe fn local_clock(out: *mut time::Tm, ticks: u64) -> u32 {
    let seconds = (ticks / 10_000_000) as i64 - (EPOCH_DIFF_100NS / 10_000_000) as i64;
    if time::_localtime64_s(out, &seconds) != 0 {
        return 0;
    }
    ((ticks / 10_000) % 1000) as u32
}

pub unsafe extern "win64" fn _getsystime(out: *mut time::Tm) -> u32 {
    if out.is_null() {
        errno::set(errno::EINVAL);
        runtime::invalid_parameter("_getsystime");
        return 0;
    }
    local_clock(out, now_filetime())
}

pub(crate) unsafe extern "win64" fn vc_getsystime(out: *mut time::Tm) -> u32 {
    if out.is_null() {
        errno::set(errno::EINVAL);
        super::compat::msvcr120_invalid_parameter("_getsystime");
        return 0;
    }
    local_clock(out, now_filetime())
}

pub(crate) unsafe extern "win64" fn legacy_getsystime(out: *mut time::Tm) -> u32 {
    if out.is_null() {
        errno::set(errno::EINVAL);
        super::_invalid_parameter(ptr::null(), ptr::null(), ptr::null(), 0, 0);
        return 0;
    }
    local_clock(out, now_filetime())
}

fn startup_show_mode(startup: &[u8; 104]) -> i32 {
    // Win64 STARTUPINFOW has dwFlags at 60 and wShowWindow at 64.
    const STARTF_USESHOWWINDOW: u32 = 1;
    let flags = u32::from_le_bytes(startup[60..64].try_into().unwrap());
    if flags & STARTF_USESHOWWINDOW != 0 {
        i32::from(u16::from_le_bytes([startup[64], startup[65]]))
    } else {
        crate::user32::window::SW_SHOWDEFAULT
    }
}

pub(crate) unsafe extern "win64" fn __crtGetShowWindowMode() -> i32 {
    let mut startup = [0; 104];
    process::GetStartupInfoW(startup.as_mut_ptr());
    startup_show_mode(&startup)
}

pub(crate) unsafe extern "win64" fn __crtTerminateProcess(code: u32) -> i32 {
    process::TerminateProcess(process::GetCurrentProcess(), code)
}

pub(crate) unsafe extern "win64" fn __crtUnhandledException(ep: *mut [*mut c_void; 2]) -> i32 {
    // The CRT explicitly removes the top-level application filter before
    // asking the OS to process the exception. It does not restore the filter.
    process::SetUnhandledExceptionFilter(ptr::null_mut());
    process::UnhandledExceptionFilter(ep)
}

type EnumLocale = unsafe extern "win64" fn(LPWSTR, u32, isize) -> BOOL;

pub(crate) unsafe extern "win64" fn __crtEnumSystemLocalesEx(
    callback: Option<EnumLocale>,
    flags: u32,
    param: isize,
) -> BOOL {
    nls::EnumSystemLocalesEx(callback, flags, param, ptr::null_mut())
}

pub(crate) unsafe extern "win64" fn __crtGetDateFormatEx(
    locale: LPCWSTR,
    flags: u32,
    date: *const SYSTEMTIME,
    format: LPCWSTR,
    out: LPWSTR,
    capacity: i32,
) -> i32 {
    nls::GetDateFormatEx(locale, flags, date, format, out, capacity, ptr::null())
}

// Time formatting is the one format wrapper with the same six slots as NLS.
pub(crate) use nls::GetTimeFormatEx as __crtGetTimeFormatEx;

pub(crate) unsafe extern "win64" fn __crtCompareStringEx(
    locale: LPCWSTR,
    flags: u32,
    left: LPCWSTR,
    left_len: i32,
    right: LPCWSTR,
    right_len: i32,
) -> i32 {
    nls::CompareStringEx(
        locale,
        flags,
        left,
        left_len,
        right,
        right_len,
        ptr::null_mut(),
        ptr::null_mut(),
        0,
    )
}

pub(crate) unsafe extern "win64" fn __crtLCMapStringEx(
    locale: LPCWSTR,
    flags: u32,
    src: LPCWSTR,
    len: i32,
    dst: LPWSTR,
    capacity: i32,
) -> i32 {
    nls::LCMapStringEx(
        locale,
        flags,
        src,
        len,
        dst,
        capacity,
        ptr::null_mut(),
        ptr::null_mut(),
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{err, unix_to_filetime, FALSE, TRUE};

    #[test]
    fn process_wrappers_follow_startup_flags_and_clear_the_application_filter() {
        let show: unsafe extern "win64" fn() -> i32 = __crtGetShowWindowMode;
        let terminate: unsafe extern "win64" fn(u32) -> i32 = __crtTerminateProcess;
        let exception: unsafe extern "win64" fn(*mut [*mut c_void; 2]) -> i32 =
            __crtUnhandledException;
        for (name, addr) in [
            ("__crtGetShowWindowMode", show as *const ()),
            ("__crtTerminateProcess", terminate as *const ()),
            ("__crtUnhandledException", exception as *const ()),
        ] {
            assert_eq!(crate::lookup("msvcr120.dll", name), Some(addr));
        }
        let mut startup = [0; 104];
        startup[60..64].copy_from_slice(&0x100u32.to_le_bytes());
        startup[64..66].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(startup_show_mode(&startup), 10);
        startup[60] |= 1;
        assert_eq!(startup_show_mode(&startup), 3);
        startup[64] = 0;
        assert_eq!(startup_show_mode(&startup), 0);

        unsafe extern "win64" fn old_filter(_: *mut [*mut c_void; 2]) -> i32 {
            0
        }
        unsafe {
            process::GetStartupInfoW(startup.as_mut_ptr());
            assert_eq!(show(), startup_show_mode(&startup));
            let mut record = [0u8; 1 + std::mem::size_of::<crate::unwind::ExceptionRecord>()];
            let mut table = [0u8; 17];
            let ep = table.as_mut_ptr().add(1).cast::<[*mut c_void; 2]>();
            ep.write_unaligned([record.as_mut_ptr().add(1).cast(), ptr::null_mut()]);
            let saved = process::SetUnhandledExceptionFilter(old_filter as *mut c_void);
            let result = exception(ep);
            let remaining = process::SetUnhandledExceptionFilter(saved);
            assert_eq!(result, 1);
            assert!(remaining.is_null());
        }
    }

    #[test]
    fn clock_returns_milliseconds_and_an_unaligned_local_tm_from_one_sample() {
        unsafe {
            let seconds = 1_704_067_200i64;
            let mut raw = [0xcdu8; 38];
            let out = raw.as_mut_ptr().add(1).cast::<time::Tm>();
            let mut expected = time::Tm::default();
            assert_eq!(time::_localtime64_s(&mut expected, &seconds), 0);
            let ticks = unix_to_filetime(seconds, 987_654_300);
            assert_eq!(local_clock(out, ticks), 987);
            assert_eq!(out.read_unaligned(), expected);
            type Clock = unsafe extern "win64" fn(*mut time::Tm) -> u32;
            for (dll, f) in [
                ("crtdll.dll", legacy_getsystime as Clock),
                ("msvcrt.dll", legacy_getsystime as Clock),
                ("msvcr120.dll", vc_getsystime as Clock),
                ("ucrtbase.dll", _getsystime as Clock),
            ] {
                assert_eq!(
                    crate::lookup(dll, "_getsystime"),
                    Some(f as *const ()),
                    "{dll}"
                );
                assert!(f(out) < 1000);
                let tm = out.read_unaligned();
                assert!((0..=59).contains(&tm.tm_sec));
                assert!((0..=365).contains(&tm.tm_yday));
                assert!((0..=6).contains(&tm.tm_wday));
                assert_eq!((raw[0], raw[37]), (0xcd, 0xcd));
            }
        }
    }

    #[test]
    fn null_clock_output_obeys_each_crts_invalid_parameter_policy() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static PROCESS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn report(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe extern "win64" fn process(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            PROCESS.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe {
            let saved = errno::get();
            let old =
                runtime::_set_thread_local_invalid_parameter_handler(report as *const () as usize);
            let old_process =
                runtime::_set_invalid_parameter_handler(process as *const () as usize);
            CALLS.store(0, Ordering::Relaxed);
            PROCESS.store(0, Ordering::Relaxed);
            type Clock = unsafe extern "win64" fn(*mut time::Tm) -> u32;
            let results = [_getsystime as Clock, vc_getsystime, legacy_getsystime].map(|clock| {
                errno::set(0);
                (clock(ptr::null_mut()), errno::get())
            });
            runtime::_set_thread_local_invalid_parameter_handler(old);
            runtime::_set_invalid_parameter_handler(old_process);
            errno::set(saved);
            assert_eq!(results, [(0, errno::EINVAL); 3]);
            assert_eq!(CALLS.load(Ordering::Relaxed), 1);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn six_slot_nls_wrappers_size_write_and_reject_short_outputs() {
        type Format =
            unsafe extern "win64" fn(LPCWSTR, u32, *const SYSTEMTIME, LPCWSTR, LPWSTR, i32) -> i32;
        type Compare = unsafe extern "win64" fn(LPCWSTR, u32, LPCWSTR, i32, LPCWSTR, i32) -> i32;
        type Map = unsafe extern "win64" fn(LPCWSTR, u32, LPCWSTR, i32, LPWSTR, i32) -> i32;
        let dll = "msvcr120.dll";
        let saved = crate::teb::last_error();
        let locale = to_wide_z("en-US");
        let loc = locale.as_ptr();
        let mut raw = [0xcdu8; 56];
        unsafe {
            let st = raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            st.write_unaligned(SYSTEMTIME {
                wYear: 2000,
                wMonth: 2,
                wDay: 29,
                wHour: 16,
                wMinute: 27,
                wSecond: 43,
                ..SYSTEMTIME::default()
            });
            let out = raw.as_mut_ptr().add(19).cast::<u16>();
            for (name, f, pic, text) in [
                (
                    "__crtGetDateFormatEx",
                    __crtGetDateFormatEx as Format,
                    "yyyy-MM-dd",
                    "2000-02-29",
                ),
                (
                    "__crtGetTimeFormatEx",
                    __crtGetTimeFormatEx as Format,
                    "HH:mm:ss",
                    "16:27:43",
                ),
            ] {
                assert_eq!(crate::lookup(dll, name), Some(f as *const ()));
                let picture = to_wide_z(pic);
                let n = f(loc, 0, st, picture.as_ptr(), ptr::null_mut(), 0);
                assert_eq!(n as usize, text.len() + 1);
                assert_eq!(f(loc, 0, st, picture.as_ptr(), out, n - 1), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(f(loc, 0, st, picture.as_ptr(), out, n), n);
                assert_eq!(from_wide(out), text);
            }
            let compare: Compare = __crtCompareStringEx;
            let map: Map = __crtLCMapStringEx;
            assert_eq!(
                crate::lookup(dll, "__crtCompareStringEx"),
                Some(compare as *const ())
            );
            assert_eq!(
                crate::lookup(dll, "__crtLCMapStringEx"),
                Some(map as *const ())
            );
            let src = to_wide_z("aB");
            assert_eq!(map(loc, 0x200, src.as_ptr(), -1, out, 3), 3);
            assert_eq!(from_wide(out), "AB");
            assert_eq!(compare(loc, 1, src.as_ptr(), -1, out, -1), 2);
            assert_eq!(
                (raw[0], raw[17], raw[18], raw[41]),
                (0xcd, 0xcd, 0xcd, 0xcd)
            );
        }
        crate::teb::set_last_error(saved);
    }

    #[test]
    fn locale_callback_receives_full_lparam_and_can_stop() {
        use std::cell::Cell;
        thread_local! {
            static VISIT: Cell<(usize, u32, isize)> = const { Cell::new((0, 0, 0)) };
            static NESTED: Cell<bool> = const { Cell::new(false) };
        }
        unsafe extern "win64" fn visit(name: LPWSTR, flags: u32, param: isize) -> BOOL {
            VISIT.set((VISIT.get().0 + 1, flags, param));
            // The supplied locale name remains usable in a nested CRT call
            // while enumeration is suspended on the guest callback.
            let text = to_wide_z("aB");
            let mut raw = [0xcdu8; 8];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            NESTED.set(
                !name.is_null()
                    && __crtLCMapStringEx(name, 0x200, text.as_ptr(), -1, out, 3) == 3
                    && raw == [0xcd, b'A', 0, b'B', 0, 0, 0, 0xcd],
            );
            FALSE
        }
        type Enum = unsafe extern "win64" fn(Option<EnumLocale>, u32, isize) -> BOOL;
        let f: Enum = __crtEnumSystemLocalesEx;
        assert_eq!(
            crate::lookup("msvcr120.dll", "__crtEnumSystemLocalesEx"),
            Some(f as *const ())
        );
        let saved = crate::teb::last_error();
        let param = 0x1234_5678_9abc_def0isize;
        VISIT.set((0, 0, 0));
        NESTED.set(false);
        unsafe {
            assert_eq!(f(Some(visit), 0x20, param), TRUE);
            assert_eq!(VISIT.get(), (1, 0x21, param));
            assert!(NESTED.get());
            assert_eq!(f(None, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        crate::teb::set_last_error(saved);
    }
}
