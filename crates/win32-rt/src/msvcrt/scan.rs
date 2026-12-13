//! Legacy Win64 CRT formatted input. Argument layouts and dispatch adapted from
//! Wine 12.0-rc2 dlls/msvcrt/scanf.c and scanf.h, with the runtime's own scanner.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000, 2003 Uwe Bonnes, 2000 Jon Griffiths, 2002 Daniel Gudbjartsson.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::scanf::{legacy_scan, LegacyInput as Input, LEGACY_WIDE};
use crate::ucrt::stdio::{__acrt_iob_func, FILE};
use crate::va::{win64_varargs_thunk, VaList};
use std::ptr::null_mut;

// The CRT scanner consumes an unsigned capacity after each unsuppressed
// string, scanset or character destination in a secure call. Pre-UCRT wide
// functions default %s/%c to wchar_t and %S/%C to char.
const NARROW: u64 = 0;
const SECURE: u64 = 1;
const WIDE_SECURE: u64 = LEGACY_WIDE | SECURE;

// Parse only the fixed Win64 prefix. The rest of the caller's home area and
// stack stay contiguous, including any capacity slots beyond the fourth GPR.
unsafe fn scan_tail<const HAS_LOCALE: bool>(
    pre80: bool,
    input: Input,
    opts: u64,
    mut args: VaList,
) -> i32 {
    let fmt = args.next_ptr();
    let loc = if HAS_LOCALE {
        args.next_ptr()
    } else {
        null_mut()
    };
    legacy_scan(pre80, input, opts, fmt, loc, args.as_ptr())
}

unsafe extern "win64" fn string<
    const HAS_LEN: bool,
    const HAS_LOCALE: bool,
    const OPTS: u64,
    const PRE80: bool,
>(
    raw: *const u64,
) -> i32 {
    let mut args = VaList::new(raw.cast());
    let buf = args.next_ptr();
    // _sn[w]scanf* takes size_t in units of the input character type, even
    // though Wine's .spec describes this slot as long.
    let len = if HAS_LEN {
        args.next_u64() as usize
    } else {
        usize::MAX
    };
    scan_tail::<HAS_LOCALE>(PRE80, Input::String(buf, len), OPTS, args)
}

unsafe extern "win64" fn stream<
    const HAS_FP: bool,
    const HAS_LOCALE: bool,
    const OPTS: u64,
    const PRE80: bool,
>(
    raw: *const u64,
) -> i32 {
    let mut args = VaList::new(raw.cast());
    let fp = if HAS_FP {
        args.next_ptr()
    } else {
        __acrt_iob_func(0)
    };
    scan_tail::<HAS_LOCALE>(PRE80, Input::Stream(fp), OPTS, args)
}

unsafe extern "win64" fn console<const HAS_LOCALE: bool, const OPTS: u64, const PRE80: bool>(
    raw: *const u64,
) -> i32 {
    scan_tail::<HAS_LOCALE>(PRE80, Input::Console, OPTS, VaList::new(raw.cast()))
}

const COUNTED: bool = true;
const TERMINATED: bool = false;
const FILE_ARG: bool = true;
const STDIN: bool = false;
const LOCALE_ARG: bool = true;
const CURRENT: bool = false;

// Separate entry points select the DLL's invalid-parameter policy without
// storing a process- or thread-global mode during a call into the scanner.
macro_rules! scan_exports {
    ($pre80:literal) => {
        win64_varargs_thunk!(_snscanf => string::<COUNTED, CURRENT, NARROW, $pre80>);
        win64_varargs_thunk!(_snscanf_s => string::<COUNTED, CURRENT, SECURE, $pre80>);
        win64_varargs_thunk!(_snscanf_l => string::<COUNTED, LOCALE_ARG, NARROW, $pre80>);
        win64_varargs_thunk!(_snscanf_s_l => string::<COUNTED, LOCALE_ARG, SECURE, $pre80>);
        win64_varargs_thunk!(_snwscanf => string::<COUNTED, CURRENT, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_snwscanf_s => string::<COUNTED, CURRENT, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(_snwscanf_l => string::<COUNTED, LOCALE_ARG, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_snwscanf_s_l => string::<COUNTED, LOCALE_ARG, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(sscanf => string::<TERMINATED, CURRENT, NARROW, $pre80>);
        win64_varargs_thunk!(sscanf_s => string::<TERMINATED, CURRENT, SECURE, $pre80>);
        win64_varargs_thunk!(swscanf => string::<TERMINATED, CURRENT, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(swscanf_s => string::<TERMINATED, CURRENT, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(_sscanf_l => string::<TERMINATED, LOCALE_ARG, NARROW, $pre80>);
        win64_varargs_thunk!(_sscanf_s_l => string::<TERMINATED, LOCALE_ARG, SECURE, $pre80>);
        win64_varargs_thunk!(_swscanf_l => string::<TERMINATED, LOCALE_ARG, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_swscanf_s_l => string::<TERMINATED, LOCALE_ARG, WIDE_SECURE, $pre80>);

        win64_varargs_thunk!(fscanf => stream::<FILE_ARG, CURRENT, NARROW, $pre80>);
        win64_varargs_thunk!(fscanf_s => stream::<FILE_ARG, CURRENT, SECURE, $pre80>);
        win64_varargs_thunk!(fwscanf => stream::<FILE_ARG, CURRENT, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(fwscanf_s => stream::<FILE_ARG, CURRENT, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(_fscanf_l => stream::<FILE_ARG, LOCALE_ARG, NARROW, $pre80>);
        win64_varargs_thunk!(_fscanf_s_l => stream::<FILE_ARG, LOCALE_ARG, SECURE, $pre80>);
        win64_varargs_thunk!(_fwscanf_l => stream::<FILE_ARG, LOCALE_ARG, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_fwscanf_s_l => stream::<FILE_ARG, LOCALE_ARG, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(scanf => stream::<STDIN, CURRENT, NARROW, $pre80>);
        win64_varargs_thunk!(scanf_s => stream::<STDIN, CURRENT, SECURE, $pre80>);
        win64_varargs_thunk!(wscanf => stream::<STDIN, CURRENT, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(wscanf_s => stream::<STDIN, CURRENT, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(_scanf_l => stream::<STDIN, LOCALE_ARG, NARROW, $pre80>);
        win64_varargs_thunk!(_scanf_s_l => stream::<STDIN, LOCALE_ARG, SECURE, $pre80>);
        win64_varargs_thunk!(_wscanf_l => stream::<STDIN, LOCALE_ARG, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_wscanf_s_l => stream::<STDIN, LOCALE_ARG, WIDE_SECURE, $pre80>);

        win64_varargs_thunk!(_cscanf => console::<CURRENT, NARROW, $pre80>);
        win64_varargs_thunk!(_cscanf_s => console::<CURRENT, SECURE, $pre80>);
        win64_varargs_thunk!(_cscanf_l => console::<LOCALE_ARG, NARROW, $pre80>);
        win64_varargs_thunk!(_cscanf_s_l => console::<LOCALE_ARG, SECURE, $pre80>);
        win64_varargs_thunk!(_cwscanf => console::<CURRENT, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_cwscanf_s => console::<CURRENT, WIDE_SECURE, $pre80>);
        win64_varargs_thunk!(_cwscanf_l => console::<LOCALE_ARG, LEGACY_WIDE, $pre80>);
        win64_varargs_thunk!(_cwscanf_s_l => console::<LOCALE_ARG, WIDE_SECURE, $pre80>);
    };
}

scan_exports!(false);

// The following MSVCR120 exports have a trailing Win64 va_list pointer.
// Signatures cross-checked with Wine include/msvcrt/{stdio,corecrt_wstdio}.h
// and MinGW-w64 sec_api/{stdio_s,wchar_s}.h for the secure forms.
pub unsafe extern "win64" fn vfscanf(fp: *mut FILE, fmt: *const u8, va: *const u8) -> i32 {
    legacy_scan(false, Input::Stream(fp), NARROW, fmt, null_mut(), va)
}

pub unsafe extern "win64" fn vfscanf_s(fp: *mut FILE, fmt: *const u8, va: *const u8) -> i32 {
    legacy_scan(false, Input::Stream(fp), SECURE, fmt, null_mut(), va)
}

pub unsafe extern "win64" fn vfwscanf(fp: *mut FILE, fmt: *const u16, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::Stream(fp),
        LEGACY_WIDE,
        fmt.cast(),
        null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vfwscanf_s(fp: *mut FILE, fmt: *const u16, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::Stream(fp),
        WIDE_SECURE,
        fmt.cast(),
        null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vscanf(fmt: *const u8, va: *const u8) -> i32 {
    vfscanf(__acrt_iob_func(0), fmt, va)
}

pub unsafe extern "win64" fn vscanf_s(fmt: *const u8, va: *const u8) -> i32 {
    vfscanf_s(__acrt_iob_func(0), fmt, va)
}

pub unsafe extern "win64" fn vwscanf(fmt: *const u16, va: *const u8) -> i32 {
    vfwscanf(__acrt_iob_func(0), fmt, va)
}

pub unsafe extern "win64" fn vwscanf_s(fmt: *const u16, va: *const u8) -> i32 {
    vfwscanf_s(__acrt_iob_func(0), fmt, va)
}

pub unsafe extern "win64" fn vsscanf(buf: *const u8, fmt: *const u8, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::String(buf, usize::MAX),
        NARROW,
        fmt,
        null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vswscanf(buf: *const u16, fmt: *const u16, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::String(buf.cast(), usize::MAX),
        LEGACY_WIDE,
        fmt.cast(),
        null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vsscanf_s(buf: *const u8, fmt: *const u8, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::String(buf, usize::MAX),
        SECURE,
        fmt,
        null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vswscanf_s(buf: *const u16, fmt: *const u16, va: *const u8) -> i32 {
    legacy_scan(
        false,
        Input::String(buf.cast(), usize::MAX),
        WIDE_SECURE,
        fmt.cast(),
        null_mut(),
        va,
    )
}

pub(crate) mod pre80 {
    use super::*;

    scan_exports!(true);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ucrt::{errno, locale, runtime, stdio};

    // Prefix decoders used by the original CRTDLL and MSVCR120
    // mixed scanf/printf tests before the wrappers moved here.
    pub(crate) unsafe fn swscanf_impl(raw: *const u64) -> i32 {
        string::<TERMINATED, CURRENT, LEGACY_WIDE, true>(raw)
    }

    pub(crate) unsafe fn sscanf_s_impl(raw: *const u64) -> i32 {
        string::<TERMINATED, CURRENT, SECURE, false>(raw)
    }

    pub(crate) unsafe fn swscanf_s_impl(raw: *const u64) -> i32 {
        string::<TERMINATED, CURRENT, WIDE_SECURE, false>(raw)
    }

    #[test]
    fn legacy_dlls_bind_their_scan_entry_points() {
        use crate::msvcrt::scan as vc120;
        macro_rules! check {
            ($dll:expr, $module:ident, $($name:ident),+ $(,)?) => {
                $(assert_eq!(crate::lookup($dll, stringify!($name)), Some($module::$name as *const ()),
                    "{}!{}", $dll, stringify!($name));)+
            };
        }
        macro_rules! common {
            ($dll:expr, $module:ident) => {
                check!($dll, $module, scanf, scanf_s, sscanf, sscanf_s);
                check!($dll, $module, fscanf, fscanf_s, swscanf, swscanf_s);
                check!($dll, $module, fwscanf, fwscanf_s, wscanf, wscanf_s);
                check!(
                    $dll,
                    $module,
                    _fscanf_l,
                    _fscanf_s_l,
                    _fwscanf_l,
                    _fwscanf_s_l
                );
                check!($dll, $module, _scanf_l, _scanf_s_l, _wscanf_l, _wscanf_s_l);
                check!(
                    $dll,
                    $module,
                    _sscanf_l,
                    _sscanf_s_l,
                    _swscanf_l,
                    _swscanf_s_l
                );
                check!(
                    $dll,
                    $module,
                    _snscanf,
                    _snscanf_s,
                    _snscanf_l,
                    _snscanf_s_l
                );
                check!(
                    $dll,
                    $module,
                    _snwscanf,
                    _snwscanf_s,
                    _snwscanf_l,
                    _snwscanf_s_l
                );
                check!($dll, $module, _cscanf, _cscanf_s, _cscanf_l, _cscanf_s_l);
                check!(
                    $dll,
                    $module,
                    _cwscanf,
                    _cwscanf_s,
                    _cwscanf_l,
                    _cwscanf_s_l
                );
            };
        }
        check!("crtdll.dll", pre80, fwscanf, wscanf, _cscanf);
        check!("crtdll.dll", pre80, sscanf, scanf, fscanf, swscanf);
        common!("msvcrt.dll", pre80);
        for dll in [
            "msvcr80.dll",
            "msvcr90.dll",
            "msvcr100.dll",
            "msvcr110.dll",
            "msvcr120.dll",
        ] {
            common!(dll, vc120);
        }
        check!(
            "msvcr120.dll",
            vc120,
            vfscanf,
            vfscanf_s,
            vfwscanf,
            vfwscanf_s
        );
        check!("msvcr120.dll", vc120, vscanf, vscanf_s, vwscanf, vwscanf_s);
        check!(
            "msvcr120.dll",
            vc120,
            vsscanf,
            vswscanf,
            vsscanf_s,
            vswscanf_s
        );
    }

    #[test]
    fn secure_console_scans_use_the_conio_pushback_queues_and_echo_only_fresh_input() {
        use crate::ucrt::conio;
        let echo = conio::tests::with_console(b"A 7!", || unsafe {
            assert_eq!(conio::_ungetch(b'Z' as i32), b'Z' as i32);
            let mut chars = [0xccu8; 3];
            let mut n = -1i32;
            let args = [
                b"%2c %d\0".as_ptr() as u64,
                chars.as_mut_ptr() as u64,
                2,
                &raw mut n as u64,
            ];
            assert_eq!(console::<CURRENT, SECURE, false>(args.as_ptr()), 2);
            assert_eq!(&chars, b"ZA\xcc");
            assert_eq!(n, 7);
            assert_eq!(runtime::_getch(), b'!' as i32);
        });
        assert_eq!(echo, b"A 7!");

        let bytes = "Ω 2,5".as_bytes();
        let echo = conio::tests::with_console(bytes, || unsafe {
            assert_eq!(conio::_ungetwch(0x03bb), 0x03bb);
            let loc = locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!loc.is_null());
            let fmt: Vec<u16> = "%c%s %lf\0".encode_utf16().collect();
            let mut c = [0xffffu16; 2];
            let mut word = [0xffffu16; 3];
            let mut n = -1.0f64;
            let args = [
                fmt.as_ptr() as u64,
                loc as u64,
                c.as_mut_ptr() as u64,
                1,
                word.as_mut_ptr() as u64,
                2,
                &raw mut n as u64,
            ];
            let result = console::<LOCALE_ARG, WIDE_SECURE, false>(args.as_ptr());
            locale::_free_locale(loc);
            assert_eq!(result, 3);
            assert_eq!(c, [0x03bb, 0xffff]);
            assert_eq!(word, [0x03a9, 0, 0xffff]);
            assert_eq!(n, 2.5);
        });
        assert_eq!(echo, bytes);
    }

    #[test]
    fn counted_input_uses_size_t_and_unaligned_win64_slots() {
        unsafe {
            let mut value = u64::MAX;
            let mut used = -1i32;
            let mut slots = [0u64; 6];
            let raw = slots.as_mut_ptr().byte_add(1);
            raw.cast::<[u64; 5]>().write_unaligned([
                b"31459\0".as_ptr() as u64,
                3,
                b"%d%n\0".as_ptr() as u64,
                (&raw mut value).byte_add(1) as u64,
                &raw mut used as u64,
            ]);
            let read = string::<COUNTED, CURRENT, NARROW, false>;
            assert_eq!(read(raw), 1);
            assert_eq!(used, 3);
            assert_eq!(value.to_le_bytes(), [255, 58, 1, 0, 0, 255, 255, 255]);
            raw.add(1).write_unaligned(0);
            assert_eq!(read(raw), -1);
            assert_eq!(used, 3);
            raw.add(1).write_unaligned(1u64 << 32);
            assert_eq!(read(raw), 1);
            assert_eq!(used, 5);
            assert_eq!(
                (&raw const value)
                    .byte_add(1)
                    .cast::<i32>()
                    .read_unaligned(),
                31459
            );
        }
    }

    #[test]
    fn counted_wide_input_preserves_locale_and_secure_argument_positions() {
        fn odd_wide(s: &str) -> Vec<u8> {
            let mut v = vec![0xcc];
            v.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
            v
        }
        unsafe {
            let loc = locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!loc.is_null());
            let input = odd_wide("skip Ω ok 1,759");
            let fmt = odd_wide("%*s %s %S %lf%n\0");
            let mut wide = [0xccu8; 6];
            let mut narrow = [0xccu8; 4];
            let mut result = 0.0f64;
            let mut used = -1i32;
            let args = [
                input.as_ptr().add(1) as u64,
                14,
                fmt.as_ptr().add(1) as u64,
                loc as u64,
                wide.as_mut_ptr().add(1) as u64,
                2,
                narrow.as_mut_ptr() as u64,
                3,
                &raw mut result as u64,
                &raw mut used as u64,
            ];
            let n = string::<COUNTED, LOCALE_ARG, WIDE_SECURE, false>(args.as_ptr());
            locale::_free_locale(loc);
            assert_eq!((n, used, result), (3, 14, 1.75));
            assert_eq!(wide, [0xcc, 0xa9, 0x03, 0, 0, 0xcc]);
            assert_eq!(&narrow, b"ok\0\xcc");
        }
    }

    #[test]
    fn va_list_secure_capacity_is_unsigned_and_stops_at_first_failure() {
        unsafe {
            let mut first = 0i32;
            let mut last = -1i32;
            let mut s = [0xccu8; 5];
            let args = [
                &raw mut first as u64,
                s.as_mut_ptr() as u64,
                0xaaaa_bbbb_0000_0003,
                &raw mut last as u64,
            ];
            let read: unsafe extern "win64" fn(*const u8, *const u8, *const u8) -> i32 = vsscanf_s;
            let n = read(
                b"7 xyz 8\0".as_ptr(),
                b"%d %s %d\0".as_ptr(),
                args.as_ptr().cast(),
            );
            assert_eq!((n, first, last), (1, 7, -1));
            assert_eq!((s[0], s[3], s[4]), (0, 0xcc, 0xcc));

            let input: Vec<u16> = "abc!\0".encode_utf16().collect();
            let fmt: Vec<u16> = "%[a-z]%c\0".encode_utf16().collect();
            let mut word = [0xffffu16; 5];
            let mut c = [0xffffu16; 2];
            let args = [word.as_mut_ptr() as u64, 4, c.as_mut_ptr() as u64, 1];
            assert_eq!(
                vswscanf_s(input.as_ptr(), fmt.as_ptr(), args.as_ptr().cast()),
                2
            );
            assert_eq!(word, [97, 98, 99, 0, 0xffff]);
            assert_eq!(c, [33, 0xffff]);
        }
    }

    #[test]
    fn binary_wide_scan_uses_raw_utf16_and_restores_both_lookahead_bytes() {
        unsafe {
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            assert!(stdio::_setmode(stdio::_fileno(fp), stdio::O_BINARY) >= 0);
            let bytes: Vec<u8> = "AΩ 17!".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(
                stdio::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), fp),
                bytes.len()
            );
            stdio::rewind(fp);
            let fmt: Vec<u16> = "%s %d\0".encode_utf16().collect();
            let mut word = [0xffffu16; 4];
            let mut n = -1i32;
            let slots = [word.as_mut_ptr() as u64, 3, &raw mut n as u64];
            let result = vfwscanf_s(fp, fmt.as_ptr(), slots.as_ptr().cast());
            let suffix = [stdio::fgetc(fp), stdio::fgetc(fp), stdio::fgetc(fp)];
            assert_eq!(stdio::fclose(fp), 0);
            assert_eq!((result, n), (2, 17));
            assert_eq!(word, [b'A' as u16, 0x03a9, 0, 0xffff]);
            assert_eq!(suffix, [b'!' as i32, 0, -1]);
        }
    }

    #[test]
    fn wide_file_scan_pushes_back_the_next_byte_for_narrow_readers() {
        unsafe {
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            assert!(stdio::_setmode(stdio::_fileno(fp), stdio::O_TEXT) >= 0);
            let bytes = b"word 46!";
            assert_eq!(
                stdio::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), fp),
                bytes.len()
            );
            stdio::rewind(fp);
            let fmt: Vec<u16> = "%s\0".encode_utf16().collect();
            let mut word = [0xffffu16; 5];
            let args = [word.as_mut_ptr() as u64, 5];
            let read: unsafe extern "win64" fn(*mut FILE, *const u16, *const u8) -> i32 =
                vfwscanf_s;
            assert_eq!(read(fp, fmt.as_ptr(), args.as_ptr().cast()), 1);
            assert_eq!(word, [119, 111, 114, 100, 0]);
            assert_eq!(stdio::fgetc(fp), b' ' as i32);
            let mut num = 0i32;
            let args = [&raw mut num as u64];
            assert_eq!(vfscanf(fp, b"%d\0".as_ptr(), args.as_ptr().cast()), 1);
            assert_eq!(num, 46);
            assert_eq!(stdio::fgetc(fp), b'!' as i32);
            assert_eq!(vfscanf(fp, b"%d\0".as_ptr(), args.as_ptr().cast()), -1);
            assert_ne!(stdio::feof(fp), 0);
            assert_eq!(stdio::fclose(fp), 0);
        }
    }

    #[test]
    fn null_arguments_use_the_dlls_callback_policy_without_reading_stdin() {
        use std::cell::Cell;
        thread_local! {
            static PROCESS_CALLS: Cell<u32> = const { Cell::new(0) };
            static THREAD_CALLS: Cell<u32> = const { Cell::new(0) };
        }

        unsafe extern "win64" fn process(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            PROCESS_CALLS.set(PROCESS_CALLS.get() + 1);
        }
        unsafe extern "win64" fn thread(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            THREAD_CALLS.set(THREAD_CALLS.get() + 1);
        }
        struct Restore(usize, usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    runtime::_set_invalid_parameter_handler(self.0);
                    runtime::_set_thread_local_invalid_parameter_handler(self.1);
                    errno::set(self.2);
                }
            }
        }

        unsafe {
            PROCESS_CALLS.set(0);
            THREAD_CALLS.set(0);
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(process as *const () as usize),
                runtime::_set_thread_local_invalid_parameter_handler(thread as *const () as usize),
                errno::get(),
            );
            errno::set(0);
            assert_eq!(vscanf_s(b"%d\0".as_ptr(), std::ptr::null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);

            errno::set(0);
            let fmt: Vec<u16> = "%d\0".encode_utf16().collect();
            let args = [0u64];
            assert_eq!(vfwscanf(null_mut(), fmt.as_ptr(), args.as_ptr().cast()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (2, 0));

            errno::set(0);
            assert_eq!(
                crate::ucrt::scanf::__conio_common_vcscanf(
                    0,
                    std::ptr::null(),
                    null_mut(),
                    args.as_ptr().cast(),
                ),
                -1,
            );
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (2, 1));

            // The UCRT can match literals and suppressed conversions
            // without a list. A real assignment must validate the list.
            let read = |fmt: &[u8]| {
                crate::ucrt::scanf::__stdio_common_vsscanf(
                    0,
                    b"X3".as_ptr(),
                    2,
                    fmt.as_ptr(),
                    null_mut(),
                    std::ptr::null(),
                )
            };
            assert_eq!(read(b"X%*d\0"), 0);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (2, 1));
            errno::set(0);
            assert_eq!(read(b"X%d\0"), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (2, 2));

            let raw = [0, fmt.as_ptr() as u64, 0];
            errno::set(0);
            assert_eq!(swscanf_impl(raw.as_ptr()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (3, 2));
            runtime::_set_invalid_parameter_handler(0);
            errno::set(0);
            assert_eq!(swscanf_impl(raw.as_ptr()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((PROCESS_CALLS.get(), THREAD_CALLS.get()), (3, 2));
        }
    }
}
