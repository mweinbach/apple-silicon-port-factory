//! Win64 legacy CRT stream and error-message parameter validation.
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{dir,errno,file,process}.c and
//! dlls/msvcrt/tests/{dir,file}.c, with the VC120 secure CRT contracts.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Eric Pouech,
//! 2004 Juan Lang, 2007 Hans Leidekker and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::strings::{cstr_slice, read_wide_units_z};
use crate::ucrt::{env, errno, locale, stdio};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use stdio::FILE;

type Invalid = fn(&str);

// Pass the exporting CRT's handler explicitly. Installing a temporary TLS
// handler would also change the policy for reentrant guest calls.
fn system_invalid(_: &str) {
    unsafe { super::_invalid_parameter(null(), null(), null(), 0, 0) }
}

fn bad_arg(invalid: Invalid, what: &str) -> i32 {
    errno::set(errno::EINVAL);
    invalid(what);
    errno::EINVAL
}

// fopen_s and freopen_s leave the output alone on invalid parameters. A
// failed open after validation writes a null stream and returns its errno.
unsafe fn secure_open(
    out: *mut *mut FILE,
    valid: bool,
    invalid: Invalid,
    open: impl FnOnce() -> *mut FILE,
) -> i32 {
    if out.is_null() || !valid {
        return bad_arg(invalid, "secure stream open");
    }
    let stream = open();
    out.write_unaligned(stream);
    if stream.is_null() {
        errno::get()
    } else {
        0
    }
}

// Stream helpers validate and write atomically under the stdio lock. None
// indicates a foreign or stale FILE*. A real I/O failure retains its errno.
fn stream_result(result: Option<i32>, invalid: Invalid) -> i32 {
    result.unwrap_or_else(|| {
        bad_arg(invalid, "invalid stream");
        -1
    })
}

macro_rules! stream_exports {
    ($invalid:path) => {
        pub(crate) unsafe extern "win64" fn _commit(fd: i32) -> i32 {
            stdio::commit_impl(fd, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _setmode(fd: i32, mode: i32) -> i32 {
            // Wine tests/file.c, test_setmode. All Unicode translations
            // report _O_WTEXT as the previous mode on these CRTs.
            match stdio::setmode_impl(fd, mode, $invalid) {
                stdio::O_U8TEXT | stdio::O_U16TEXT => stdio::O_WTEXT,
                old => old,
            }
        }

        pub(crate) unsafe extern "win64" fn _sopen_s(
            fd: *mut i32,
            path: *const u8,
            flags: i32,
            share: i32,
            mode: i32,
        ) -> i32 {
            stdio::sopen_s_impl(fd, path, flags, share, mode, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wsopen_s(
            fd: *mut i32,
            path: *const u16,
            flags: i32,
            share: i32,
            mode: i32,
        ) -> i32 {
            stdio::wsopen_s_impl(fd, path, flags, share, mode, $invalid)
        }

        // Keep the shared exclusive-create check for "wx". Wine ignores
        // 'x' before VC140, which could truncate an existing file.
        pub(crate) unsafe extern "win64" fn _fsopen(
            path: *const u8,
            mode: *const u8,
            share: i32,
        ) -> *mut FILE {
            stdio::fsopen_impl(path, mode, share, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wfsopen(
            path: *const u16,
            mode: *const u16,
            share: i32,
        ) -> *mut FILE {
            stdio::wfsopen_impl(path, mode, share, $invalid)
        }

        pub(crate) unsafe extern "win64" fn fopen(path: *const u8, mode: *const u8) -> *mut FILE {
            _fsopen(path, mode, stdio::SH_DENYNO)
        }

        pub(crate) unsafe extern "win64" fn _wfopen(
            path: *const u16,
            mode: *const u16,
        ) -> *mut FILE {
            _wfsopen(path, mode, stdio::SH_DENYNO)
        }

        pub(crate) unsafe extern "win64" fn fopen_s(
            out: *mut *mut FILE,
            path: *const u8,
            mode: *const u8,
        ) -> i32 {
            secure_open(out, !path.is_null() && !mode.is_null(), $invalid, || {
                _fsopen(path, mode, stdio::SH_SECURE)
            })
        }

        pub(crate) unsafe extern "win64" fn _wfopen_s(
            out: *mut *mut FILE,
            path: *const u16,
            mode: *const u16,
        ) -> i32 {
            secure_open(out, !path.is_null() && !mode.is_null(), $invalid, || {
                _wfsopen(path, mode, stdio::SH_SECURE)
            })
        }

        pub(crate) unsafe extern "win64" fn freopen(
            path: *const u8,
            mode: *const u8,
            stream: *mut FILE,
        ) -> *mut FILE {
            stdio::freopen_impl(path, mode, stream, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wfreopen(
            path: *const u16,
            mode: *const u16,
            stream: *mut FILE,
        ) -> *mut FILE {
            stdio::wfreopen_impl(path, mode, stream, $invalid)
        }

        pub(crate) unsafe extern "win64" fn freopen_s(
            out: *mut *mut FILE,
            path: *const u8,
            mode: *const u8,
            stream: *mut FILE,
        ) -> i32 {
            let valid = !out.is_null()
                && !path.is_null()
                && !mode.is_null()
                && !stream.is_null()
                && path.read_unaligned() != 0;
            secure_open(out, valid, $invalid, || freopen(path, mode, stream))
        }

        pub(crate) unsafe extern "win64" fn _wfreopen_s(
            out: *mut *mut FILE,
            path: *const u16,
            mode: *const u16,
            stream: *mut FILE,
        ) -> i32 {
            let valid = !out.is_null()
                && !path.is_null()
                && !mode.is_null()
                && !stream.is_null()
                && path.read_unaligned() != 0;
            secure_open(out, valid, $invalid, || _wfreopen(path, mode, stream))
        }

        pub(crate) unsafe extern "win64" fn fclose(stream: *mut FILE) -> i32 {
            stdio::fclose_impl(stream, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _pclose(stream: *mut FILE) -> i32 {
            stdio::pclose_impl(stream, $invalid)
        }

        pub(crate) unsafe extern "win64" fn setvbuf(
            stream: *mut FILE,
            buffer: *mut u8,
            mode: i32,
            size: usize,
        ) -> i32 {
            stdio::setvbuf_impl(stream, buffer, mode, size, $invalid)
        }

        pub(crate) unsafe extern "win64" fn setbuf(stream: *mut FILE, buffer: *mut u8) {
            // _IONBF when no buffer was supplied, otherwise _IOFBF and BUFSIZ.
            let (mode, size) = if buffer.is_null() { (4, 0) } else { (0, 512) };
            setvbuf(stream, buffer, mode, size);
        }

        pub(crate) unsafe extern "win64" fn gets(buffer: *mut u8) -> *mut u8 {
            if buffer.is_null() {
                bad_arg($invalid, "gets");
                return null_mut();
            }
            stdio::gets_s_impl(buffer, usize::MAX, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _getws(buffer: *mut u16) -> *mut u16 {
            if buffer.is_null() {
                bad_arg($invalid, "_getws");
                return null_mut();
            }
            stdio::getws_s_impl(buffer, usize::MAX, $invalid)
        }

        pub(crate) unsafe extern "win64" fn puts(text: *const u8) -> i32 {
            if text.is_null() {
                bad_arg($invalid, "puts");
                return -1;
            }
            stdio::puts(text)
        }

        pub(crate) unsafe extern "win64" fn _putws(text: *const u16) -> i32 {
            if text.is_null() {
                bad_arg($invalid, "_putws");
                return stdio::WEOF as i32;
            }
            stdio::_putws(text)
        }

        pub(crate) unsafe extern "win64" fn fputc(c: i32, stream: *mut FILE) -> i32 {
            let byte = c as u8;
            let result = stdio::try_write_stream_bytes(stream.cast(), &[byte]);
            if stream_result(result, $invalid) == 1 {
                i32::from(byte)
            } else {
                -1
            }
        }

        pub(crate) unsafe extern "win64" fn fputwc(c: u16, stream: *mut FILE) -> u16 {
            let result = stdio::try_write_stream_wide_cp(stream.cast(), &[c], locale::mb_cp());
            if stream_result(result, $invalid) == 1 {
                c
            } else {
                stdio::WEOF as u16
            }
        }

        pub(crate) unsafe extern "win64" fn fputs(text: *const u8, stream: *mut FILE) -> i32 {
            if text.is_null() || stream.is_null() {
                bad_arg($invalid, "fputs");
                return -1;
            }
            let result = stdio::try_write_stream_bytes(stream.cast(), cstr_slice(text));
            if stream_result(result, $invalid) < 0 {
                -1
            } else {
                0
            }
        }

        pub(crate) unsafe extern "win64" fn fputws(text: *const u16, stream: *mut FILE) -> i32 {
            if text.is_null() || stream.is_null() {
                bad_arg($invalid, "fputws");
                return -1;
            }
            let units = read_wide_units_z(text, usize::MAX);
            let result = stdio::try_write_stream_wide_cp(stream.cast(), &units, locale::mb_cp());
            if stream_result(result, $invalid) < 0 {
                -1
            } else {
                0
            }
        }

        pub(crate) unsafe extern "win64" fn _wcserror_s(
            out: *mut u16,
            size: usize,
            error: i32,
        ) -> i32 {
            if out.is_null() || size == 0 {
                return bad_arg($invalid, "_wcserror_s");
            }
            errno::_wcserror_s(out, size, error)
        }

        pub(crate) use self::{fputc as putc, fputwc as putwc};
    };
}

stream_exports!(system_invalid);

pub(crate) unsafe extern "win64" fn fflush(stream: *mut FILE) -> i32 {
    stdio::legacy_fflush(stream)
}

// Wine dir.c and errno.c return EINVAL directly from the pre-80 split
// routines and strerror_s. VC120 dispatches a process handler for malformed
// pointer/size pairs. Both versions clear split outputs on a range error.
fn system_einval(_: &str) {
    errno::set(errno::EINVAL);
}

macro_rules! path_exports {
    ($invalid:path, $bad_split:path) => {
        pub(crate) unsafe extern "win64" fn _access(name: *const u8, mode: i32) -> i32 {
            env::access_impl(name, mode, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _access_s(name: *const u8, mode: i32) -> i32 {
            env::access_impl(name, mode, true, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _waccess(name: *const u16, mode: i32) -> i32 {
            env::waccess_impl(name, mode, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _waccess_s(name: *const u16, mode: i32) -> i32 {
            env::waccess_impl(name, mode, true, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _makepath_s(
            out: *mut u8,
            size: usize,
            drive: *const u8,
            dir: *const u8,
            name: *const u8,
            ext: *const u8,
        ) -> i32 {
            env::makepath_s_impl(out, size, drive, dir, name, ext, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wmakepath_s(
            out: *mut u16,
            size: usize,
            drive: *const u16,
            dir: *const u16,
            name: *const u16,
            ext: *const u16,
        ) -> i32 {
            env::wmakepath_s_impl(out, size, drive, dir, name, ext, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _makepath(
            out: *mut u8,
            drive: *const u8,
            dir: *const u8,
            name: *const u8,
            ext: *const u8,
        ) {
            _makepath_s(out, usize::MAX, drive, dir, name, ext);
        }

        pub(crate) unsafe extern "win64" fn _wmakepath(
            out: *mut u16,
            drive: *const u16,
            dir: *const u16,
            name: *const u16,
            ext: *const u16,
        ) {
            _wmakepath_s(out, usize::MAX, drive, dir, name, ext);
        }

        pub(crate) unsafe extern "win64" fn _searchenv_s(
            file: *const u8,
            key: *const u8,
            out: *mut u8,
            size: usize,
        ) -> i32 {
            env::searchenv_s_impl(file, key, out, size, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wsearchenv_s(
            file: *const u16,
            key: *const u16,
            out: *mut u16,
            size: usize,
        ) -> i32 {
            // A current-directory hit needs no lookup and leaves the legacy
            // wide environment lazy. _wgetenv materializes it on a miss.
            env::wsearchenv_s_impl(file, key, out, size, $invalid, || {
                crate::msvcrt::startup::wide_environment();
            })
        }

        pub(crate) unsafe extern "win64" fn _searchenv(
            file: *const u8,
            key: *const u8,
            out: *mut u8,
        ) {
            _searchenv_s(file, key, out, 260);
        }

        pub(crate) unsafe extern "win64" fn _wsearchenv(
            file: *const u16,
            key: *const u16,
            out: *mut u16,
        ) {
            _wsearchenv_s(file, key, out, 260);
        }

        pub(crate) unsafe extern "win64" fn _splitpath_s(
            path: *const u8,
            drive: *mut u8,
            drive_len: usize,
            dir: *mut u8,
            dir_len: usize,
            name: *mut u8,
            name_len: usize,
            ext: *mut u8,
            ext_len: usize,
        ) -> i32 {
            env::split_path_units(
                path,
                [
                    (drive, drive_len),
                    (dir, dir_len),
                    (name, name_len),
                    (ext, ext_len),
                ],
                $bad_split,
            )
        }

        pub(crate) unsafe extern "win64" fn _wsplitpath_s(
            path: *const u16,
            drive: *mut u16,
            drive_len: usize,
            dir: *mut u16,
            dir_len: usize,
            name: *mut u16,
            name_len: usize,
            ext: *mut u16,
            ext_len: usize,
        ) -> i32 {
            env::split_path_units(
                path,
                [
                    (drive, drive_len),
                    (dir, dir_len),
                    (name, name_len),
                    (ext, ext_len),
                ],
                $bad_split,
            )
        }
    };
}

path_exports!(system_invalid, system_einval);

pub(crate) unsafe extern "win64" fn strerror_s(out: *mut u8, size: usize, error: i32) -> i32 {
    errno::strerror_s_impl(out, size, error, system_einval)
}

pub(crate) unsafe extern "win64" fn __wcserror_s(
    out: *mut u16,
    size: usize,
    prefix: *const u16,
) -> i32 {
    errno::wcserror_s_impl(out, size, prefix, system_invalid)
}

pub(crate) mod vc120 {
    use super::*;
    use crate::msvcrt::compat::msvcr120_invalid_parameter as invalid;

    stream_exports!(invalid);
    path_exports!(invalid, invalid);
    pub(crate) use super::{fflush, fflush as _fflush_nolock};

    pub(crate) unsafe extern "win64" fn _splitpath(
        path: *const u8,
        drive: *mut u8,
        dir: *mut u8,
        name: *mut u8,
        ext: *mut u8,
    ) {
        if path.is_null() {
            bad_arg(invalid, "_splitpath");
            return;
        }
        env::_splitpath(path, drive, dir, name, ext)
    }

    pub(crate) unsafe extern "win64" fn _wsplitpath(
        path: *const u16,
        drive: *mut u16,
        dir: *mut u16,
        name: *mut u16,
        ext: *mut u16,
    ) {
        if path.is_null() {
            bad_arg(invalid, "_wsplitpath");
            return;
        }
        env::_wsplitpath(path, drive, dir, name, ext)
    }

    pub(crate) use self::{
        fclose as _fclose_nolock, fputc as _fputc_nolock, fputc as _putc_nolock,
        fputwc as _fputwc_nolock, fputwc as _putwc_nolock, fread_s as _fread_nolock_s,
    };

    pub(crate) unsafe extern "win64" fn fread_s(
        dest: *mut c_void,
        capacity: usize,
        size: usize,
        count: usize,
        stream: *mut FILE,
    ) -> usize {
        stdio::fread_s_impl(dest, capacity, size, count, stream, invalid)
    }

    pub(crate) unsafe extern "win64" fn gets_s(out: *mut u8, size: usize) -> *mut u8 {
        stdio::gets_s_impl(out, size, invalid)
    }

    pub(crate) unsafe extern "win64" fn _getws_s(out: *mut u16, size: usize) -> *mut u16 {
        stdio::getws_s_impl(out, size, invalid)
    }

    pub(crate) unsafe extern "win64" fn _umask_s(mask: i32, old: *mut i32) -> i32 {
        if old.is_null() || mask & !0x180 != 0 {
            return bad_arg(invalid, "_umask_s");
        }
        stdio::_umask_s(mask, old)
    }

    pub(crate) unsafe extern "win64" fn strerror_s(out: *mut u8, size: usize, error: i32) -> i32 {
        errno::strerror_s_impl(out, size, error, invalid)
    }

    pub(crate) unsafe extern "win64" fn _strerror_s(
        out: *mut u8,
        size: usize,
        prefix: *const u8,
    ) -> i32 {
        if out.is_null() || size == 0 {
            return bad_arg(invalid, "_strerror_s");
        }
        errno::_strerror_s(out, size, prefix)
    }

    // VC120's secure error routines truncate to fit, including a final
    // NUL. The optional prefix is limited to 94 characters. Read it before
    // writing anything so a caller can safely reuse the same buffer.
    pub(crate) unsafe extern "win64" fn __wcserror_s(
        out: *mut u16,
        size: usize,
        prefix: *const u16,
    ) -> i32 {
        errno::wcserror_s_modern(out, size, prefix, invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::runtime;
    use std::sync::atomic::{AtomicU32, Ordering};

    macro_rules! routes {
        ($dll:literal, $module:ident, $($name:ident),+ $(,)?) => {
            $(assert_eq!(
                crate::lookup($dll, stringify!($name)),
                Some($module::$name as *const ()),
                concat!($dll, "!", stringify!($name)),
            );)+
        };
    }

    #[test]
    fn exported_stream_and_error_functions_select_their_crt_policy() {
        macro_rules! common {
            ($dll:literal, $module:ident) => {
                routes!(
                    $dll,
                    $module,
                    __wcserror_s,
                    _wcserror_s,
                    strerror_s,
                    _setmode,
                    _commit,
                    fflush,
                    _sopen_s,
                    _wsopen_s,
                    _access,
                    _waccess,
                    _access_s,
                    _waccess_s,
                    _makepath,
                    _wmakepath,
                    _makepath_s,
                    _wmakepath_s,
                    _searchenv,
                    _wsearchenv,
                    _searchenv_s,
                    _wsearchenv_s,
                    _splitpath_s,
                    _wsplitpath_s,
                    fopen,
                    _wfopen,
                    _fsopen,
                    _wfsopen,
                    fopen_s,
                    _wfopen_s,
                    freopen,
                    _wfreopen,
                    freopen_s,
                    _wfreopen_s,
                    fclose,
                    _pclose,
                    setbuf,
                    setvbuf,
                    gets,
                    _getws,
                    puts,
                    _putws,
                    fputs,
                    fputws,
                    fputc,
                    fputwc,
                    putc,
                    putwc,
                );
            };
        }
        common!("msvcrt.dll", super);
        common!("msvcr120.dll", vc120);
        routes!(
            "msvcr120.dll",
            vc120,
            _strerror_s,
            _umask_s,
            _splitpath,
            _wsplitpath,
            _fflush_nolock,
            _fclose_nolock,
            _fread_nolock_s,
            fread_s,
            gets_s,
            _getws_s,
            _fputc_nolock,
            _fputwc_nolock,
            _putc_nolock,
            _putwc_nolock,
        );
        routes!(
            "crtdll.dll",
            super,
            _access,
            _makepath,
            _searchenv,
            _setmode,
            _commit,
            fflush,
            fopen,
            _fsopen,
            freopen,
            fclose,
            _pclose,
            setbuf,
            setvbuf,
            gets,
            puts,
            fputs,
            fputc,
            fputwc,
            putc,
        );
    }

    static PROCESS: AtomicU32 = AtomicU32::new(0);
    static THREAD: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn process_handler(
        expr: u64,
        func: u64,
        file: u64,
        line: u64,
        reserved: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let step = if expr | func | file | line | reserved == 0 {
            1
        } else {
            1000
        };
        PROCESS.fetch_add(step, Ordering::Relaxed);
        0
    }

    unsafe extern "win64" fn thread_handler(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        THREAD.fetch_add(1, Ordering::Relaxed);
        0
    }

    struct SavedHandlers {
        process: usize,
        thread: usize,
        error: i32,
    }

    impl SavedHandlers {
        unsafe fn install() -> Self {
            PROCESS.store(0, Ordering::Relaxed);
            THREAD.store(0, Ordering::Relaxed);
            Self {
                error: errno::get(),
                process: runtime::_set_invalid_parameter_handler(
                    process_handler as *const () as usize,
                ),
                thread: runtime::_set_thread_local_invalid_parameter_handler(
                    thread_handler as *const () as usize,
                ),
            }
        }
    }

    impl Drop for SavedHandlers {
        fn drop(&mut self) {
            unsafe {
                runtime::_set_thread_local_invalid_parameter_handler(self.thread);
                runtime::_set_invalid_parameter_handler(self.process);
            }
            errno::set(self.error);
        }
    }

    #[test]
    fn invalid_stream_parameters_ignore_ucrt_tls_and_keep_outputs_in_bounds() {
        macro_rules! reject {
            ($expr:expr, $value:expr, $error:expr) => {{
                let old = PROCESS.load(Ordering::Relaxed);
                errno::set(0);
                let value = $expr;
                assert_eq!(value, $value, stringify!($expr));
                assert_eq!(errno::get(), $error, stringify!($expr));
                assert_eq!(PROCESS.load(Ordering::Relaxed), old + 1, stringify!($expr));
                assert_eq!(THREAD.load(Ordering::Relaxed), 0, stringify!($expr));
            }};
        }
        unsafe {
            let _saved = SavedHandlers::install();
            let mut bytes = [0x5au8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut FILE>();
            let small = bytes.as_mut_ptr().add(1).cast::<u16>();
            let fd = bytes.as_mut_ptr().add(1).cast::<i32>();
            let text = b"x\0".as_ptr();
            let wide = [b'x' as u16, 0];
            let e = errno::EINVAL;
            reject!(fopen_s(out, null(), text), e, e);
            reject!(vc120::_wfopen_s(out, wide.as_ptr(), null()), e, e);
            reject!(freopen_s(out, text, text, null_mut()), e, e);
            reject!(vc120::_wfreopen_s(out, null(), null(), null_mut()), e, e);
            reject!(vc120::_umask_s(1, fd), e, e);
            assert_eq!(bytes, [0x5a; 10]);
            reject!(_sopen_s(fd, null(), 0, stdio::SH_DENYNO, 0), e, e);
            assert_eq!(fd.read_unaligned(), -1);
            fd.write_unaligned(31);
            reject!(
                vc120::_wsopen_s(fd, wide.as_ptr(), stdio::O_CREAT, stdio::SH_DENYNO, 1),
                e,
                e
            );
            assert_eq!(
                bytes,
                [0x5a, 255, 255, 255, 255, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a]
            );
            reject!(vc120::_setmode(-2, 0), -1, e);
            reject!(_setmode(-2, stdio::O_TEXT), -1, errno::EBADF);
            reject!(vc120::_commit(-2), -1, errno::EBADF);
            reject!(_access(null(), 0), -1, e);
            reject!(vc120::_waccess(wide.as_ptr(), 1), -1, e);
            reject!(vc120::_access_s(text, 8), e, e);
            reject!(_waccess_s(null(), 0), e, e);
            reject!(_searchenv_s(text, text, bytes.as_mut_ptr(), 0), e, e);
            reject!(vc120::_wsearchenv_s(null(), wide.as_ptr(), small, 1), e, e);
            reject!(
                _makepath_s(bytes.as_mut_ptr(), 0, null(), null(), text, null()),
                e,
                e
            );
            reject!(
                vc120::_wmakepath_s(null_mut(), 1, null(), null(), null(), null()),
                e,
                e
            );
            reject!(fclose(null_mut()), -1, e);
            reject!(vc120::_pclose(null_mut()), -1, e);
            reject!(vc120::_fclose_nolock(null_mut()), -1, e);
            reject!(vc120::setvbuf(null_mut(), null_mut(), 4, 0), -1, e);
            reject!(vc120::_putws(null()), 0xffff, e);
            reject!(puts(null()), -1, e);
            reject!(vc120::_putc_nolock(1, null_mut()), -1, e);
            reject!(fputwc(1, null_mut()), 0xffff, e);
            reject!(fputs(text, null_mut()), -1, e);
            reject!(vc120::fputws(wide.as_ptr(), null_mut()), -1, e);
            reject!(gets(null_mut()), null_mut(), e);
            reject!(vc120::_getws(null_mut()), null_mut(), e);
            reject!(vc120::gets_s(null_mut(), 1), null_mut(), errno::ERANGE);
            reject!(vc120::_getws_s(small, 0), null_mut(), errno::ERANGE);
            reject!(vc120::fread_s(small.cast(), 4, 1, 4, null_mut()), 0, e);
            assert_eq!(bytes, [0x5a, 0, 0, 0, 0, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a]);
            let before = PROCESS.load(Ordering::Relaxed);
            assert_eq!(strerror_s(null_mut(), 1, 0), e);
            assert_eq!(strerror_s(bytes.as_mut_ptr(), 0, 1), e);
            assert_eq!(PROCESS.load(Ordering::Relaxed), before);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
            reject!(vc120::strerror_s(null_mut(), 1, 0), e, e);
            reject!(vc120::_strerror_s(null_mut(), 1, null()), e, e);
            reject!(vc120::_wcserror_s(small, 0, 1), e, e);
            reject!(vc120::__wcserror_s(small, 0, null()), e, e);
            reject!(__wcserror_s(small, 1, null()), errno::ERANGE, errno::ERANGE);
            assert_eq!(bytes, [0x5a, 0, 0, 0, 0, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a]);
            runtime::_set_invalid_parameter_handler(0);
            assert_eq!(_wcserror_s(null_mut(), 1, 0), e);
            assert_eq!(fclose(null_mut()), -1);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn win64_wide_path_preserves_raw_units_and_validates_the_last_argument() {
        type Split = unsafe extern "win64" fn(
            *const u16,
            *mut u16,
            usize,
            *mut u16,
            usize,
            *mut u16,
            usize,
            *mut u16,
            usize,
        ) -> i32;
        unsafe {
            let _saved = SavedHandlers::install();
            let split: Split =
                std::mem::transmute(crate::lookup("msvcr120.dll", "_wsplitpath_s").unwrap());
            let mut bytes = [0x5au8; 20];
            let path = bytes.as_mut_ptr().add(1).cast::<u16>();
            let drive = [67u16, 0];
            let directory = [92u16, 100, 0];
            let name = [0xd800u16, 0];
            let ext = [120u16, 0];
            assert_eq!(
                _wmakepath_s(
                    path,
                    9,
                    drive.as_ptr(),
                    directory.as_ptr(),
                    name.as_ptr(),
                    ext.as_ptr()
                ),
                0
            );
            assert_eq!(
                read_wide_units_z(path, 9),
                [67, 58, 92, 100, 92, 0xd800, 46, 120]
            );
            let mut d = [0u16; 3];
            let mut dir = [0u16; 4];
            let mut stem = [0u16; 2];
            let mut extension = [0x5au8; 8];
            let suffix = extension.as_mut_ptr().add(1).cast::<u16>();
            let mut run = |size| {
                split(
                    path,
                    d.as_mut_ptr(),
                    3,
                    dir.as_mut_ptr(),
                    4,
                    stem.as_mut_ptr(),
                    2,
                    suffix,
                    size,
                )
            };
            assert_eq!(run(3), 0);
            assert_eq!(extension, [0x5a, 46, 0, 120, 0, 0, 0, 0x5a]);
            assert_eq!(run(2), errno::ERANGE);
            assert_eq!(extension, [0x5a, 0, 0, 120, 0, 0, 0, 0x5a]);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 0);
            assert_eq!(run(0), errno::EINVAL);
            assert_eq!((d[0], dir[0], stem[0]), (0, 0, 0));
            assert_eq!(PROCESS.load(Ordering::Relaxed), 1);
            assert_eq!(
                _wsplitpath_s(path, null_mut(), 0, null_mut(), 0, null_mut(), 0, suffix, 0),
                errno::EINVAL
            );
            assert_eq!(PROCESS.load(Ordering::Relaxed), 1);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
            assert_eq!((bytes[0], bytes[19]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn prefixed_errors_preserve_errno_with_overlapping_unaligned_output() {
        unsafe {
            let _saved = SavedHandlers::install();
            errno::set(errno::ENOENT);
            let mut bytes = [0x5au8; 12];
            let p = bytes.as_mut_ptr().add(1).cast::<u16>();
            p.write_unaligned(0x03a9);
            p.add(1).write_unaligned(0);
            let render: unsafe extern "win64" fn(*mut u16, usize, *const u16) -> i32 =
                std::mem::transmute(crate::lookup("msvcr120.dll", "__wcserror_s").unwrap());
            assert_eq!(render(p, 5, p), 0);
            assert_eq!(bytes, [0x5a, 0xa9, 3, 58, 0, 32, 0, 78, 0, 0, 0, 0x5a]);
            assert_eq!(render(p, 1, null()), 0);
            assert_eq!(p.read_unaligned(), 0);
            assert_eq!(errno::get(), errno::ENOENT);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 0);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn legacy_fflush_discards_read_ahead_after_descriptor_seek() {
        unsafe {
            let _saved = SavedHandlers::install();
            let stream = stdio::tmpfile();
            assert!(!stream.is_null());
            let fd = stdio::_fileno(stream);
            assert_eq!(fputs(b"abcd\0".as_ptr(), stream), 0);
            assert_eq!(fflush(stream), 0);
            assert_eq!(_commit(fd), 0);
            assert_eq!(stdio::fseek(stream, 0, 0), 0);
            assert_eq!(stdio::fgetc(stream), i32::from(b'a'));
            assert_eq!(stdio::_lseek(fd, 0, 0), 0);
            assert_eq!(vc120::_fflush_nolock(stream), 0);
            let first = stdio::fgetc(stream);
            assert_eq!(fclose(stream), 0);
            assert_eq!(first, i32::from(b'a'));
            assert_eq!(PROCESS.load(Ordering::Relaxed), 0);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn legacy_mode_and_stream_writes_roundtrip_mixed_bytes_and_utf16() {
        unsafe {
            let _saved = SavedHandlers::install();
            let stream = stdio::tmpfile();
            assert!(!stream.is_null());
            let fd = stdio::_fileno(stream);
            let setmode: unsafe extern "win64" fn(i32, i32) -> i32 =
                std::mem::transmute(crate::lookup("msvcrt.dll", "_setmode").unwrap());
            assert_eq!(setmode(fd, stdio::O_U16TEXT), stdio::O_BINARY);
            assert_eq!(vc120::_setmode(fd, stdio::O_U8TEXT), stdio::O_WTEXT);
            assert_eq!(setmode(fd, stdio::O_BINARY), stdio::O_WTEXT);
            assert_eq!(setvbuf(stream, null_mut(), 4, 0), 0);
            assert_eq!(putc(0x1f9, stream), 0xf9);
            assert_eq!(vc120::_fputwc_nolock(0xfe, stream), 0xfe);
            assert_eq!(vc120::fputs(b"A!\0".as_ptr(), stream), 0);
            let wide = [0x5au8, b'B', 0, 0, 0, 0x5a];
            assert_eq!(fputws(wide.as_ptr().add(1).cast(), stream), 0);
            assert_eq!(stdio::fseek(stream, 0, 0), 0);
            let mut data = [0x5au8; 9];
            let read: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                usize,
                usize,
                *mut FILE,
            ) -> usize = std::mem::transmute(crate::lookup("msvcr120.dll", "fread_s").unwrap());
            let count = read(data.as_mut_ptr().add(1).cast(), 7, 1, 7, stream);
            assert_eq!(vc120::_fclose_nolock(stream), 0);
            assert_eq!(count, 7);
            assert_eq!(data, [0x5a, 0xf9, 0xfe, 0, b'A', b'!', b'B', 0, 0x5a]);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 0);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
        }
    }
}
