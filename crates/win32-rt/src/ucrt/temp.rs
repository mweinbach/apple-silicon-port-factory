//! Temporary filenames and cleanup adapted from Wine 12.0-rc2
//! dlls/msvcrt/{file,errno}.c and dlls/{msvcrt,ucrtbase}/tests/file.c.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Eric Pouech,
//! 2004 Juan Lang, 2002 Bill Currie, 2005 Paul Rupe,
//! 2024 Eric Pouech for CodeWeavers and the Wine project contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::errno::{self, EEXIST, EINVAL, ENOENT, ERANGE};
use super::{heap, runtime, stdio};
use crate::kernel32::file;
use crate::strings::{from_ansi_opt, from_wide_opt, to_wide_z};
use crate::types::err;
use std::cell::UnsafeCell;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::thread::LocalKey;

const L_TMPNAM: usize = 260;
// Pre-UCRT callers of tmpnam may supply only sizeof(_P_tmpdir) + 12
// characters. Their three-digit base-32 suffix fits that ABI.
const LEGACY_L_TMPNAM: usize = 14;
const LEGACY_TMP_MAX: u32 = 0x7fff;
const TMP_MAX_S: u32 = 0x7fff_ffff;

trait Unit: Copy + Eq + From<u8> + 'static {
    const WIDE: bool;
    fn encode(s: &str) -> Vec<Self>;
    unsafe fn attributes(path: *const Self) -> u32;
}

impl Unit for u8 {
    const WIDE: bool = false;
    fn encode(s: &str) -> Vec<Self> {
        s.as_bytes().to_vec()
    }
    unsafe fn attributes(path: *const Self) -> u32 {
        file::GetFileAttributesA(path)
    }
}

impl Unit for u16 {
    const WIDE: bool = true;
    fn encode(s: &str) -> Vec<Self> {
        s.encode_utf16().collect()
    }
    unsafe fn attributes(path: *const Self) -> u32 {
        file::GetFileAttributesW(path)
    }
}

// Release invalid-parameter callbacks take five zero arguments. Only UCRT
// consults the per-thread handler. The legacy process defaults also differ.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Validation {
    Plain,
    Ucrt,
    Msvcrt,
    Msvcr120,
}

impl Validation {
    unsafe fn reject(self, reason: &str) -> i32 {
        if self != Self::Plain {
            errno::set(EINVAL);
        }
        match self {
            Self::Plain => {}
            Self::Ucrt => runtime::invalid_parameter(reason),
            Self::Msvcrt => {
                crate::msvcrt::_invalid_parameter(ptr::null(), ptr::null(), ptr::null(), 0, 0)
            }
            Self::Msvcr120 => crate::msvcrt::compat::msvcr120_invalid_parameter(reason),
        }
        EINVAL
    }
}

// The six trailing Xs are replaced in place. Preserve the caller's prefix
// verbatim, including extra Xs and multibyte characters.
unsafe fn make_temp<T: Unit>(pattern: *mut T, size: usize, validation: Validation) -> i32 {
    let cap = size.min(isize::MAX as usize / size_of::<T>());
    let mut len = 0;
    if !pattern.is_null() {
        while len < cap && pattern.add(len).read_unaligned() != T::from(0) {
            len += 1;
        }
    }
    if len == cap || len < 6 {
        if validation != Validation::Plain && cap != 0 && !pattern.is_null() {
            pattern.write_unaligned(T::from(0));
        }
        return validation.reject("_mktemp_s: missing or unterminated template");
    }
    let tail = pattern.add(len - 6);
    if (0..6).any(|i| tail.add(i).read_unaligned() != T::from(b'X')) {
        return validation.reject("_mktemp_s: invalid template suffix");
    }

    let mut pid = std::process::id();
    for i in (1..6).rev() {
        tail.add(i)
            .write_unaligned(T::from(b'0' + (pid % 10) as u8));
        pid /= 10;
    }
    for letter in b'a'..=b'z' {
        tail.write_unaligned(T::from(letter));
        // _mktemp accepts a nonexistent parent directory too.
        if T::attributes(pattern) == file::INVALID_FILE_ATTRIBUTES {
            return 0;
        }
    }
    pattern.write_unaligned(T::from(0));
    errno::set(EEXIST);
    EEXIST
}

pub unsafe extern "win64" fn _mktemp(pattern: *mut u8) -> *mut u8 {
    if make_temp(pattern, usize::MAX, Validation::Plain) == 0 {
        pattern
    } else {
        ptr::null_mut()
    }
}

pub unsafe extern "win64" fn _mktemp_s(pattern: *mut u8, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Ucrt)
}

pub unsafe extern "win64" fn _wmktemp(pattern: *mut u16) -> *mut u16 {
    if make_temp(pattern, usize::MAX, Validation::Plain) == 0 {
        pattern
    } else {
        ptr::null_mut()
    }
}

pub unsafe extern "win64" fn _wmktemp_s(pattern: *mut u16, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Ucrt)
}

fn push_number<T: Unit>(name: &mut Vec<T>, value: u32, radix: u32) {
    if value >= radix {
        push_number(name, value / radix, radix);
    }
    name.push(T::from(
        b"0123456789abcdefghijklmnopqrstuvwxyz"[(value % radix) as usize],
    ));
}

// Probe the guest filesystem without creating a file. Only an absent leaf
// constitutes an available name. A missing directory or a denied lookup must
// not keep consuming the sequence in a retry loop.
unsafe fn unused_name<T: Unit>(
    mut name: Vec<T>,
    counter: &AtomicU32,
    limit: u32,
    radix: u32,
    capacity: usize,
) -> Result<Vec<T>, i32> {
    let stem = name.len();
    if stem > capacity {
        return Err(ERANGE);
    }
    loop {
        let n = counter
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < limit).then(|| n + 1)
            })
            .map_err(|_| EEXIST)?;
        name.truncate(stem);
        // The first legacy name ends in a bare dot.
        if n != 0 || radix != 32 {
            push_number(&mut name, n, radix);
        }
        name.push(T::from(0));
        if name.len() > capacity {
            return Err(ERANGE);
        }
        if T::attributes(name.as_ptr()) != file::INVALID_FILE_ATTRIBUTES {
            continue;
        }
        let error = crate::teb::last_error();
        if error == err::ERROR_FILE_NOT_FOUND {
            return Ok(name);
        }
        errno::_set_doserrno(error);
        return Err(match error {
            err::ERROR_PATH_NOT_FOUND => ENOENT,
            err::ERROR_ACCESS_DENIED | err::ERROR_SHARING_VIOLATION => errno::EACCES,
            _ => EINVAL,
        });
    }
}

// UCRT caches the directory on first use. Each of the four functions has
// its own counter. MSVCRT uses the drive root and base 32 instead.
struct TmpNames {
    legacy: bool,
    directory: OnceLock<String>,
    counters: [AtomicU32; 4],
}

impl TmpNames {
    const fn new(legacy: bool) -> Self {
        Self {
            legacy,
            directory: OnceLock::new(),
            counters: [const { AtomicU32::new(0) }; 4],
        }
    }

    unsafe fn write<T: Unit>(&self, buf: *mut T, capacity: usize, validation: Validation) -> i32 {
        if buf.is_null() {
            return validation.reject("tmpnam_s: null output");
        }
        let secure = validation != Validation::Plain;
        let index = 2 * usize::from(T::WIDE) + usize::from(secure);
        let radix = if self.legacy { 32 } else { 36 };
        let mut name = if self.legacy {
            T::encode("\\s")
        } else {
            let dir = self.directory.get_or_init(|| {
                let dir = file::temp_dir();
                if dir.is_empty() || dir.encode_utf16().count() >= L_TMPNAM {
                    "\\".to_owned()
                } else {
                    dir
                }
            });
            let mut name = T::encode(dir);
            name.push(T::from(b"suvx"[index]));
            name
        };
        push_number(&mut name, std::process::id(), radix);
        name.push(T::from(b'.'));
        let limit = if self.legacy && !secure {
            LEGACY_TMP_MAX
        } else {
            TMP_MAX_S
        };
        match unused_name(name, &self.counters[index], limit, radix, capacity) {
            Ok(name) => {
                ptr::copy_nonoverlapping(
                    name.as_ptr().cast::<u8>(),
                    buf.cast(),
                    size_of_val(&name[..]),
                );
                0
            }
            Err(error) => {
                if capacity != 0 {
                    buf.write_unaligned(T::from(0));
                }
                errno::set(error);
                error
            }
        }
    }

    unsafe fn get<T: Unit>(
        &self,
        buf: *mut T,
        tls: &'static LocalKey<UnsafeCell<[T; L_TMPNAM]>>,
    ) -> *mut T {
        let dst = if buf.is_null() {
            tls.with(|cell| cell.get().cast())
        } else {
            buf
        };
        let capacity = if self.legacy {
            LEGACY_L_TMPNAM
        } else {
            L_TMPNAM
        };
        if self.write(dst, capacity, Validation::Plain) == 0 {
            dst
        } else {
            ptr::null_mut()
        }
    }
}

static UCRT: TmpNames = TmpNames::new(false);
static LEGACY: TmpNames = TmpNames::new(true);
thread_local! {
    static NARROW: UnsafeCell<[u8; L_TMPNAM]> = const { UnsafeCell::new([0; L_TMPNAM]) };
    static WIDE: UnsafeCell<[u16; L_TMPNAM]> = const { UnsafeCell::new([0; L_TMPNAM]) };
    static LEGACY_NARROW: UnsafeCell<[u8; L_TMPNAM]> = const { UnsafeCell::new([0; L_TMPNAM]) };
    static LEGACY_WIDE: UnsafeCell<[u16; L_TMPNAM]> = const { UnsafeCell::new([0; L_TMPNAM]) };
}

pub unsafe extern "win64" fn tmpnam(buf: *mut u8) -> *mut u8 {
    UCRT.get(buf, &NARROW)
}

pub unsafe extern "win64" fn tmpnam_s(buf: *mut u8, size: usize) -> i32 {
    UCRT.write(buf, size, Validation::Ucrt)
}

pub unsafe extern "win64" fn _wtmpnam(buf: *mut u16) -> *mut u16 {
    UCRT.get(buf, &WIDE)
}

pub unsafe extern "win64" fn _wtmpnam_s(buf: *mut u16, size: usize) -> i32 {
    UCRT.write(buf, size, Validation::Ucrt)
}

pub(crate) unsafe extern "win64" fn legacy_tmpnam(buf: *mut u8) -> *mut u8 {
    let out = LEGACY.get(buf, &LEGACY_NARROW);
    if buf.is_null() && !out.is_null() {
        crate::msvcrt::ptd::PTD.with(|ptd| ptd.tmpnam.set(out));
    }
    out
}

pub(crate) unsafe extern "win64" fn legacy_tmpnam_s(buf: *mut u8, size: usize) -> i32 {
    LEGACY.write(buf, size, Validation::Msvcrt)
}

pub(crate) unsafe extern "win64" fn legacy_wtmpnam(buf: *mut u16) -> *mut u16 {
    let out = LEGACY.get(buf, &LEGACY_WIDE);
    if buf.is_null() && !out.is_null() {
        crate::msvcrt::ptd::PTD.with(|ptd| ptd.wtmpnam.set(out));
    }
    out
}

pub(crate) unsafe extern "win64" fn legacy_wtmpnam_s(buf: *mut u16, size: usize) -> i32 {
    LEGACY.write(buf, size, Validation::Msvcrt)
}

pub(crate) unsafe extern "win64" fn legacy_mktemp_s(pattern: *mut u8, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Msvcrt)
}

pub(crate) unsafe extern "win64" fn legacy_wmktemp_s(pattern: *mut u16, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Msvcrt)
}

pub(crate) unsafe extern "win64" fn m120_mktemp_s(pattern: *mut u8, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Msvcr120)
}

pub(crate) unsafe extern "win64" fn m120_wmktemp_s(pattern: *mut u16, size: usize) -> i32 {
    make_temp(pattern, size, Validation::Msvcr120)
}

pub(crate) unsafe extern "win64" fn m120_tmpnam_s(buf: *mut u8, size: usize) -> i32 {
    LEGACY.write(buf, size, Validation::Msvcr120)
}

pub(crate) unsafe extern "win64" fn m120_wtmpnam_s(buf: *mut u16, size: usize) -> i32 {
    LEGACY.write(buf, size, Validation::Msvcr120)
}

pub(crate) unsafe extern "win64" fn legacy_tmpfile_s(out: *mut *mut stdio::FILE) -> i32 {
    if out.is_null() {
        return Validation::Msvcrt.reject("tmpfile_s: null output");
    }
    stdio::tmpfile_s(out)
}

pub(crate) unsafe extern "win64" fn m120_tmpfile_s(out: *mut *mut stdio::FILE) -> i32 {
    if out.is_null() {
        return Validation::Msvcr120.reject("tmpfile_s: null output");
    }
    stdio::tmpfile_s(out)
}

// _tempnam re-reads the CRT's TMP on every call and returns a malloc-owned
// string. Win32-only environment changes do not change _wgetenv.
// Preserve the full prefix tested in dlls/ucrtbase/tests/file.c.
unsafe fn tempnam<T: Unit>(dir: Option<String>, prefix: Option<String>) -> *mut T {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let tmp = runtime::getenv_string("TMP").filter(|s| !s.is_empty());
    // Microsoft Learn _tempnam specifies failure when both explicit
    // directories are invalid. A missing argument permits the default.
    let default = (tmp.is_none() || dir.is_none()).then(|| ".".to_owned());
    let mut dirs = tmp.into_iter().chain(dir).chain(default);
    let Some(mut parent) = dirs.find(|p| {
        if p.is_empty() {
            return false;
        }
        let attrs = file::GetFileAttributesW(to_wide_z(p).as_ptr());
        attrs != file::INVALID_FILE_ATTRIBUTES && attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0
    }) else {
        errno::set(ENOENT);
        return ptr::null_mut();
    };
    if !parent.ends_with(['\\', '/']) {
        parent.push('\\');
    }
    if let Some(prefix) = prefix {
        parent.push_str(&prefix);
    }
    let name = match unused_name(T::encode(&parent), &NEXT, TMP_MAX_S, 10, L_TMPNAM) {
        Ok(name) => name,
        Err(error) => {
            errno::set(error);
            return ptr::null_mut();
        }
    };
    let size = size_of_val(&name[..]);
    let out = heap::malloc(size);
    if !out.is_null() {
        ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), out.cast(), size);
    }
    out.cast()
}

pub unsafe extern "win64" fn _tempnam(dir: *const u8, prefix: *const u8) -> *mut u8 {
    tempnam(from_ansi_opt(dir), from_ansi_opt(prefix))
}

pub unsafe extern "win64" fn _wtempnam(dir: *const u16, prefix: *const u16) -> *mut u16 {
    tempnam(from_wide_opt(dir), from_wide_opt(prefix))
}

pub unsafe extern "win64" fn _rmtmp() -> i32 {
    stdio::close_owned_streams(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::tests::{scoped_mount_for_test, ScopedMountGuard};
    use crate::strings::{from_ansi, from_wide};
    use std::fs;

    const DIR: &str = r"T:\crt-temp-test";

    #[repr(align(2))]
    struct OddWide([u8; 2 * L_TMPNAM + 2]);

    impl OddWide {
        fn ptr(&mut self) -> *mut u16 {
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }
    }

    struct TempDir {
        _mount: ScopedMountGuard,
        host: std::path::PathBuf,
        old_process_tmp: Option<String>,
        old_crt_tmp: Option<String>,
    }

    impl TempDir {
        fn new() -> Self {
            let leaf = format!("crt-temp-{}-{}", std::process::id(), unsafe {
                libc::arc4random()
            });
            let host = std::env::temp_dir().join(leaf);
            fs::create_dir(&host).unwrap();
            let old_process_tmp = crate::process::get_env("TMP");
            let old_crt_tmp = runtime::getenv_string("TMP");
            let mount = scoped_mount_for_test(DIR, &host);
            runtime::update_env("TMP", Some(DIR));
            Self {
                _mount: mount,
                host,
                old_process_tmp,
                old_crt_tmp,
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // The CRT update also publishes to Win32. Restore Win32 last.
            runtime::update_env("TMP", self.old_crt_tmp.as_deref());
            crate::process::set_env("TMP", self.old_process_tmp.as_deref());
            let _ = fs::remove_dir_all(&self.host);
        }
    }

    #[test]
    fn mktemp_probes_guest_collisions_and_keeps_extra_xs() {
        let dir = TempDir::new();
        let digits = format!("{:05}", std::process::id() % 100_000);
        let template = format!("{DIR}\\éXXXXXXX\0");
        let mut narrow = template.clone().into_bytes();
        unsafe {
            let p = narrow.as_mut_ptr();
            assert_eq!(_mktemp(p), p);
            assert_eq!(from_ansi(p), format!("{DIR}\\éXa{digits}"));
            assert_eq!(fs::read_dir(&dir.host).unwrap().count(), 0);
            fs::write(dir.host.join(format!("éXa{digits}")), b"keep").unwrap();
            let units: Vec<_> = template.encode_utf16().collect();
            let mut odd = OddWide([0xab; 2 * L_TMPNAM + 2]);
            let wide = odd.ptr();
            ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), wide.cast(), units.len() * 2);
            assert_eq!(_wmktemp_s(wide, units.len()), 0);
            assert_eq!(from_wide(wide), format!("{DIR}\\éXb{digits}"));
            assert_eq!((odd.0[0], odd.0[2 * units.len() + 1]), (0xab, 0xab));
            for letter in 'b'..='z' {
                fs::write(dir.host.join(format!("éX{letter}{digits}")), b"keep").unwrap();
            }
            narrow.copy_from_slice(template.as_bytes());
            assert_eq!(_mktemp_s(narrow.as_mut_ptr(), narrow.len()), EEXIST);
            assert_eq!((errno::get(), narrow[0]), (EEXIST, 0));
            assert_eq!(
                fs::read(dir.host.join(format!("éXa{digits}"))).unwrap(),
                b"keep"
            );
        }
    }

    #[test]
    fn invalid_secure_arguments_are_bounded_and_call_the_handler_once() {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn record(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            CALLS.store(0, Ordering::Relaxed);
            let old =
                runtime::_set_thread_local_invalid_parameter_handler(record as *const () as usize);
            let mut bounded = *b"#XXXXXX!";
            let mut bad_suffix = to_wide_z("badXXXXX");
            let mut zero = 0x55u8;
            let errors = [
                _mktemp_s(bounded.as_mut_ptr().add(1), 6),
                _wmktemp_s(bad_suffix.as_mut_ptr(), bad_suffix.len()),
                _mktemp_s(&mut zero, 0),
                _wmktemp_s(ptr::null_mut(), 10),
                tmpnam_s(ptr::null_mut(), 10),
                _wtmpnam_s(ptr::null_mut(), 10),
            ];
            let last = errno::get();
            let null_result = _mktemp(ptr::null_mut());
            runtime::_set_thread_local_invalid_parameter_handler(old);
            assert!(null_result.is_null());
            assert_eq!(errors, [EINVAL; 6]);
            assert_eq!(last, EINVAL);
            assert_eq!(CALLS.load(Ordering::Relaxed), 6);
            assert_eq!(&bounded, b"#\0XXXXX!");
            assert_eq!(zero, 0x55);
            assert_eq!(bad_suffix, to_wide_z("badXXXXX"));
        }
    }

    #[test]
    fn pre_ucrt_parameter_errors_use_only_the_process_handler() {
        static PROCESS: AtomicU32 = AtomicU32::new(0);
        static LOCAL: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn global(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            PROCESS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe extern "win64" fn local(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {
            LOCAL.fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            PROCESS.store(0, Ordering::Relaxed);
            LOCAL.store(0, Ordering::Relaxed);
            let old_global = runtime::_set_invalid_parameter_handler(global as *const () as usize);
            let old_local =
                runtime::_set_thread_local_invalid_parameter_handler(local as *const () as usize);
            let errors = [
                legacy_mktemp_s(ptr::null_mut(), 0),
                legacy_wmktemp_s(ptr::null_mut(), 0),
                legacy_tmpnam_s(ptr::null_mut(), 0),
                legacy_wtmpnam_s(ptr::null_mut(), 0),
                legacy_tmpfile_s(ptr::null_mut()),
                m120_mktemp_s(ptr::null_mut(), 0),
                m120_wmktemp_s(ptr::null_mut(), 0),
                m120_tmpnam_s(ptr::null_mut(), 0),
                m120_wtmpnam_s(ptr::null_mut(), 0),
                m120_tmpfile_s(ptr::null_mut()),
                tmpnam_s(ptr::null_mut(), 0),
            ];
            runtime::_set_invalid_parameter_handler(0);
            let unhandled = legacy_tmpnam_s(ptr::null_mut(), 0);
            runtime::_set_invalid_parameter_handler(old_global);
            runtime::_set_thread_local_invalid_parameter_handler(old_local);
            assert_eq!(errors, [EINVAL; 11]);
            assert_eq!(unhandled, EINVAL);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 10);
            assert_eq!(LOCAL.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn tmpnam_family_caches_directory_and_uses_independent_sequences() {
        let dir = TempDir::new();
        let names = TmpNames::new(false);
        let mut buf = [0x55u8; L_TMPNAM];
        unsafe {
            assert_eq!(names.write(buf.as_mut_ptr(), 0, Validation::Ucrt), ERANGE);
            assert_eq!(buf[0], 0x55);
            assert_eq!(
                names.write(buf.as_mut_ptr(), buf.len(), Validation::Ucrt),
                0
            );
            let first = from_ansi(buf.as_ptr());
            let pid = first
                .strip_prefix(&format!("{DIR}\\u"))
                .unwrap()
                .strip_suffix(".0")
                .unwrap();
            assert_eq!(u32::from_str_radix(pid, 36).unwrap(), std::process::id());
            crate::process::set_env("TMP", Some(r"T:\changed"));
            // Missing only the terminator consumes .1. An existing .2 is skipped.
            assert_eq!(
                names.write(buf.as_mut_ptr(), first.len(), Validation::Ucrt),
                ERANGE
            );
            assert_eq!((errno::get(), buf[0]), (ERANGE, 0));
            fs::write(dir.host.join(format!("u{pid}.2")), b"held").unwrap();
            assert_eq!(
                names.write(buf.as_mut_ptr(), first.len() + 1, Validation::Ucrt),
                0
            );
            assert_eq!(from_ansi(buf.as_ptr()), format!("{DIR}\\u{pid}.3"));
            let mut odd = OddWide([0x5a; 2 * L_TMPNAM + 2]);
            let wide = odd.ptr();
            assert_eq!(names.write(wide, first.len() + 1, Validation::Ucrt), 0);
            assert_eq!(from_wide(wide), format!("{DIR}\\x{pid}.0"));
            assert_eq!((odd.0[0], odd.0[2 * first.len() + 3]), (0x5a, 0x5a));
            assert_eq!(names.get(wide, &WIDE), wide);
            assert_eq!(from_wide(wide), format!("{DIR}\\v{pid}.0"));
            let local = names.get(ptr::null_mut(), &NARROW);
            assert_eq!(from_ansi(local), format!("{DIR}\\s{pid}.0"));
            assert_eq!(names.get(ptr::null_mut(), &NARROW), local);
            assert_eq!(from_ansi(local), format!("{DIR}\\s{pid}.1"));
            std::thread::scope(|scope| {
                let other = scope
                    .spawn(|| {
                        let p = names.get(ptr::null_mut(), &NARROW);
                        (p as usize, from_ansi(p))
                    })
                    .join()
                    .unwrap();
                assert_ne!(other.0, local as usize);
                assert_eq!(other.1, format!("{DIR}\\s{pid}.2"));
            });
            assert_eq!(from_ansi(local), format!("{DIR}\\s{pid}.1"));
            assert_eq!(fs::read_dir(&dir.host).unwrap().count(), 1);
            let missing = TmpNames::new(false);
            missing.directory.set(format!("{DIR}\\missing\\")).unwrap();
            assert_eq!(
                missing.write(buf.as_mut_ptr(), buf.len(), Validation::Ucrt),
                ENOENT
            );
            assert_eq!((errno::get(), buf[0]), (ENOENT, 0));
        }
    }

    #[test]
    fn tmpnam_counts_utf8_bytes_and_utf16_units_and_advances_past_z() {
        let dir = TempDir::new();
        fs::create_dir(dir.host.join("文😀")).unwrap();
        let names = TmpNames::new(false);
        let subdir = format!("{DIR}\\文😀\\");
        names.directory.set(subdir.clone()).unwrap();
        let mut narrow = [0u8; L_TMPNAM];
        let mut wide = [0u16; L_TMPNAM];
        unsafe {
            names.counters[1].store(35, Ordering::Relaxed);
            assert_eq!(
                names.write(narrow.as_mut_ptr(), narrow.len(), Validation::Ucrt),
                0
            );
            let first = from_ansi(narrow.as_ptr());
            assert!(first.starts_with(&subdir) && first.ends_with(".z"));
            let units = first.encode_utf16().count() + 1;
            assert!(units < first.len());
            assert_eq!(names.write(wide.as_mut_ptr(), units, Validation::Ucrt), 0);
            assert!(from_wide(wide.as_ptr()).ends_with(".0"));
            assert_eq!(
                names.write(narrow.as_mut_ptr(), first.len() + 2, Validation::Ucrt),
                0
            );
            assert!(from_ansi(narrow.as_ptr()).ends_with(".10"));
            assert_eq!(
                names.write(narrow.as_mut_ptr(), units, Validation::Ucrt),
                ERANGE
            );
            assert_eq!(narrow[0], 0);
        }
    }

    #[test]
    fn legacy_tmpnam_begins_with_a_bare_dot_suffix() {
        let dir = TempDir::new();
        let _root = scoped_mount_for_test(&crate::path::absolute("\\"), &dir.host);
        let names = TmpNames::new(true);
        let mut buf = [0u8; L_TMPNAM];
        unsafe {
            let first = from_ansi(names.get(ptr::null_mut(), &LEGACY_NARROW));
            let pid = first
                .strip_prefix("\\s")
                .unwrap()
                .strip_suffix('.')
                .unwrap();
            assert_eq!(u32::from_str_radix(pid, 32).unwrap(), std::process::id());
            assert_eq!(
                names.get(buf.as_mut_ptr(), &LEGACY_NARROW),
                buf.as_mut_ptr()
            );
            assert_eq!(from_ansi(buf.as_ptr()), format!("{first}1"));
            names.counters[0].store(LEGACY_TMP_MAX, Ordering::Relaxed);
            assert!(names.get(buf.as_mut_ptr(), &LEGACY_NARROW).is_null());
            assert_eq!((errno::get(), buf[0]), (EEXIST, 0));
        }
    }

    #[test]
    fn tempnam_uses_crt_tmp_after_win32_only_change() {
        let before_crt = runtime::getenv_string("TMP");
        let before_process = crate::process::get_env("TMP");
        let dir = TempDir::new();
        fs::create_dir(dir.host.join("win32")).unwrap();
        let win32 = format!("{DIR}\\win32");
        crate::process::set_env("TMP", Some(&win32));
        assert_eq!(file::temp_dir(), format!("{win32}\\"));
        unsafe {
            let a = _tempnam(ptr::null(), b"a-\0".as_ptr());
            let w = _wtempnam(ptr::null(), to_wide_z("w-").as_ptr());
            assert!(!a.is_null() && !w.is_null());
            let narrow = from_ansi(a);
            let wide = from_wide(w);
            heap::free(a.cast());
            heap::free(w.cast());
            assert!(narrow.starts_with(&format!("{DIR}\\a-")));
            assert!(wide.starts_with(&format!("{DIR}\\w-")));
        }
        drop(dir);
        assert_eq!(runtime::getenv_string("TMP"), before_crt);
        assert_eq!(crate::process::get_env("TMP"), before_process);
    }

    #[test]
    fn tempnam_uses_guest_tmp_then_requested_directory_and_crt_heap() {
        let dir = TempDir::new();
        fs::create_dir(dir.host.join("other")).unwrap();
        let requested = format!("{DIR}\\other\0");
        unsafe {
            let a = _tempnam(requested.as_ptr(), b"long-prefix-\0".as_ptr());
            assert!(!a.is_null());
            assert!(from_ansi(a).starts_with(&format!("{DIR}\\long-prefix-")));
            heap::free(a.cast());
            runtime::update_env("TMP", Some(r"T:\crt-temp-test\missing"));
            let prefix = to_wide_z("文😀");
            let mut raw = OddWide([0; 2 * L_TMPNAM + 2]);
            let odd = raw.ptr();
            ptr::copy_nonoverlapping(prefix.as_ptr().cast::<u8>(), odd.cast(), prefix.len() * 2);
            let b = _wtempnam(to_wide_z(&requested).as_ptr(), odd);
            assert!(!b.is_null());
            assert!(from_wide(b).starts_with(&format!("{DIR}\\other\\文😀")));
            heap::free(b.cast());
            let long = to_wide_z(&"x".repeat(L_TMPNAM));
            assert!(_wtempnam(to_wide_z(&requested).as_ptr(), long.as_ptr()).is_null());
            assert_eq!(errno::get(), ERANGE);
            let _cwd = scoped_mount_for_test(&crate::path::absolute("."), &dir.host);
            let missing = format!("{DIR}\\also-missing\0");
            assert!(_tempnam(missing.as_ptr(), ptr::null()).is_null());
            assert_eq!(errno::get(), ENOENT);
            runtime::update_env("TMP", None);
            let fallback = _tempnam(ptr::null(), ptr::null());
            assert!(!fallback.is_null());
            let name = from_ansi(fallback);
            heap::free(fallback.cast());
            let suffix = name.strip_prefix(".\\").unwrap();
            assert!(suffix.parse::<u32>().is_ok());
            assert_eq!(fs::read_dir(&dir.host).unwrap().count(), 1);
            assert_eq!(fs::read_dir(dir.host.join("other")).unwrap().count(), 0);
        }
    }

    #[test]
    fn rmtmp_closes_only_live_tmpfile_streams_and_honors_freopen() {
        let dir = TempDir::new();
        unsafe {
            let a = stdio::tmpfile();
            let mut b = ptr::null_mut();
            assert_eq!(stdio::tmpfile_s(&mut b), 0);
            let reopened = stdio::tmpfile();
            let already_closed = stdio::tmpfile();
            assert!(
                !a.is_null() && !b.is_null() && !reopened.is_null() && !already_closed.is_null()
            );
            assert_eq!(stdio::fclose(already_closed), 0);
            let auto_delete = stdio::fopen(
                b"T:\\crt-temp-test\\delete-on-close\0".as_ptr(),
                b"wbD\0".as_ptr(),
            );
            assert!(!auto_delete.is_null());
            assert_eq!(
                stdio::freopen(
                    b"T:\\crt-temp-test\\kept\0".as_ptr(),
                    b"wb\0".as_ptr(),
                    reopened
                ),
                reopened
            );
            let fds = [stdio::_fileno(a), stdio::_fileno(b)];
            assert!(fds.iter().all(|fd| *fd >= 0));
            for fd in fds {
                let mut stat: libc::stat = std::mem::zeroed();
                assert_eq!(libc::fstat(fd, &mut stat), 0);
                assert_eq!(stat.st_nlink, 0);
            }
            let duplicate = stdio::_dup(fds[0]);
            assert!(duplicate >= 0);
            assert_eq!(stdio::fwrite(b"abc".as_ptr().cast(), 1, 3, a), 3);
            assert_eq!(_rmtmp(), 2);
            assert_eq!(_rmtmp(), 0);
            for fd in fds {
                assert_eq!(stdio::_filelengthi64(fd), -1);
                assert_eq!(errno::get(), errno::EBADF);
            }
            // The original stream flushed before closing. A separate descriptor
            // still owns the anonymous file until the last close.
            assert_eq!(stdio::_filelengthi64(duplicate), 3);
            assert_eq!(stdio::_close(duplicate), 0);
            // The low-level delete-on-close flag alone does not place a
            // stream in the set of files owned by _rmtmp.
            assert!(dir.host.join("delete-on-close").is_file());
            assert_eq!(stdio::fclose(auto_delete), 0);
            assert!(!dir.host.join("delete-on-close").exists());
            assert_eq!(stdio::fwrite(b"ok".as_ptr().cast(), 1, 2, reopened), 2);
            assert_eq!(stdio::fclose(reopened), 0);
            assert_eq!(fs::read(dir.host.join("kept")).unwrap(), b"ok");
        }
    }

    #[test]
    fn temporary_exports_have_windows_signatures() {
        macro_rules! check {
            ($func:ident, $sig:ty) => {{
                let target: $sig = $func;
                assert_eq!(
                    crate::lookup("ucrtbase.dll", stringify!($func)),
                    Some(target as *const ())
                );
            }};
        }
        check!(_mktemp, unsafe extern "win64" fn(*mut u8) -> *mut u8);
        check!(_wmktemp, unsafe extern "win64" fn(*mut u16) -> *mut u16);
        check!(_mktemp_s, unsafe extern "win64" fn(*mut u8, usize) -> i32);
        check!(_wmktemp_s, unsafe extern "win64" fn(*mut u16, usize) -> i32);
        check!(tmpnam, unsafe extern "win64" fn(*mut u8) -> *mut u8);
        check!(_wtmpnam, unsafe extern "win64" fn(*mut u16) -> *mut u16);
        check!(tmpnam_s, unsafe extern "win64" fn(*mut u8, usize) -> i32);
        check!(_wtmpnam_s, unsafe extern "win64" fn(*mut u16, usize) -> i32);
        check!(
            _tempnam,
            unsafe extern "win64" fn(*const u8, *const u8) -> *mut u8
        );
        check!(
            _wtempnam,
            unsafe extern "win64" fn(*const u16, *const u16) -> *mut u16
        );
        check!(_rmtmp, unsafe extern "win64" fn() -> i32);
    }
}
