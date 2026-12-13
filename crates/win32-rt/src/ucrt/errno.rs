//! CRT errno (Windows numbering) and strerror.

use crate::msvcrt::ptd::PTD;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicI32, AtomicPtr};

pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const ESRCH: i32 = 3;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const ENXIO: i32 = 6;
pub const E2BIG: i32 = 7;
pub const ENOEXEC: i32 = 8;
pub const EBADF: i32 = 9;
pub const ECHILD: i32 = 10;
pub const EAGAIN: i32 = 11;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const EFAULT: i32 = 14;
pub const EBUSY: i32 = 16;
pub const EEXIST: i32 = 17;
pub const EXDEV: i32 = 18;
pub const ENODEV: i32 = 19;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const ENFILE: i32 = 23;
pub const EMFILE: i32 = 24;
pub const ENOTTY: i32 = 25;
pub const EFBIG: i32 = 27;
pub const ENOSPC: i32 = 28;
pub const ESPIPE: i32 = 29;
pub const EROFS: i32 = 30;
pub const EMLINK: i32 = 31;
pub const EPIPE: i32 = 32;
pub const EDOM: i32 = 33;
pub const ERANGE: i32 = 34;
pub const EDEADLK: i32 = 36;
pub const ENAMETOOLONG: i32 = 38;
pub const ENOLCK: i32 = 39;
pub const ENOSYS: i32 = 40;
pub const ENOTEMPTY: i32 = 41;
pub const EILSEQ: i32 = 42;
pub const STRUNCATE: i32 = 80;
pub const EOVERFLOW: i32 = 132;

pub fn set(e: i32) {
    PTD.with(|ptd| ptd.errno.set(e));
}
pub fn get() -> i32 {
    PTD.with(|ptd| ptd.errno.get())
}

/// Map a host (macOS) errno to the Windows CRT value.
pub fn from_host(e: i32) -> i32 {
    match e {
        libc::EPERM => EPERM,
        libc::ENOENT => ENOENT,
        libc::ESRCH => ESRCH,
        libc::EINTR => EINTR,
        libc::EIO => EIO,
        libc::ENXIO => ENXIO,
        libc::E2BIG => E2BIG,
        libc::ENOEXEC => ENOEXEC,
        libc::EBADF => EBADF,
        libc::ECHILD => ECHILD,
        libc::EAGAIN => EAGAIN,
        libc::ENOMEM => ENOMEM,
        libc::EACCES => EACCES,
        libc::EFAULT => EFAULT,
        libc::EBUSY => EBUSY,
        libc::EEXIST => EEXIST,
        libc::EXDEV => EXDEV,
        libc::ENODEV => ENODEV,
        libc::ENOTDIR => ENOTDIR,
        libc::EISDIR => EISDIR,
        libc::EINVAL => EINVAL,
        libc::ENFILE => ENFILE,
        libc::EMFILE => EMFILE,
        libc::ENOTTY => ENOTTY,
        libc::EFBIG => EFBIG,
        libc::ENOSPC => ENOSPC,
        libc::ESPIPE => ESPIPE,
        libc::EROFS => EROFS,
        libc::EMLINK => EMLINK,
        libc::EPIPE => EPIPE,
        libc::EDOM => EDOM,
        libc::ERANGE => ERANGE,
        libc::EDEADLK => EDEADLK,
        libc::ENAMETOOLONG => ENAMETOOLONG,
        libc::ENOLCK => ENOLCK,
        libc::ENOSYS => ENOSYS,
        libc::ENOTEMPTY => ENOTEMPTY,
        libc::EILSEQ => EILSEQ,
        _ => EINVAL,
    }
}

/// Set errno from the current host errno; returns the Windows value.
pub fn set_from_host() -> i32 {
    let e = from_host(crate::types::last_errno());
    set(e);
    e
}

pub unsafe extern "win64" fn _errno() -> *mut i32 {
    PTD.with(|ptd| ptd.errno.as_ptr())
}
pub unsafe extern "win64" fn __doserrno() -> *mut u32 {
    PTD.with(|ptd| ptd.doserrno.as_ptr())
}
pub unsafe extern "win64" fn _get_errno(out: *mut i32) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    out.write_unaligned(get());
    0
}
pub unsafe extern "win64" fn _set_errno(v: i32) -> i32 {
    set(v);
    0
}
pub unsafe extern "win64" fn _get_doserrno(out: *mut u32) -> i32 {
    if out.is_null() {
        return EINVAL;
    }
    out.write_unaligned(PTD.with(|ptd| ptd.doserrno.get()));
    0
}
pub unsafe extern "win64" fn _set_doserrno(v: u32) -> i32 {
    PTD.with(|ptd| ptd.doserrno.set(v));
    0
}

// Wine 12.0-rc2 dlls/msvcrt/errno.c, Copyright 2000 Jon Griffiths.
// LGPL-2.1-or-later. Legacy data imports and the two UCRT accessors share
// one address per object, including before the first CRT call. Keep guest
// char** storage and C strings writable, separate from Rust string literals.
struct ErrorBytes<const N: usize>(UnsafeCell<[u8; N]>);
unsafe impl<const N: usize> Sync for ErrorBytes<N> {}

macro_rules! error_messages {
    ($($text:literal),+ $(,)?) => {
        pub const MESSAGES: [&str; 44] = [$($text),+];
        static SYS_ERRLIST: [AtomicPtr<u8>; MESSAGES.len()] = [
            $({
                static MSG: ErrorBytes<{ $text.len() + 1 }> = ErrorBytes(UnsafeCell::new(
                    *concat!($text, "\0").as_bytes().first_chunk().unwrap(),
                ));
                AtomicPtr::new(MSG.0.get().cast())
            }),+
        ];
    };
}

error_messages! {
    "No error",
    "Operation not permitted",
    "No such file or directory",
    "No such process",
    "Interrupted function call",
    "Input/output error",
    "No such device or address",
    "Arg list too long",
    "Exec format error",
    "Bad file descriptor",
    "No child processes",
    "Resource temporarily unavailable",
    "Not enough space",
    "Permission denied",
    "Bad address",
    "Unknown error",
    "Device or resource busy",
    "File exists",
    "Improper link",
    "No such device",
    "Not a directory",
    "Is a directory",
    "Invalid argument",
    "Too many open files in system",
    "Too many open files",
    "Inappropriate I/O control operation",
    "Unknown error",
    "File too large",
    "No space left on device",
    "Invalid seek",
    "Read-only file system",
    "Too many links",
    "Broken pipe",
    "Domain error",
    "Result too large",
    "Unknown error",
    "Resource deadlock avoided",
    "Unknown error",
    "Filename too long",
    "No locks available",
    "Function not implemented",
    "Directory not empty",
    "Illegal byte sequence",
    "Unknown error", // __sys_nerr is the index of the catch-all entry.
}

static SYS_NERR: AtomicI32 = AtomicI32::new((MESSAGES.len() - 1) as i32);
pub(crate) const DATA_SYS_ERRLIST: crate::Ptr = crate::Ptr(SYS_ERRLIST.as_ptr().cast());
pub(crate) const DATA_SYS_NERR: crate::Ptr = crate::Ptr(SYS_NERR.as_ptr().cast());

pub fn message(e: i32) -> &'static str {
    if e >= 0 && (e as usize) < MESSAGES.len() {
        MESSAGES[e as usize]
    } else {
        "Unknown error"
    }
}

pub unsafe extern "win64" fn __sys_errlist() -> *const *const u8 {
    DATA_SYS_ERRLIST.0.cast()
}
pub unsafe extern "win64" fn __sys_nerr() -> *const i32 {
    DATA_SYS_NERR.0.cast()
}

// Wine 12.0-rc2 dlls/msvcrt/errno.c, Copyright 2000 Jon Griffiths.
// LGPL-2.1-or-later. The narrow and wide forms have independent TLS storage.
// Build into a temporary first: the caller may use the previous result as prefix.
thread_local! {
    static NARROW_MESSAGE: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static WIDE_MESSAGE: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub unsafe extern "win64" fn strerror(e: i32) -> *const u8 {
    NARROW_MESSAGE.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(message(e).as_bytes());
        buf.push(0);
        PTD.with(|ptd| ptd.strerror.set(buf.as_mut_ptr()));
        buf.as_ptr()
    })
}

pub unsafe extern "win64" fn strerror_s(buf: *mut u8, n: usize, e: i32) -> i32 {
    strerror_s_impl(buf, n, e, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn strerror_s_impl(buf: *mut u8, n: usize, e: i32, invalid: fn(&str)) -> i32 {
    if buf.is_null() || n == 0 {
        set(EINVAL);
        invalid("strerror_s: invalid buffer");
        return EINVAL;
    }
    crate::strings::write_ansi_trunc(message(e), buf, n);
    0
}

pub(super) fn error_line(mut text: Vec<u8>) -> Vec<u8> {
    if !text.is_empty() {
        text.extend_from_slice(b": ");
    }
    text.extend_from_slice(message(get()).as_bytes());
    text.push(b'\n');
    text
}

pub unsafe extern "win64" fn _strerror(prefix: *const u8) -> *mut u8 {
    let mut text = error_line(crate::strings::cstr_slice(prefix).to_vec());
    text.push(0);
    NARROW_MESSAGE.with(|cell| {
        let mut buf = cell.borrow_mut();
        *buf = text;
        PTD.with(|ptd| ptd.strerror.set(buf.as_mut_ptr()));
        buf.as_mut_ptr()
    })
}

// Microsoft Learn, _strerror_s and __wcserror_s. Use the current errno,
// allow a 94-character message and always reserve the terminating NUL.
const MAX_ERROR_PREFIX: usize = 94;

pub unsafe extern "win64" fn _strerror_s(buf: *mut u8, size: usize, prefix: *const u8) -> i32 {
    if buf.is_null() || size == 0 {
        set(EINVAL);
        super::runtime::invalid_parameter("_strerror_s: invalid buffer");
        return EINVAL;
    }
    let mut bytes = Vec::new();
    if !prefix.is_null() {
        for i in 0..MAX_ERROR_PREFIX {
            let ch = prefix.add(i).read_unaligned();
            if ch == 0 {
                break;
            }
            bytes.push(ch);
        }
    }
    let text = error_line(bytes);
    let len = text.len().min(size - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), buf, len);
    buf.add(len).write_unaligned(0);
    0
}

pub unsafe extern "win64" fn _wcserror(e: i32) -> *const u16 {
    WIDE_MESSAGE.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend(message(e).encode_utf16());
        buf.push(0);
        PTD.with(|ptd| ptd.wcserror.set(buf.as_mut_ptr()));
        buf.as_ptr()
    })
}

pub unsafe extern "win64" fn _wcserror_s(buf: *mut u16, n: usize, e: i32) -> i32 {
    if buf.is_null() || n == 0 {
        set(EINVAL);
        super::runtime::invalid_parameter("_wcserror_s: invalid buffer");
        return EINVAL;
    }
    let mut len = 0;
    for unit in message(e).encode_utf16().take(n - 1) {
        buf.add(len).write_unaligned(unit);
        len += 1;
    }
    buf.add(len).write_unaligned(0);
    0
}

unsafe fn prefixed_error(prefix: *const u16, maximum: usize) -> Vec<u16> {
    let mut text = crate::strings::read_wide_units_z(prefix, maximum);
    if !text.is_empty() {
        text.extend_from_slice(&[b':' as u16, b' ' as u16]);
    }
    text.extend(message(get()).encode_utf16());
    text.extend_from_slice(&[b'\n' as u16, 0]);
    text
}

pub unsafe extern "win64" fn __wcserror(prefix: *const u16) -> *mut u16 {
    let text = prefixed_error(prefix, usize::MAX);
    WIDE_MESSAGE.with(|cell| {
        let mut buf = cell.borrow_mut();
        *buf = text;
        PTD.with(|ptd| ptd.wcserror.set(buf.as_mut_ptr()));
        buf.as_mut_ptr()
    })
}

pub unsafe extern "win64" fn __wcserror_s(out: *mut u16, count: usize, prefix: *const u16) -> i32 {
    wcserror_s_modern(out, count, prefix, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn wcserror_s_modern(
    out: *mut u16,
    count: usize,
    prefix: *const u16,
    invalid: fn(&str),
) -> i32 {
    if out.is_null() || count == 0 {
        set(EINVAL);
        invalid("__wcserror_s: invalid buffer");
        return EINVAL;
    }
    // Copy the prefix before writing, including when it aliases output.
    let text = prefixed_error(prefix, MAX_ERROR_PREFIX);
    let units = (text.len() - 1).min(count - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), out.cast::<u8>(), units * 2);
    out.add(units).write_unaligned(0);
    0
}

// Older msvcrt follows Wine's ERANGE path instead of truncating.
pub(crate) unsafe fn wcserror_s_impl(
    out: *mut u16,
    count: usize,
    prefix: *const u16,
    invalid: fn(&str),
) -> i32 {
    if out.is_null() {
        set(EINVAL);
        invalid("__wcserror_s: null output");
        return EINVAL;
    }
    let text = prefixed_error(prefix, count);
    if text.len() > count {
        set(ERANGE);
        invalid("__wcserror_s: output too small");
        return ERANGE;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), out.cast::<u8>(), text.len() * 2);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_error_data_and_accessors_share_every_slot() {
        unsafe {
            assert_eq!(message(EBUSY), "Device or resource busy");
            assert_eq!(DATA_SYS_NERR.0.cast::<i32>(), __sys_nerr());
            assert_eq!(DATA_SYS_ERRLIST.0.cast::<*const u8>(), __sys_errlist());
            assert_eq!(__sys_nerr().read_unaligned() as usize, MESSAGES.len() - 1);
            for (i, expected) in MESSAGES.iter().enumerate() {
                let text = __sys_errlist().add(i).read_unaligned();
                assert_eq!(crate::strings::cstr_slice(text), expected.as_bytes());
            }
        }
    }

    #[test]
    fn secure_prefixed_message_uses_errno_and_truncates_with_nul() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
        unsafe {
            let render: unsafe extern "win64" fn(*mut u8, usize, *const u8) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_strerror_s").unwrap());
            let mut bytes = [0xccu8; 128];
            let buf = bytes.as_mut_ptr().add(1);
            set(ENOENT);
            let expected = b"\xff: No such file or directory\n\0";
            assert_eq!(render(buf, expected.len(), b"\xff\0".as_ptr()), 0);
            assert_eq!(&bytes[1..1 + expected.len()], expected);
            assert_eq!((bytes[0], bytes[1 + expected.len()]), (0xcc, 0xcc));
            assert_eq!(render(buf, 6, std::ptr::null()), 0);
            assert_eq!(&bytes[1..7], b"No su\0");
            assert_eq!(render(buf, 1, std::ptr::null()), 0);
            assert_eq!(bytes[1], 0);
            assert_eq!(get(), ENOENT);
            let mut long = [b'x'; 101];
            long[100] = 0;
            set(EIO);
            assert_eq!(render(buf, 126, long.as_ptr()), 0);
            assert_eq!(&bytes[1..95], &long[..94]);
            assert_eq!(crate::strings::cstr_slice(buf.add(94)), b": Input/output error\n");
            let old = set_handler(ignore as *const () as usize);
            let zero = render(buf, 0, std::ptr::null());
            let null = render(std::ptr::null_mut(), 1, std::ptr::null());
            set_handler(old);
            assert_eq!((zero, null, get(), bytes[1]), (EINVAL, EINVAL, EINVAL, b'x'));
        }
    }

    #[test]
    fn modern_secure_errors_bound_prefixes_and_terminate_in_utf16_units() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
        unsafe {
            let saved = get();
            let mut raw = [0xccu8; 258];
            let dst = raw.as_mut_ptr().add(1).cast::<u16>();
            let mut long = [0x03a9u16; 4097];
            long[4096] = 0;
            set(EIO);
            assert_eq!(__wcserror_s(dst, 128, long.as_ptr()), 0);
            let expected = format!("{}: Input/output error\n", "Ω".repeat(94));
            assert_eq!(crate::strings::from_wide(dst), expected);
            assert_eq!((raw[0], raw[257]), (0xcc, 0xcc));
            assert_eq!(get(), EIO);

            // Counts are WCHAR units. A short output can end after the
            // high surrogate. Never consume the caller's extra slot.
            let pair = [0xd83du16, 0xde00, 0];
            raw.fill(0xcc);
            assert_eq!(__wcserror_s(dst, 2, pair.as_ptr()), 0);
            assert_eq!(&raw[..6], &[0xcc, 0x3d, 0xd8, 0, 0, 0xcc]);
            dst.cast::<[u16; 3]>().write_unaligned(pair);
            assert_eq!(__wcserror_s(dst, 128, dst), 0);
            assert_eq!(crate::strings::from_wide(dst), "😀: Input/output error\n");
            assert_eq!(__wcserror_s(dst, 1, std::ptr::null()), 0);
            assert_eq!(dst.read_unaligned(), 0);
            let before = raw;
            let old = set_handler(ignore as *const () as usize);
            let zero = __wcserror_s(dst, 0, std::ptr::null());
            let null = __wcserror_s(std::ptr::null_mut(), 1, std::ptr::null());
            let narrow = strerror_s(raw.as_mut_ptr(), 0, EIO);
            let narrow_null = strerror_s(std::ptr::null_mut(), 2, EIO);
            set_handler(old);
            assert_eq!([zero, null, narrow, narrow_null, get()], [EINVAL; 5]);
            assert_eq!(raw, before);
            set(saved);
        }
    }

    #[test]
    fn prefixed_wide_errors_report_through_the_calling_crt() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn report(_: &str) {
            assert!(matches!(get(), EINVAL | ERANGE));
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            let saved = get();
            CALLS.store(0, Ordering::Relaxed);
            let mut bytes = [0xa5u8; 5];
            let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(wcserror_s_impl(std::ptr::null_mut(), 5, std::ptr::null(), report), EINVAL);
            assert_eq!(wcserror_s_impl(dst, 2, std::ptr::null(), report), ERANGE);
            assert_eq!(wcserror_s_modern(dst, 0, std::ptr::null(), report), EINVAL);
            assert_eq!(strerror_s_impl(std::ptr::null_mut(), 1, EIO, report), EINVAL);
            assert_eq!(CALLS.load(Ordering::Relaxed), 4);
            assert_eq!(bytes, [0xa5; 5]);
            set(saved);
        }
    }

    #[test]
    fn error_prefix_preserves_odd_pointers_and_current_errno() {
        unsafe {
            set(ENOENT);
            let mut bytes = [0xa5u8; 80];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(_get_errno(out.cast()), 0);
            assert_eq!(out.cast::<i32>().read_unaligned(), ENOENT);
            let prefix = [0xff, 0];
            let text = crate::strings::cstr_slice(_strerror(prefix.as_ptr()));
            assert_eq!(text, b"\xff: No such file or directory\n");
            let w = crate::strings::to_wide_z("dir");
            let expected = "dir: No such file or directory\n";
            assert_eq!(__wcserror_s(out.cast(), expected.len() + 1, w.as_ptr()), 0);
            assert_eq!(crate::strings::from_wide(out.cast()), expected);
            assert_eq!(
                (bytes[0], bytes[1 + (expected.len() + 1) * 2]),
                (0xa5, 0xa5)
            );
            assert_eq!(get(), ENOENT);
            let wide = __wcserror(std::ptr::null());
            assert_eq!(
                crate::strings::from_wide(wide),
                "No such file or directory\n"
            );
            let last = *__sys_nerr() as usize;
            assert_eq!(
                crate::strings::from_ansi(*__sys_errlist().add(last)),
                "Unknown error"
            );
        }
    }
}
