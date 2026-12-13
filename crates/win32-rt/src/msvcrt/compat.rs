//! Shared Win64 entry points for the pre-UCRT runtime.
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{heap,locale,misc}.c and printf.h.
//! Copyright 2000 Jon Griffiths and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::string as nls;
use crate::types::err;
use crate::ucrt::{errno, printf, runtime};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

// Versions 80 through 120 honor the process handler with a fatal default.
// Per-thread handlers were introduced by UCRT (Wine dlls/msvcrt/errno.c).
pub(crate) fn msvcr120_invalid_parameter(name: &str) {
    runtime::dispatch_process_invalid_parameter(name, [0; 5]);
}

pub(crate) unsafe extern "win64" fn msvcr120_invalid_parameter_args(
    expr: *const u16,
    func: *const u16,
    file: *const u16,
    line: u32,
    reserved: usize,
) {
    runtime::dispatch_process_invalid_parameter(
        "_invalid_parameter",
        [
            expr as u64,
            func as u64,
            file as u64,
            u64::from(line),
            reserved as u64,
        ],
    );
}

pub(crate) unsafe extern "win64" fn msvcr120_invalid_parameter_noinfo() {
    msvcr120_invalid_parameter("_invalid_parameter_noinfo");
}

pub(crate) unsafe extern "win64" fn msvcr120_invalid_parameter_noinfo_noreturn() -> ! {
    msvcr120_invalid_parameter("_invalid_parameter_noinfo_noreturn");
    crate::process::exit_process(0xc000_0417)
}

pub(crate) unsafe extern "win64" fn signal(number: i32, handler: usize) -> usize {
    runtime::signal_impl(number, handler, true)
}

pub(crate) unsafe extern "win64" fn raise(number: i32) -> i32 {
    runtime::raise_impl(number, true)
}

// Wine 12.0-rc2 dlls/msvcrt/file.c MSVCRT__isatty tests only WX_TTY.
// Invalid descriptors read a __badioinfo with no TTY bit and do not
// dispatch an invalid-parameter handler or replace the thread's errno.
pub(crate) unsafe extern "win64" fn _isatty(fd: i32) -> i32 {
    crate::ucrt::stdio::try_isatty(fd).unwrap_or(0)
}

// The pre-UCRT DLLs share the same formatters here. UCRT receives this option
// from its caller instead, so its output must not change with this setting.
static OUTPUT_FORMAT: AtomicU32 = AtomicU32::new(0);
const TWO_DIGIT_EXPONENT: u32 = 1;

pub(crate) fn exponent_flags() -> u64 {
    if OUTPUT_FORMAT.load(Ordering::Acquire) == TWO_DIGIT_EXPONENT {
        0
    } else {
        printf::LEGACY_THREE_DIGIT_EXPONENTS
    }
}

pub(crate) unsafe extern "win64" fn _get_output_format() -> u32 {
    OUTPUT_FORMAT.load(Ordering::Acquire)
}

pub(crate) unsafe extern "win64" fn _set_output_format(mode: u32) -> u32 {
    if mode > TWO_DIGIT_EXPONENT {
        let old = _get_output_format();
        errno::set(errno::EINVAL);
        crate::msvcrt::_invalid_parameter(ptr::null(), ptr::null(), ptr::null(), 0, 0);
        return old;
    }
    OUTPUT_FORMAT.swap(mode, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn msvcr120_set_output_format(mode: u32) -> u32 {
    if mode > TWO_DIGIT_EXPONENT {
        let old = _get_output_format();
        errno::set(errno::EINVAL);
        msvcr120_invalid_parameter("_set_output_format");
        return old;
    }
    OUTPUT_FORMAT.swap(mode, Ordering::AcqRel)
}

// Visual Studio 2013 _setmaxstdio allows 20 through 2048 entries. The
// common FILE table admits a larger range for UCRT. A failed shrink across
// live streams is a normal failure, not an invalid-parameter event.
pub(crate) unsafe extern "win64" fn _setmaxstdio(limit: i32) -> i32 {
    if !(20..=2048).contains(&limit) {
        errno::set(errno::EINVAL);
        crate::msvcrt::_invalid_parameter(ptr::null(), ptr::null(), ptr::null(), 0, 0);
        return -1;
    }
    crate::ucrt::stdio::_setmaxstdio(limit)
}

pub(crate) unsafe extern "win64" fn msvcr120_setmaxstdio(limit: i32) -> i32 {
    if !(20..=2048).contains(&limit) {
        errno::set(errno::EINVAL);
        msvcr120_invalid_parameter("_setmaxstdio");
        return -1;
    }
    crate::ucrt::stdio::_setmaxstdio(limit)
}

// The small-block heap is disabled on Win64. _set_sbh_threshold rejects all
// sizes and _heapadd is specified to fail with ENOSYS on the Windows NT heap.
pub(crate) unsafe extern "win64" fn _get_sbh_threshold() -> usize {
    0
}

pub(crate) unsafe extern "win64" fn _heapadd(_mem: *mut c_void, _size: usize) -> i32 {
    errno::set(errno::ENOSYS);
    -1
}

// __crtGetStringTypeW has a leading reserved parameter absent from the
// kernel32 API. The Win64 output buffer is therefore a stack argument.
pub(crate) unsafe extern "win64" fn __crtGetStringTypeW(
    _reserved: u32,
    info: u32,
    src: *const u16,
    count: i32,
    out: *mut u16,
) -> i32 {
    nls::GetStringTypeW(info, src, count, out)
}

pub(crate) unsafe extern "win64" fn __crtLCMapStringW(
    lcid: u32,
    flags: u32,
    src: *const u16,
    src_len: i32,
    dst: *mut u16,
    dst_len: i32,
    _code_page: u32,
    _xflag: i32,
) -> i32 {
    nls::LCMapStringW(lcid, flags, src, src_len, dst, dst_len)
}

// The narrow CRT wrapper takes an explicit code page even when it differs
// from that of the locale. LCMapStringA would silently select the latter.
pub(crate) unsafe extern "win64" fn __crtLCMapStringA(
    lcid: u32,
    flags: u32,
    src: *const u8,
    src_len: i32,
    dst: *mut u8,
    dst_len: i32,
    code_page: u32,
    _xflag: i32,
) -> i32 {
    const MB_ERR_INVALID_CHARS: u32 = 0x8;
    const LCMAP_SORTKEY: u32 = 0x400;
    const LCMAP_HASH: u32 = 0x40000;
    if src.is_null() || src_len == 0 || dst_len < 0 || (dst_len > 0 && dst.is_null()) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let len = if src_len < 0 {
        crate::strings::strlen(src) + 1
    } else {
        src_len as usize
    };
    let bytes = std::slice::from_raw_parts(src, len);
    let input = match nls::mb_to_wide(code_page, MB_ERR_INVALID_CHARS, bytes) {
        Ok(input) => input,
        Err(error) => {
            crate::teb::set_last_error(error);
            return 0;
        }
    };
    let Ok(n) = i32::try_from(input.len()) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if flags & (LCMAP_SORTKEY | LCMAP_HASH) != 0 {
        // Binary results are already measured in bytes.
        return nls::LCMapStringW(lcid, flags, input.as_ptr(), n, dst.cast(), dst_len);
    }
    let need = nls::LCMapStringW(lcid, flags, input.as_ptr(), n, ptr::null_mut(), 0);
    if need <= 0 {
        return 0;
    }
    let mut output = Vec::new();
    if output.try_reserve_exact(need as usize).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    output.resize(need as usize, 0u16);
    let written = nls::LCMapStringW(lcid, flags, input.as_ptr(), n, output.as_mut_ptr(), need);
    if written <= 0 {
        return 0;
    }
    nls::WideCharToMultiByte(
        code_page,
        0,
        output.as_ptr(),
        written,
        dst,
        dst_len,
        ptr::null(),
        ptr::null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn compatibility_accessors_return_the_exported_win64_storage() {
        // The argv and environment accessors initialize data from ProcessConfig.
        // Isolate its OnceLock so other tests retain their own startup state.
        let thread = std::thread::current();
        let name = thread.name().unwrap();
        if !std::env::args_os().any(|a| a == name) {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("legacy accessor storage checked"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let exe = r"C:\probe.exe";
        crate::process::init(crate::process::ProcessConfig {
            exe_path: exe.into(),
            cmdline: exe.into(),
        });
        crate::process::replace_env(vec![("Example".into(), "value".into())]);
        unsafe {
            let previous = crate::ucrt::locale::_configthreadlocale(2);
            for name in [
                "__argc",
                "__argv",
                "__wargv",
                "__initenv",
                "__winitenv",
                "__mb_cur_max",
                "_acmdln",
                "_wcmdln",
                "_commode",
                "_daylight",
                "_dstbias",
                "_environ",
                "_wenviron",
                "_fmode",
                "_iob",
                "_mbctype",
                "_pctype",
                "_pgmptr",
                "_pwctype",
                "_timezone",
                "_tzname",
                "_wpgmptr",
            ] {
                let accessor = format!("__p_{name}");
                let f: unsafe extern "win64" fn() -> *const () = std::mem::transmute(
                    crate::lookup("msvcrt.dll", &accessor).unwrap_or_else(|| panic!("{accessor}")),
                );
                assert_eq!(Some(f()), crate::lookup("msvcrt.dll", name), "{accessor}");
            }
            crate::ucrt::locale::_configthreadlocale(previous);
        }
        println!("legacy accessor storage checked");
    }

    #[test]
    fn legacy_isatty_rejects_bad_descriptors_without_parameter_dispatch() {
        let saved = errno::get();
        for dll in ["crtdll.dll", "msvcrt.dll", "msvcr80.dll", "msvcr120.dll"] {
            let isatty: unsafe extern "win64" fn(i32) -> i32 =
                unsafe { std::mem::transmute(crate::lookup(dll, "_isatty").unwrap()) };
            for fd in [-2, -1, i32::MAX] {
                errno::set(17);
                assert_eq!(unsafe { isatty(fd) }, 0);
                assert_eq!(errno::get(), 17);
            }
        }
        errno::set(saved);
    }

    #[test]
    fn legacy_codepage_is_independent_of_lcid_and_invalid_utf8_fails() {
        unsafe {
            let saved = crate::teb::last_error();
            let lcid = 0x409;
            let uppercase = 0x200;
            let src = "é\0".as_bytes();
            let mut dst = [0xcc; 5];
            for dll in ["msvcrt.dll", "msvcr120.dll"] {
                assert_eq!(
                    crate::lookup(dll, "__crtLCMapStringA"),
                    Some(__crtLCMapStringA as *const ())
                );
            }
            assert_eq!(
                __crtLCMapStringA(
                    lcid,
                    uppercase,
                    src.as_ptr(),
                    -1,
                    ptr::null_mut(),
                    0,
                    65001,
                    0
                ),
                3
            );
            assert_eq!(
                __crtLCMapStringA(
                    lcid,
                    uppercase,
                    src.as_ptr(),
                    -1,
                    dst.as_mut_ptr(),
                    3,
                    65001,
                    0
                ),
                3
            );
            assert_eq!(dst, [0xc3, 0x89, 0, 0xcc, 0xcc]);
            // The same byte is invalid in strict UTF-8 and valid in CP1252.
            let cp1252 = [0xe9, 0];
            let out = dst.as_mut_ptr();
            assert_eq!(
                __crtLCMapStringA(lcid, uppercase, cp1252.as_ptr(), 1, out, 1, 65001, 0),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert_eq!(dst[0], 0xc3);
            assert_eq!(
                __crtLCMapStringA(lcid, uppercase, cp1252.as_ptr(), 1, out, 1, 1252, 0),
                1
            );
            assert_eq!(dst[0], 0xc9);
            assert_eq!(dst[1], 0x89);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn legacy_character_type_has_a_reserved_first_argument_and_unaligned_output() {
        unsafe {
            let mut source = [0x41u8; 6];
            let mut output = [0xaau8; 6];
            let src = source.as_mut_ptr().add(1).cast::<u16>();
            let out = output.as_mut_ptr().add(1).cast::<u16>();
            src.write_unaligned(b'A' as u16);
            src.add(1).write_unaligned(b'5' as u16);
            assert_eq!(__crtGetStringTypeW(0x409, 1, src, 2, out), 1);
            assert_eq!(out.read_unaligned(), nls::ctype1(b'A' as u16));
            assert_eq!(out.add(1).read_unaligned(), nls::ctype1(b'5' as u16));
            assert_eq!((output[0], output[5]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn legacy_exponent_mode_changes_actual_output_and_returns_previous_setting() {
        unsafe extern "win64" fn handled(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            0
        }
        unsafe {
            let saved = _set_output_format(0);
            let locale = std::ffi::CStr::from_ptr(
                crate::ucrt::locale::setlocale(4, std::ptr::null()).cast(),
            )
            .to_owned();
            crate::ucrt::locale::setlocale(4, b"C\0".as_ptr());
            let saved_errno = errno::get();
            let mut out = [0xccu8; 16];
            let va = [1.23f64.to_bits()];
            let format = b"%E\0";
            let print = |buf: &mut [u8]| {
                crate::msvcrt::_vsnprintf(
                    buf.as_mut_ptr(),
                    buf.len(),
                    format.as_ptr(),
                    va.as_ptr().cast(),
                )
            };
            assert_eq!(print(&mut out), 13);
            assert_eq!(
                crate::msvcrt::_vscprintf(format.as_ptr(), va.as_ptr().cast()),
                13
            );
            assert_eq!(&out[..14], b"1.230000E+000\0");
            assert_eq!(_set_output_format(1), 0);
            assert_eq!(print(&mut out), 12);
            assert_eq!(
                crate::msvcrt::_vscprintf(format.as_ptr(), va.as_ptr().cast()),
                12
            );
            assert_eq!(&out[..13], b"1.230000E+00\0");
            assert_eq!(_set_output_format(1), 1);
            let old = runtime::_set_invalid_parameter_handler(handled as *const () as usize);
            let prior = msvcr120_set_output_format(2);
            runtime::_set_invalid_parameter_handler(old);
            assert_eq!(
                (prior, _get_output_format(), errno::get()),
                (1, 1, errno::EINVAL)
            );
            _set_output_format(saved);
            crate::ucrt::locale::setlocale(4, locale.as_ptr().cast());
            errno::set(saved_errno);
        }
    }

    #[test]
    fn legacy_stdio_limit_rejects_out_of_range_values_without_changing_state() {
        unsafe extern "win64" fn handled(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        static CALLS: AtomicU32 = AtomicU32::new(0);
        unsafe {
            let saved_errno = errno::get();
            let saved = crate::ucrt::stdio::_getmaxstdio();
            CALLS.store(0, Ordering::Relaxed);
            let prior = runtime::_set_invalid_parameter_handler(handled as *const () as usize);
            let legacy = _setmaxstdio(19);
            let versioned = msvcr120_setmaxstdio(2049);
            runtime::_set_invalid_parameter_handler(prior);
            assert_eq!((legacy, versioned), (-1, -1));
            assert_eq!(CALLS.load(Ordering::Relaxed), 2);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(crate::ucrt::stdio::_getmaxstdio(), saved);
            assert_eq!(_setmaxstdio(2048), 2048);
            assert_eq!(crate::ucrt::stdio::_getmaxstdio(), 2048);
            assert_eq!(crate::ucrt::stdio::_setmaxstdio(saved), saved);
            errno::set(saved_errno);
        }
    }

    #[test]
    fn win64_small_block_heap_rejects_changes_and_heapadd_reports_enosys() {
        unsafe {
            let saved = errno::get();
            assert_eq!(crate::ucrt::heap::_set_sbh_threshold(128), 0);
            assert_eq!(_get_sbh_threshold(), 0);
            assert_eq!(_heapadd(ptr::null_mut(), 0), -1);
            assert_eq!(errno::get(), errno::ENOSYS);
            errno::set(saved);
        }
    }
}
