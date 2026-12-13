//! Lexical DOS path utilities and comparator-driven NTDLL CRT operations.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{string,wcstring,misc}.c,
//! dlls/ntdll/tests/string.c, ntdll.spec and include/msvcrt/stdlib.h.
//! Copyright 2000 Alexandre Julliard, Jon Griffiths, Juergen Schmied,
//! 2003 Thomas Mertes, 2010 Marcus Meissner.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::errno::{EINVAL, ERANGE};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};

// NTDLL processes raw characters, including lone UTF-16 surrogates. It
// neither consults the UCRT multibyte locale nor raises invalid_parameter.
// Copy bytes so odd WCHAR addresses are valid. Directory and filename can
// overlap the destination of _makepath_s.
unsafe fn copy_units<T: Copy>(src: *const T, dst: *mut T, count: usize) {
    ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), count * size_of::<T>());
}

unsafe fn split<T: Copy + From<u8> + Into<u16>>(
    input: *const T,
    parts: [(*mut T, usize); 4],
) -> i32 {
    if input.is_null() || parts.iter().any(|(p, n)| p.is_null() != (*n == 0)) {
        return EINVAL;
    }
    let range_error = || {
        for (p, _) in parts {
            if !p.is_null() {
                p.write_unaligned(T::from(0));
            }
        }
        ERANGE
    };
    let unit = |i| input.add(i).read_unaligned().into();
    let drive = if unit(0) != 0 && unit(1) == 0x3a {
        2
    } else {
        0
    };
    let mut file = drive;
    let mut dot = None;
    let mut len = drive;
    loop {
        match unit(len) {
            0 => break,
            0x2f | 0x5c => {
                file = len + 1;
                dot = None;
            }
            0x2e => dot = Some(len),
            _ => {}
        }
        len += 1;
        if len >= isize::MAX as usize / size_of::<T>() {
            return range_error();
        }
    }

    // Preserve the order of writes on range failure. Already copied
    // components are cleared at their first code unit only.
    let ext = dot.unwrap_or(len);
    for ((dst, capacity), span) in
        parts
            .into_iter()
            .zip([0..drive, drive..file, file..ext, ext..len])
    {
        if dst.is_null() {
            continue;
        }
        if span.len() >= capacity {
            return range_error();
        }
        copy_units(input.add(span.start), dst, span.len());
        dst.add(span.len()).write_unaligned(T::from(0));
    }
    0
}

pub unsafe extern "win64" fn _splitpath(
    input: *const u8,
    drive: *mut u8,
    dir: *mut u8,
    name: *mut u8,
    ext: *mut u8,
) {
    // _MAX_DRIVE, _MAX_DIR, _MAX_FNAME and _MAX_EXT include the NUL.
    let part = |p: *mut u8, n| (p, if p.is_null() { 0 } else { n });
    let _ = split(
        input,
        [
            part(drive, 3),
            part(dir, 256),
            part(name, 256),
            part(ext, 256),
        ],
    );
}

// Argument nine is a full size_t, occupying one stack slot on Darwin arm64.
pub unsafe extern "win64" fn _splitpath_s(
    input: *const u8,
    drive: *mut u8,
    drive_size: usize,
    dir: *mut u8,
    dir_size: usize,
    name: *mut u8,
    name_size: usize,
    ext: *mut u8,
    ext_size: usize,
) -> i32 {
    split(
        input,
        [
            (drive, drive_size),
            (dir, dir_size),
            (name, name_size),
            (ext, ext_size),
        ],
    )
}

pub unsafe extern "win64" fn _wsplitpath_s(
    input: *const u16,
    drive: *mut u16,
    drive_size: usize,
    dir: *mut u16,
    dir_size: usize,
    name: *mut u16,
    name_size: usize,
    ext: *mut u16,
    ext_size: usize,
) -> i32 {
    split(
        input,
        [
            (drive, drive_size),
            (dir, dir_size),
            (name, name_size),
            (ext, ext_size),
        ],
    )
}

unsafe fn make<T: Copy + From<u8> + Into<u16>>(
    out: *mut T,
    size: usize,
    drive: *const T,
    dir: *const T,
    name: *const T,
    ext: *const T,
) -> i32 {
    if out.is_null() || size == 0 {
        return EINVAL;
    }
    let range_error = || {
        out.write_unaligned(T::from(0));
        ERANGE
    };

    // Keep one unit available for the terminator. Like NTDLL, copy whatever
    // fits before clearing the first unit if a component is too long.
    let limit = size.min(isize::MAX as usize / size_of::<T>()) - 1;
    let mut used = 0;
    if !drive.is_null() && drive.read_unaligned().into() != 0 {
        if limit < 2 {
            return range_error();
        }
        out.write_unaligned(drive.read_unaligned());
        out.add(1).write_unaligned(T::from(b':'));
        used = 2;
    }
    for (i, src) in [dir, name, ext].into_iter().enumerate() {
        if src.is_null() || src.read_unaligned().into() == 0 {
            continue;
        }
        if used == limit {
            return range_error();
        }
        let period = i == 2 && src.read_unaligned().into() != 0x2e;
        let room = limit - used - usize::from(period);
        let mut count = 0;
        while count < room && src.add(count).read_unaligned().into() != 0 {
            count += 1;
        }
        let truncated = src.add(count).read_unaligned().into() != 0;
        let separator = i == 0
            && count != 0
            && !matches!(src.add(count - 1).read_unaligned().into(), 0x2f | 0x5c);
        if period {
            out.add(used).write_unaligned(T::from(b'.'));
            used += 1;
        }
        copy_units(src, out.add(used), count);
        used += count;
        if truncated {
            return range_error();
        }
        if separator {
            if used == limit {
                return range_error();
            }
            out.add(used).write_unaligned(T::from(b'\\'));
            used += 1;
        }
    }
    out.add(used).write_unaligned(T::from(0));
    0
}

pub unsafe extern "win64" fn _makepath_s(
    out: *mut u8,
    size: usize,
    drive: *const u8,
    dir: *const u8,
    name: *const u8,
    ext: *const u8,
) -> i32 {
    make(out, size, drive, dir, name, ext)
}

pub unsafe extern "win64" fn _wmakepath_s(
    out: *mut u16,
    size: usize,
    drive: *const u16,
    dir: *const u16,
    name: *const u16,
    ext: *const u16,
) -> i32 {
    make(out, size, drive, dir, name, ext)
}

// Store guest VAs as integers so NULL callbacks are representable. An
// explicitly NULL context still occupies RCX in the secure variants.
#[derive(Clone, Copy)]
struct Comparator {
    address: usize,
    context: Option<*mut c_void>,
}

impl Comparator {
    unsafe fn call(self, a: *const u8, b: *const u8) -> i32 {
        let (rcx, rdx, r8) = match self.context {
            Some(ctx) => (ctx as u64, a as u64, b as u64),
            None => (a as u64, b as u64, 0),
        };
        crate::call_guest8(self.address, rcx, rdx, r8, 0, 0, 0, 0, 0) as i32
    }
}

fn valid_array(base: *const c_void, count: usize, size: usize) -> bool {
    !base.is_null()
        && count.checked_mul(size).is_some_and(|bytes| {
            bytes <= isize::MAX as usize && (base as usize).checked_add(bytes).is_some()
        })
}

// NTDLL's misc.c takes a size_t stride and an unsigned int count pointer.
pub unsafe extern "win64" fn _lfind(
    key: *const c_void,
    base: *const c_void,
    count: *mut u32,
    size: usize,
    compare: usize,
) -> *mut c_void {
    if count.is_null() || compare == 0 {
        return null_mut();
    }
    let n = count.read_unaligned() as usize;
    if !valid_array(base, n, size) {
        return null_mut();
    }
    let cmp = Comparator {
        address: compare,
        context: None,
    };
    for i in 0..n {
        let elem = base.cast::<u8>().add(i * size);
        if cmp.call(key.cast(), elem) == 0 {
            return elem.cast_mut().cast();
        }
    }
    null_mut()
}

unsafe fn binary_search(
    key: *const c_void,
    base: *const c_void,
    count: usize,
    size: usize,
    cmp: Comparator,
) -> *mut c_void {
    if size == 0 || cmp.address == 0 || !valid_array(base, count, size) {
        return null_mut();
    }
    let (mut first, mut end) = (0, count);
    while first < end {
        // Wine uses the lower middle element for even-sized ranges.
        let mid = first + (end - first - 1) / 2;
        let elem = base.cast::<u8>().add(mid * size);
        match cmp.call(key.cast(), elem) {
            0 => return elem.cast_mut().cast(),
            ..0 => end = mid,
            _ => first = mid + 1,
        }
    }
    null_mut()
}

pub unsafe extern "win64" fn bsearch(
    key: *const c_void,
    base: *const c_void,
    count: usize,
    size: usize,
    compare: usize,
) -> *mut c_void {
    binary_search(
        key,
        base,
        count,
        size,
        Comparator {
            address: compare,
            context: None,
        },
    )
}

pub unsafe extern "win64" fn bsearch_s(
    key: *const c_void,
    base: *const c_void,
    count: usize,
    size: usize,
    compare: usize,
    context: *mut c_void,
) -> *mut c_void {
    binary_search(
        key,
        base,
        count,
        size,
        Comparator {
            address: compare,
            context: Some(context),
        },
    )
}

struct Sort {
    base: *mut u8,
    size: usize,
    cmp: Comparator,
}

impl Sort {
    unsafe fn at(&self, i: usize) -> *mut u8 {
        self.base.add(i * self.size)
    }

    unsafe fn compare(&self, i: usize, j: usize) -> i32 {
        self.cmp.call(self.at(i), self.at(j))
    }

    unsafe fn swap(&self, i: usize, j: usize) {
        if i != j {
            ptr::swap_nonoverlapping(self.at(i), self.at(j), self.size);
        }
    }

    // Match NTDLL's median-of-three partition and small-array tie order.
    // The callback sees the original guest addresses throughout. Recurse on
    // the smaller partition only, so stack depth is bounded by log2(count).
    unsafe fn sort(&self, mut first: usize, mut last: usize) {
        while last - first >= 8 {
            let mut pivot = first + (last - first + 1) / 2;
            for (a, b) in [(first, pivot), (first, last), (pivot, last)] {
                if self.compare(a, b) > 0 {
                    self.swap(a, b);
                }
            }

            let (mut lo, mut hi) = (first + 1, last - 1);
            loop {
                while lo <= hi && (lo == pivot || self.compare(lo, pivot) <= 0) {
                    lo += 1;
                }
                // Do not rely on a consistent comparator for a sentinel.
                while hi > first && hi != pivot && self.compare(hi, pivot) > 0 {
                    hi -= 1;
                }
                if hi < lo {
                    break;
                }
                self.swap(lo, hi);
                if hi == pivot {
                    pivot = lo;
                }
                lo += 1;
                hi -= 1;
            }
            while hi > first && (hi == pivot || self.compare(hi, pivot) == 0) {
                hi -= 1;
            }

            if hi - first >= last - lo {
                self.sort(lo, last);
                last = hi;
            } else {
                self.sort(first, hi);
                first = lo;
            }
        }
        for end in (first + 1..=last).rev() {
            let mut largest = first;
            for i in first + 1..=end {
                if self.compare(i, largest) > 0 {
                    largest = i;
                }
            }
            self.swap(largest, end);
        }
    }
}

unsafe fn sort(base: *mut c_void, count: usize, size: usize, cmp: Comparator) {
    if count < 2 || size == 0 || cmp.address == 0 || !valid_array(base, count, size) {
        return;
    }
    Sort {
        base: base.cast(),
        size,
        cmp,
    }
    .sort(0, count - 1);
}

pub unsafe extern "win64" fn qsort(base: *mut c_void, count: usize, size: usize, compare: usize) {
    sort(
        base,
        count,
        size,
        Comparator {
            address: compare,
            context: None,
        },
    );
}

pub unsafe extern "win64" fn qsort_s(
    base: *mut c_void,
    count: usize,
    size: usize,
    compare: usize,
    context: *mut c_void,
) {
    sort(
        base,
        count,
        size,
        Comparator {
            address: compare,
            context: Some(context),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn utility_names_match_direct_win64_entries() {
        type C = *const c_void;
        type P = *mut c_void;
        type Split<T> = unsafe extern "win64" fn(
            *const T,
            *mut T,
            usize,
            *mut T,
            usize,
            *mut T,
            usize,
            *mut T,
            usize,
        ) -> i32;
        type Make<T> =
            unsafe extern "win64" fn(*mut T, usize, *const T, *const T, *const T, *const T) -> i32;
        macro_rules! check {
            ($signature:ty, $($name:ident),+) => {$({
                let f: $signature = $name;
                let name = stringify!($name);
                let direct = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(direct.ptr.0, f as *const (), "{name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(f as *const ()), "{name}");
            })+};
        }
        check!(Split<u8>, _splitpath_s);
        check!(Split<u16>, _wsplitpath_s);
        check!(Make<u8>, _makepath_s);
        check!(Make<u16>, _wmakepath_s);
        check!(
            unsafe extern "win64" fn(*const u8, *mut u8, *mut u8, *mut u8, *mut u8),
            _splitpath
        );
        check!(
            unsafe extern "win64" fn(C, C, *mut u32, usize, usize) -> P,
            _lfind
        );
        check!(
            unsafe extern "win64" fn(C, C, usize, usize, usize) -> P,
            bsearch
        );
        check!(
            unsafe extern "win64" fn(C, C, usize, usize, usize, P) -> P,
            bsearch_s
        );
        check!(unsafe extern "win64" fn(P, usize, usize, usize), qsort);
        check!(unsafe extern "win64" fn(P, usize, usize, usize, P), qsort_s);
    }

    #[test]
    fn raw_components_and_optional_outputs() {
        unsafe {
            let expected = b"Q:a.b/\x95\\file.part.dat\0";
            let mut path = [0xccu8; 32];
            assert_eq!(
                _makepath_s(
                    path.as_mut_ptr(),
                    expected.len(),
                    b"Qignored\0".as_ptr(),
                    b"a.b/\x95\0".as_ptr(),
                    b"file.part\0".as_ptr(),
                    b"dat\0".as_ptr(),
                ),
                0
            );
            assert_eq!(&path[..expected.len()], expected);
            assert_eq!(path[expected.len()], 0xcc);
            let mut drive = [0xaau8; 3];
            let mut dir = [0xaau8; 7];
            let mut name = [0xaau8; 10];
            let mut ext = [0xaau8; 5];
            assert_eq!(
                _splitpath_s(
                    path.as_ptr(),
                    drive.as_mut_ptr(),
                    3,
                    dir.as_mut_ptr(),
                    7,
                    name.as_mut_ptr(),
                    10,
                    ext.as_mut_ptr(),
                    5,
                ),
                0
            );
            assert_eq!(&drive, b"Q:\0");
            assert_eq!(&dir, b"a.b/\x95\\\0");
            assert_eq!(&name, b"file.part\0");
            assert_eq!(&ext, b".dat\0");

            _splitpath(
                b"d.ot/.cfg\0".as_ptr(),
                null_mut(),
                null_mut(),
                name.as_mut_ptr(),
                ext.as_mut_ptr(),
            );
            assert_eq!(name[0], 0);
            assert_eq!(&ext, b".cfg\0");

            let mut shared = *b"-dir\0........";
            let p = shared.as_mut_ptr();
            assert_eq!(
                _makepath_s(p, 8, null(), p.add(1), b"abc\0".as_ptr(), null()),
                0
            );
            assert_eq!(&shared[..8], b"dir\\abc\0");
        }
    }

    #[test]
    fn odd_wide_paths_keep_lone_surrogates_and_use_unit_counts() {
        unsafe {
            let mut data = [0xccu8; 36];
            let path = data.as_mut_ptr().add(1).cast::<u16>();
            let name = data.as_mut_ptr().add(21).cast::<u16>();
            let ext = data.as_mut_ptr().add(27).cast::<u16>();
            name.write_unaligned(0xd800);
            name.add(1).write_unaligned(0);
            let dir = [0x61u16, 0x2f, 0];
            let extension = [0x2eu16, 0x7a, 0];
            assert_eq!(
                _wmakepath_s(path, 6, null(), dir.as_ptr(), name, extension.as_ptr()),
                0
            );
            for (i, unit) in [0x61u16, 0x2f, 0xd800, 0x2e, 0x7a, 0]
                .into_iter()
                .enumerate()
            {
                assert_eq!(path.add(i).read_unaligned(), unit);
            }
            name.write_unaligned(0);
            assert_eq!(
                _wsplitpath_s(path, null_mut(), 0, null_mut(), 0, name, 2, ext, 3),
                0
            );
            assert_eq!(name.read_unaligned(), 0xd800);
            assert_eq!(name.add(1).read_unaligned(), 0);
            assert_eq!(ext.add(1).read_unaligned(), 0x7a);
            assert_eq!(ext.add(2).read_unaligned(), 0);
            assert_eq!(
                _wsplitpath_s(path, null_mut(), 0, null_mut(), 0, name, 2, ext, 2),
                ERANGE
            );
            assert_eq!((name.read_unaligned(), ext.read_unaligned()), (0, 0));
            assert_eq!(
                (data[0], data[13], data[26], data[33]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn invalid_parameter_and_range_have_distinct_output_effects() {
        unsafe {
            let mut drive = [0xaau8; 4];
            let mut name = [0xaau8; 6];
            let d = drive.as_mut_ptr();
            let f = name.as_mut_ptr();
            let input = b"c:ab.txt\0".as_ptr();
            assert_eq!(
                _splitpath_s(input, d, 3, null_mut(), 1, f, 6, null_mut(), 0),
                EINVAL
            );
            assert_eq!(
                _splitpath_s(input, d, 0, null_mut(), 0, f, 6, null_mut(), 0),
                EINVAL
            );
            assert_eq!(
                _splitpath_s(null(), d, 3, null_mut(), 0, f, 6, null_mut(), 0),
                EINVAL
            );
            assert_eq!((drive[0], name[0]), (0xaa, 0xaa));
            assert_eq!(
                _splitpath_s(input, d, 3, null_mut(), 0, f, 2, null_mut(), 0),
                ERANGE
            );
            assert_eq!(drive, [0, b':', 0, 0xaa]);
            assert_eq!((name[0], name[1]), (0, 0xaa));
            assert_eq!(
                _makepath_s(null_mut(), 8, null(), null(), null(), null()),
                EINVAL
            );
            name.fill(0xaa);
            assert_eq!(_makepath_s(f, 0, null(), null(), null(), null()), EINVAL);
            assert_eq!(name[0], 0xaa);
            assert_eq!(
                _makepath_s(f, 4, null(), null(), b"abc\0".as_ptr(), b"x\0".as_ptr()),
                ERANGE
            );
            assert_eq!(name, [0, b'b', b'c', 0xaa, 0xaa, 0xaa]);
            assert_eq!(_makepath_s(f, 1, null(), null(), null(), null()), 0);
            assert_eq!(name[0], 0);
        }
    }

    // Model the integer registers used by call_guest8's native fallback.
    // Poison the upper return bits to check that only the low int is read.
    unsafe extern "win64" fn by_key(
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let delta = i32::from((a as *const u8).read()) - i32::from((b as *const u8).read());
        0x1234_5678_0000_0000 | u64::from(delta as u32)
    }

    unsafe extern "win64" fn by_context(
        ctx: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if ctx == 0 {
            return by_key(b, a, 0, 0, 0, 0, 0, 0);
        }
        let calls = ctx as *mut u32;
        calls.write_unaligned(calls.read_unaligned() + 1);
        by_key(a, b, 0, 0, 0, 0, 0, 0)
    }

    #[test]
    fn sort_uses_original_elements_and_ntdll_equal_key_order() {
        unsafe {
            let mut data = [0xffu8, 2, 0, 4, 1, 5, 2, 1, 3, 4, 4, 3, 5, 4, 6, 0xee];
            let base = data.as_mut_ptr().add(1).cast();
            qsort(base, 7, 2, by_key as *const () as usize);
            assert_eq!(data, [0xff, 1, 3, 2, 0, 3, 5, 4, 4, 4, 6, 4, 1, 5, 2, 0xee]);
            let mut records = [0xccu8; 3 * 257 + 2];
            for i in 0..257 {
                records[1 + i * 3] = ((i * 73) % 19) as u8;
                records[2 + i * 3..4 + i * 3].copy_from_slice(&(i as u16).to_le_bytes());
            }
            let cmp = by_context as *const () as usize;
            let p = records.as_mut_ptr().add(1).cast();
            let mut calls = 0u32;
            qsort_s(p, 257, 3, cmp, (&mut calls as *mut u32).cast());
            assert!(calls > 0);
            let mut seen = [false; 257];
            for i in 0..257 {
                let index = 1 + i * 3;
                let id = u16::from_le_bytes([records[index + 1], records[index + 2]]) as usize;
                assert!(!seen[id]);
                seen[id] = true;
                assert_eq!(records[index], ((id * 73) % 19) as u8);
                assert!(i == 0 || records[index - 3] <= records[index]);
            }
            qsort_s(p, 257, 3, cmp, null_mut());
            assert!((1..257).all(|i| records[1 + i * 3] <= records[1 + (i - 1) * 3]));
            assert_eq!((records[0], records[772]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn inconsistent_comparator_stays_inside_the_guest_array() {
        unsafe extern "win64" fn greater(
            ctx: u64,
            a: u64,
            b: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let ctx = ctx as *mut [u64; 3];
            let [first, end, bad] = ctx.read_unaligned();
            if a == b || !(first..end).contains(&a) || !(first..end).contains(&b) {
                ctx.write_unaligned([first, end, bad + 1]);
            }
            1 // even for the reverse comparison
        }
        let mut data = std::array::from_fn::<_, 37, _>(|i| i as u8);
        let base = data.as_mut_ptr();
        let mut bounds = [base as u64, base as u64 + data.len() as u64, 0];
        unsafe {
            qsort_s(
                base.cast(),
                data.len(),
                1,
                greater as *const () as usize,
                bounds.as_mut_ptr().cast(),
            );
        }
        assert_eq!(bounds[2], 0);
        data.sort_unstable();
        assert_eq!(data, std::array::from_fn(|i| i as u8));
    }

    #[test]
    fn lower_midpoint_and_linear_first_match_preserve_count() {
        unsafe {
            let data = [1u8, 3, 3, 5];
            let key = [3u8];
            let k = key.as_ptr().cast();
            let p = data.as_ptr().cast();
            let cmp = by_key as *const () as usize;
            let mut count_bytes = [0xaau8; 6];
            let count = count_bytes.as_mut_ptr().add(1).cast::<u32>();
            count.write_unaligned(4);
            let first = data.as_ptr().add(1).cast_mut().cast();
            assert_eq!(_lfind(k, p, count, 1, cmp), first);
            assert_eq!(count_bytes, [0xaa, 4, 0, 0, 0, 0xaa]);
            assert_eq!(bsearch(k, p, 4, 1, cmp), first);
            let mut calls = 0u32;
            let secure = by_context as *const () as usize;
            assert_eq!(
                bsearch_s(k, p, 4, 1, secure, (&mut calls as *mut u32).cast()),
                first
            );
            assert_eq!(calls, 1);
            let missing = [2u8];
            assert!(bsearch(missing.as_ptr().cast(), p, 4, 1, cmp).is_null());
            assert!(_lfind(missing.as_ptr().cast(), p, count, 1, cmp).is_null());
            let reversed = [5u8, 4, 3, 2];
            let result = bsearch_s(k, reversed.as_ptr().cast(), 4, 1, secure, null_mut());
            assert_eq!(result, reversed.as_ptr().add(2).cast_mut().cast());
        }
    }

    #[test]
    fn invalid_or_overflowing_arrays_do_not_enter_guest_code() {
        unsafe {
            let mut data = [5u8, 2, 1];
            let mut calls = 0u32;
            let p = data.as_mut_ptr().cast();
            let key = [9u8];
            let k = key.as_ptr().cast();
            let ctx = (&mut calls as *mut u32).cast();
            let cmp = by_context as *const () as usize;
            for (count, width) in [(0, 1), (2, 0), (usize::MAX, 2), (2, isize::MAX as usize)] {
                qsort_s(p, count, width, cmp, ctx);
                assert!(bsearch_s(k, p, count, width, cmp, ctx).is_null());
            }
            qsort_s(null_mut(), 2, 1, cmp, ctx);
            qsort(p, 3, 1, 0);
            assert!(bsearch(k, p, 3, 1, 0).is_null());
            assert!(bsearch_s(k, null(), 3, 1, cmp, ctx).is_null());
            assert!(_lfind(k, p, null_mut(), 1, by_key as *const () as usize).is_null());
            assert_eq!(calls, 0);
            assert_eq!(data, [5, 2, 1]);
        }
    }
}
