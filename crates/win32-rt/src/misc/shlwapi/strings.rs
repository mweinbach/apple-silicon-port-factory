//! Shell string routines adapted from Wine 12.0-rc2 dlls/kernelbase/string.c
//! (Copyright 2019 Nikolay Sivov for CodeWeavers) and dlls/shlwapi/string.c
//! (Copyright 1998 Juergen Schmied, 2002 Jon Griffiths).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Search results are pointers into guest memory. A positions count bytes of
//! the process ACP and W positions count UTF-16 units, including surrogates.

use crate::kernel32::string::{CompareStringA, CompareStringW, GetThreadLocale};
use crate::strings::{read_wide_units_z, wupper};
use crate::types::*;
use std::ptr::null_mut;

trait Unit: Copy + Eq + Into<u16> + From<u8> {
    fn fold(self) -> Self;
}

impl Unit for u8 {
    fn fold(self) -> Self {
        self.to_ascii_uppercase()
    }
}

impl Unit for u16 {
    fn fold(self) -> Self {
        wupper(self)
    }
}

fn same<T: Unit>(a: T, b: T, insensitive: bool) -> bool {
    a == b || (insensitive && a.fold() == b.fold())
}

unsafe fn length<T: Unit>(s: *const T, limit: usize) -> usize {
    let mut n = 0;
    if !s.is_null() {
        while n < limit && s.add(n).read_unaligned() != T::from(0) {
            n += 1;
        }
    }
    n
}

unsafe fn find_char<T: Unit>(
    s: *const T,
    ch: T,
    insensitive: bool,
    limit: usize,
    include_nul: bool,
) -> *mut T {
    if s.is_null() {
        return null_mut();
    }
    for i in 0..limit {
        let c = s.add(i).read_unaligned();
        if c == T::from(0) && !include_nul {
            break;
        }
        if same(c, ch, insensitive) {
            return s.add(i).cast_mut();
        }
        if c == T::from(0) {
            break;
        }
    }
    null_mut()
}

pub unsafe extern "win64" fn StrChrA(s: LPCSTR, ch: u16) -> LPSTR {
    find_char(s, ch as u8, false, usize::MAX, false)
}

pub unsafe extern "win64" fn StrChrW(s: LPCWSTR, ch: u16) -> LPWSTR {
    // Unlike the other variants, this is wcschr and can find the terminator.
    find_char(s, ch, false, usize::MAX, true)
}

pub unsafe extern "win64" fn StrChrIA(s: LPCSTR, ch: u16) -> LPSTR {
    find_char(s, ch as u8, true, usize::MAX, false)
}

pub unsafe extern "win64" fn StrChrIW(s: LPCWSTR, ch: u16) -> LPWSTR {
    find_char(s, ch, true, usize::MAX, false)
}

pub unsafe extern "win64" fn StrChrNW(s: LPCWSTR, ch: u16, n: u32) -> LPWSTR {
    find_char(s, ch, false, n as usize, false)
}

// ANSI includes the supplied end character, Unicode excludes it. Neither
// case needs pointer subtraction between potentially unrelated allocations.
unsafe fn rchr<T: Unit>(
    s: *const T,
    end: *const T,
    ch: T,
    insensitive: bool,
    inclusive: bool,
) -> *mut T {
    if s.is_null() {
        return null_mut();
    }
    let mut current = s;
    let mut found = null_mut();
    while end.is_null() || current < end || (inclusive && current == end) {
        let value = current.read_unaligned();
        if value == T::from(0) {
            break;
        }
        if same(value, ch, insensitive) {
            found = current.cast_mut();
        }
        current = current.add(1);
    }
    found
}

pub unsafe extern "win64" fn StrRChrA(s: LPCSTR, end: LPCSTR, ch: u16) -> LPSTR {
    rchr(s, end, ch as u8, false, true)
}

pub unsafe extern "win64" fn StrRChrW(s: LPCWSTR, end: LPCWSTR, ch: u16) -> LPWSTR {
    rchr(s, end, ch, false, false)
}

pub unsafe extern "win64" fn StrRChrIA(s: LPCSTR, end: LPCSTR, ch: u16) -> LPSTR {
    rchr(s, end, ch as u8, true, true)
}

pub unsafe extern "win64" fn StrRChrIW(s: LPCWSTR, end: LPCWSTR, ch: u16) -> LPWSTR {
    rchr(s, end, ch, true, false)
}

// The limit bounds candidate start positions. A match that starts before the
// end may still extend beyond it. The first terminating NUL always ends the search.
unsafe fn substring<T: Unit>(
    s: *const T,
    search: *const T,
    limit: usize,
    insensitive: bool,
    reverse: bool,
) -> *mut T {
    if s.is_null() || search.is_null() || limit == 0 || search.read_unaligned() == T::from(0) {
        return null_mut();
    }
    let mut found = null_mut();
    for i in 0..limit {
        let candidate = s.add(i);
        let mut n = 0;
        loop {
            let needle = search.add(n).read_unaligned();
            if needle == T::from(0) {
                found = candidate.cast_mut();
                if !reverse {
                    return found;
                }
                break;
            }
            let hay = candidate.add(n).read_unaligned();
            if hay == T::from(0) {
                return found;
            }
            if !same(hay, needle, insensitive) {
                break;
            }
            n += 1;
        }
    }
    found
}

pub unsafe extern "win64" fn StrStrA(s: LPCSTR, search: LPCSTR) -> LPSTR {
    substring(s, search, usize::MAX, false, false)
}

pub unsafe extern "win64" fn StrStrW(s: LPCWSTR, search: LPCWSTR) -> LPWSTR {
    substring(s, search, usize::MAX, false, false)
}

pub unsafe extern "win64" fn StrStrNW(s: LPCWSTR, search: LPCWSTR, n: u32) -> LPWSTR {
    substring(s, search, n as usize, false, false)
}

pub unsafe extern "win64" fn StrStrNIW(s: LPCWSTR, search: LPCWSTR, n: u32) -> LPWSTR {
    substring(s, search, n as usize, true, false)
}

pub unsafe extern "win64" fn StrRStrIA(s: LPCSTR, end: LPCSTR, search: LPCSTR) -> LPSTR {
    let limit = if end.is_null() {
        usize::MAX
    } else {
        (end as usize).saturating_sub(s as usize)
    };
    substring(s, search, limit, true, true)
}

pub unsafe extern "win64" fn StrRStrIW(s: LPCWSTR, end: LPCWSTR, search: LPCWSTR) -> LPWSTR {
    let limit = if end.is_null() {
        usize::MAX
    } else {
        (end as usize).saturating_sub(s as usize) / 2
    };
    substring(s, search, limit, true, true)
}

unsafe fn span<T: Unit>(s: *const T, set: *const T, accept: bool, insensitive: bool) -> usize {
    if s.is_null() || set.is_null() {
        return 0;
    }
    let mut len = 0;
    loop {
        let ch = s.add(len).read_unaligned();
        if ch == T::from(0)
            || find_char(set, ch, insensitive, usize::MAX, false).is_null() == accept
        {
            return len;
        }
        len += 1;
    }
}

pub unsafe extern "win64" fn StrSpnA(s: LPCSTR, accept: LPCSTR) -> i32 {
    span(s, accept, true, false) as i32
}

pub unsafe extern "win64" fn StrSpnW(s: LPCWSTR, accept: LPCWSTR) -> i32 {
    span(s, accept, true, false) as i32
}

pub unsafe extern "win64" fn StrCSpnA(s: LPCSTR, reject: LPCSTR) -> i32 {
    span(s, reject, false, false) as i32
}

pub unsafe extern "win64" fn StrCSpnW(s: LPCWSTR, reject: LPCWSTR) -> i32 {
    span(s, reject, false, false) as i32
}

pub unsafe extern "win64" fn StrCSpnIA(s: LPCSTR, reject: LPCSTR) -> i32 {
    span(s, reject, false, true) as i32
}

pub unsafe extern "win64" fn StrCSpnIW(s: LPCWSTR, reject: LPCWSTR) -> i32 {
    span(s, reject, false, true) as i32
}

unsafe fn first_in_set<T: Unit>(s: *const T, set: *const T) -> *mut T {
    if s.is_null() || set.is_null() {
        return null_mut();
    }
    let p = s.add(span(s, set, false, false));
    if p.read_unaligned() == T::from(0) {
        null_mut()
    } else {
        p.cast_mut()
    }
}

pub unsafe extern "win64" fn StrPBrkA(s: LPCSTR, set: LPCSTR) -> LPSTR {
    first_in_set(s, set)
}

pub unsafe extern "win64" fn StrPBrkW(s: LPCWSTR, set: LPCWSTR) -> LPWSTR {
    first_in_set(s, set)
}

unsafe fn move_units<T: Unit>(dst: *mut T, src: *const T, n: usize) {
    // Overlap is expected for trimming and mnemonic removal.
    std::ptr::copy(src.cast::<u8>(), dst.cast(), n * std::mem::size_of::<T>());
}

unsafe fn trim<T: Unit>(s: *mut T, set: *const T) -> BOOL {
    if s.is_null() || set.is_null() {
        return FALSE;
    }
    let start = span(s, set, true, false);
    let mut end = start + length(s.add(start), usize::MAX);
    let original = end;
    while end > start
        && !find_char(
            set,
            s.add(end - 1).read_unaligned(),
            false,
            usize::MAX,
            false,
        )
        .is_null()
    {
        end -= 1;
    }
    if start == 0 && end == original {
        return FALSE;
    }
    move_units(s, s.add(start), end - start);
    s.add(end - start).write_unaligned(T::from(0));
    TRUE
}

pub unsafe extern "win64" fn StrTrimA(s: LPSTR, set: LPCSTR) -> BOOL {
    trim(s, set)
}

pub unsafe extern "win64" fn StrTrimW(s: LPWSTR, set: LPCWSTR) -> BOOL {
    trim(s, set)
}

unsafe fn strip_mnemonic<T: Unit>(s: *mut T) -> T {
    if s.is_null() {
        return T::from(0);
    }
    let mut result = s.read_unaligned();
    let amp = find_char(s, T::from(b'&'), false, usize::MAX, false);
    if !amp.is_null() {
        let next = amp.add(1);
        let ch = next.read_unaligned();
        if ch != T::from(0) {
            if ch != T::from(b'&') {
                result = ch;
            }
            move_units(amp, next, length(next, usize::MAX) + 1);
        }
    }
    result
}

pub unsafe extern "win64" fn SHStripMneumonicA(s: LPSTR) -> u8 {
    strip_mnemonic(s)
}

pub unsafe extern "win64" fn SHStripMneumonicW(s: LPWSTR) -> u16 {
    strip_mnemonic(s)
}

// StrToInt only accepts a digit or minus sign at the start. The Ex family
// also accepts space, tab, linefeed and plus. A hexadecimal sign is ignored.
unsafe fn parse_int<T: Unit>(s: *const T, flags: u32, extended: bool) -> Option<i64> {
    if s.is_null() {
        return None;
    }
    let at = |i: usize| -> u16 { s.add(i).read_unaligned().into() };
    let mut i = 0;
    if extended {
        while matches!(at(i), 9 | 10 | 32) {
            i += 1;
        }
    }
    let negative = at(i) == 45;
    if negative || (extended && at(i) == 43) {
        i += 1;
    }
    let hex = flags & 1 != 0 && at(i) == 48 && matches!(at(i + 1), 88 | 120);
    if hex {
        i += 2;
    }
    let start = i;
    let mut value = 0i64;
    loop {
        let digit = match at(i) {
            c @ 48..=57 => c - 48,
            c @ 65..=70 if hex => c - 65 + 10,
            c @ 97..=102 if hex => c - 97 + 10,
            _ => break,
        };
        value = value
            .wrapping_mul(if hex { 16 } else { 10 })
            .wrapping_add(i64::from(digit));
        i += 1;
    }
    if i == start {
        return None;
    }
    Some(if !hex && negative {
        value.wrapping_neg()
    } else {
        value
    })
}

pub unsafe extern "win64" fn StrToIntA(s: LPCSTR) -> i32 {
    parse_int(s, 0, false).unwrap_or(0) as i32
}

pub unsafe extern "win64" fn StrToIntW(s: LPCWSTR) -> i32 {
    parse_int(s, 0, false).unwrap_or(0) as i32
}

unsafe fn store_number<T: Unit, N>(
    s: *const T,
    flags: u32,
    out: *mut N,
    convert: impl FnOnce(i64) -> N,
) -> BOOL {
    if out.is_null() {
        return FALSE;
    }
    let Some(n) = parse_int(s, flags, true) else {
        return FALSE;
    };
    out.write_unaligned(convert(n));
    TRUE
}

pub unsafe extern "win64" fn StrToIntExA(s: LPCSTR, flags: u32, out: *mut i32) -> BOOL {
    store_number(s, flags, out, |v| v as i32)
}

pub unsafe extern "win64" fn StrToIntExW(s: LPCWSTR, flags: u32, out: *mut i32) -> BOOL {
    store_number(s, flags, out, |v| v as i32)
}

pub unsafe extern "win64" fn StrToInt64ExA(s: LPCSTR, flags: u32, out: *mut i64) -> BOOL {
    store_number(s, flags, out, |v| v)
}

pub unsafe extern "win64" fn StrToInt64ExW(s: LPCWSTR, flags: u32, out: *mut i64) -> BOOL {
    store_number(s, flags, out, |v| v)
}

// Stop at the first NUL without touching the rest of a bounded guest string.
// CompareStringW requires aligned slices, so stage its input first.
unsafe fn cmp_a(a: LPCSTR, b: LPCSTR, n: i32, insensitive: bool) -> i32 {
    if a.is_null() || b.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -2;
    }
    if n == 0 {
        return 0;
    }
    let max = if n < 0 { i32::MAX as usize } else { n as usize };
    let len_a = length(a, max);
    let len_b = length(b, max);
    CompareStringA(
        GetThreadLocale(),
        insensitive as u32,
        a,
        len_a as i32,
        b,
        len_b as i32,
    ) - 2
}

unsafe fn cmp_w(a: LPCWSTR, b: LPCWSTR, n: i32, insensitive: bool) -> i32 {
    if a.is_null() || b.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -2;
    }
    if n == 0 {
        return 0;
    }
    let max = if n < 0 { i32::MAX as usize } else { n as usize };
    let a = read_wide_units_z(a, max);
    let b = read_wide_units_z(b, max);
    CompareStringW(
        GetThreadLocale(),
        insensitive as u32,
        a.as_ptr(),
        a.len() as i32,
        b.as_ptr(),
        b.len() as i32,
    ) - 2
}

pub unsafe extern "win64" fn ChrCmpIA(a: u16, b: u16) -> BOOL {
    CompareStringA(GetThreadLocale(), 1, &(a as u8), 1, &(b as u8), 1) - 2
}

pub unsafe extern "win64" fn ChrCmpIW(a: u16, b: u16) -> BOOL {
    CompareStringW(GetThreadLocale(), 1, &a, 1, &b, 1) - 2
}

pub unsafe extern "win64" fn StrCmpW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    cmp_w(a, b, -1, false)
}
pub unsafe extern "win64" fn StrCmpIW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    cmp_w(a, b, -1, true)
}
pub unsafe extern "win64" fn StrCmpNA(a: LPCSTR, b: LPCSTR, n: i32) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    cmp_a(a, b, n, false)
}
pub unsafe extern "win64" fn StrCmpNW(a: LPCWSTR, b: LPCWSTR, n: i32) -> i32 {
    cmp_w(a, b, n, false)
}
pub unsafe extern "win64" fn StrCmpNIA(a: LPCSTR, b: LPCSTR, n: i32) -> i32 {
    cmp_a(a, b, n, true)
}
pub unsafe extern "win64" fn StrCmpNIW(a: LPCWSTR, b: LPCWSTR, n: i32) -> i32 {
    cmp_w(a, b, n, true)
}
pub unsafe extern "win64" fn StrCmpCA(a: LPCSTR, b: LPCSTR) -> i32 {
    cmp_a(a, b, -1, false)
}
pub unsafe extern "win64" fn StrCmpCW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    StrCmpW(a, b)
}
pub unsafe extern "win64" fn StrCmpICA(a: LPCSTR, b: LPCSTR) -> i32 {
    cmp_a(a, b, -1, true)
}
pub unsafe extern "win64" fn StrCmpICW(a: LPCWSTR, b: LPCWSTR) -> i32 {
    StrCmpIW(a, b)
}
pub unsafe extern "win64" fn StrCmpNCA(a: LPCSTR, b: LPCSTR, n: i32) -> i32 {
    StrCmpNA(a, b, n)
}
pub unsafe extern "win64" fn StrCmpNCW(a: LPCWSTR, b: LPCWSTR, n: i32) -> i32 {
    StrCmpNW(a, b, n)
}
pub unsafe extern "win64" fn StrCmpNICA(a: LPCSTR, b: LPCSTR, n: u32) -> i32 {
    StrCmpNIA(a, b, n as i32)
}
pub unsafe extern "win64" fn StrCmpNICW(a: LPCWSTR, b: LPCWSTR, n: u32) -> i32 {
    StrCmpNIW(a, b, n as i32)
}

pub unsafe extern "win64" fn StrIsIntlEqualA(
    sensitive: BOOL,
    a: LPCSTR,
    b: LPCSTR,
    n: i32,
) -> BOOL {
    (cmp_a(a, b, n, sensitive == FALSE) == 0) as BOOL
}

pub unsafe extern "win64" fn StrIsIntlEqualW(
    sensitive: BOOL,
    a: LPCWSTR,
    b: LPCWSTR,
    n: i32,
) -> BOOL {
    (cmp_w(a, b, n, sensitive == FALSE) == 0) as BOOL
}

pub unsafe extern "win64" fn IntlStrEqWorkerA(
    sensitive: BOOL,
    a: LPCSTR,
    b: LPCSTR,
    n: i32,
) -> BOOL {
    StrIsIntlEqualA(sensitive, a, b, n)
}

pub unsafe extern "win64" fn IntlStrEqWorkerW(
    sensitive: BOOL,
    a: LPCWSTR,
    b: LPCWSTR,
    n: i32,
) -> BOOL {
    StrIsIntlEqualW(sensitive, a, b, n)
}

// StrCpyNX returns the terminator, whereas StrCpyN returns the original
// buffer. The X variants also leave the destination alone for null input.
unsafe fn copy_terminated<T: Unit>(dst: *mut T, src: *const T, cap: usize) -> *mut T {
    if dst.is_null() || cap == 0 {
        return dst;
    }
    let count = length(src, cap - 1);
    if count > 0 {
        move_units(dst, src, count);
    }
    let end = dst.add(count);
    end.write_unaligned(T::from(0));
    end
}

pub unsafe extern "win64" fn StrCpyNXA(dst: LPSTR, src: LPCSTR, cap: i32) -> LPSTR {
    if src.is_null() || cap <= 0 {
        return dst;
    }
    copy_terminated(dst, src, cap as usize)
}

pub unsafe extern "win64" fn StrCpyNXW(dst: LPWSTR, src: LPCWSTR, cap: i32) -> LPWSTR {
    if src.is_null() || cap <= 0 {
        return dst;
    }
    copy_terminated(dst, src, cap as usize)
}

pub unsafe extern "win64" fn StrCpyNW(dst: LPWSTR, src: LPCWSTR, cap: i32) -> LPWSTR {
    if cap != 0 {
        copy_terminated(dst, src, cap.max(1) as usize);
    }
    dst
}

pub unsafe extern "win64" fn StrCpyW(dst: LPWSTR, src: LPCWSTR) -> LPWSTR {
    if !dst.is_null() && !src.is_null() {
        move_units(dst, src, length(src, usize::MAX) + 1);
    }
    dst
}

pub unsafe extern "win64" fn StrCatW(dst: LPWSTR, src: LPCWSTR) -> LPWSTR {
    if !dst.is_null() && !src.is_null() {
        StrCpyW(dst.add(length(dst, usize::MAX)), src);
    }
    dst
}

// For StrNCat the limit is the available *tail* including its terminator.
// StrCatBuff counts the whole destination, including the existing prefix.
unsafe fn concatenate<T: Unit>(dst: *mut T, src: *const T, cap: i32, whole: bool) -> *mut T {
    if dst.is_null() || cap <= 0 {
        return dst;
    }
    let cap = cap as usize;
    let at = length(dst, if whole { cap } else { usize::MAX });
    let tail = if whole { cap - at } else { cap };
    if tail > 0 {
        copy_terminated(dst.add(at), src, tail);
    }
    dst
}

pub unsafe extern "win64" fn StrCatBuffA(dst: LPSTR, src: LPCSTR, cap: i32) -> LPSTR {
    concatenate(dst, src, cap, true)
}

pub unsafe extern "win64" fn StrCatBuffW(dst: LPWSTR, src: LPCWSTR, cap: i32) -> LPWSTR {
    concatenate(dst, src, cap, true)
}

pub unsafe extern "win64" fn StrNCatA(dst: LPSTR, src: LPCSTR, cap: i32) -> LPSTR {
    concatenate(dst, src, cap, false)
}

pub unsafe extern "win64" fn StrNCatW(dst: LPWSTR, src: LPCWSTR, cap: i32) -> LPWSTR {
    concatenate(dst, src, cap, false)
}

pub unsafe extern "win64" fn StrCatChainW(dst: LPWSTR, cap: u32, mut at: u32, src: LPCWSTR) -> u32 {
    if at == u32::MAX {
        at = length(dst, u32::MAX as usize) as u32;
    }
    if cap == 0 {
        return at;
    }
    if at == cap {
        at -= 1;
    }
    if !dst.is_null() && !src.is_null() && at < cap {
        let end = copy_terminated(dst.add(at as usize), src, (cap - at) as usize);
        return ((end as usize - dst as usize) / 2) as u32;
    }
    at
}

unsafe fn duplicate<T: Unit>(src: *const T) -> *mut T {
    let n = length(src, usize::MAX);
    let Some(bytes) = n
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<T>()))
    else {
        return null_mut();
    };
    let dst = crate::kernel32::memory::LocalAlloc(0, bytes).cast::<T>();
    if !dst.is_null() {
        if n != 0 {
            move_units(dst, src, n);
        }
        dst.add(n).write_unaligned(T::from(0));
    }
    dst
}

pub unsafe extern "win64" fn StrDupA(src: LPCSTR) -> LPSTR {
    duplicate(src)
}

pub unsafe extern "win64" fn StrDupW(src: LPCWSTR) -> LPWSTR {
    duplicate(src)
}

pub unsafe extern "win64" fn SHTruncateString(s: LPSTR, size: u32) -> u32 {
    use crate::kernel32::string::IsDBCSLeadByteEx;
    if s.is_null() || size == 0 {
        return 0;
    }
    let last = size as usize - 1;
    let mut i = 0;
    while i < last {
        i += if IsDBCSLeadByteEx(0, s.add(i).read()) != FALSE {
            2
        } else {
            1
        };
    }
    if i == last && IsDBCSLeadByteEx(0, s.add(i).read()) != FALSE {
        s.add(i).write(0);
        size - 1
    } else {
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};
    use std::ptr::null;

    #[test]
    fn candidate_bounds_and_reverse_end_conventions() {
        unsafe {
            let a = b"aBaBaB\0".as_ptr();
            let w = to_wide_z("aBaBaB");
            let p = w.as_ptr();
            assert_eq!(StrRChrA(a, a.add(2), b'a' as u16), a.add(2).cast_mut());
            assert_eq!(StrRChrW(p, p.add(2), b'a' as u16), p.cast_mut());
            assert_eq!(StrChrW(p, 0), p.add(6).cast_mut());
            assert!(StrChrA(a, 0).is_null());
            assert!(StrChrNW(p, b'B' as u16, 1).is_null());
            assert_eq!(
                StrRStrIA(a, a.add(3), b"ab\0".as_ptr()),
                a.add(2).cast_mut()
            );
            assert_eq!(StrRStrIA(a, a.add(2), b"ab\0".as_ptr()), a.cast_mut());
            assert!(StrRStrIA(a, a, b"ab\0".as_ptr()).is_null());
            let search = to_wide_z("bAb");
            assert_eq!(StrStrNIW(p, search.as_ptr(), 2), p.add(1).cast_mut());
            assert!(StrStrNW(p, search.as_ptr(), 2).is_null());
            assert!(StrStrW(p, [0].as_ptr()).is_null());
        }
    }

    #[test]
    fn integer_prefix_overflow_and_failed_output() {
        unsafe {
            assert_eq!(StrToIntA(b" 37\0".as_ptr()), 0);
            assert_eq!(StrToIntW(to_wide_z("-37x").as_ptr()), -37);
            let mut bytes = [0xcc; 10];
            let n = bytes.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(StrToInt64ExA(b"\t -0x100000001!\0".as_ptr(), 1, n), TRUE);
            assert_eq!(n.read_unaligned(), 0x100000001);
            assert_eq!(StrToInt64ExW(to_wide_z("0x").as_ptr(), 1, n), FALSE);
            assert_eq!(n.read_unaligned(), 0x100000001);
            assert_eq!(
                StrToInt64ExW(to_wide_z("18446744073709551615").as_ptr(), 0, n),
                TRUE
            );
            assert_eq!(n.read_unaligned(), -1);
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
            let mut n = 88;
            assert_eq!(StrToIntExA(b"+0xff\0".as_ptr(), 0, &mut n), TRUE);
            assert_eq!(n, 0);
            assert_eq!(StrToIntExA(null(), 1, &mut n), FALSE);
        }
    }

    #[test]
    fn trim_sets_and_mnemonics() {
        unsafe {
            let mut s = *b" .&Open... \0";
            let p = s.as_mut_ptr();
            assert_eq!(StrTrimA(p, b". \0".as_ptr()), TRUE);
            assert_eq!(StrTrimA(p, b". \0".as_ptr()), FALSE);
            assert_eq!(SHStripMneumonicA(p), b'O');
            assert_eq!(&s[..5], b"Open\0");
            assert_eq!(StrCSpnIA(p, b"NE\0".as_ptr()), 2);
            assert_eq!(StrPBrkA(p, b"qne\0".as_ptr()), p.add(2));
            let mut w = to_wide_z("A&&B");
            assert_eq!(SHStripMneumonicW(w.as_mut_ptr()), b'A' as u16);
            assert_eq!(from_wide(w.as_ptr()), "A&B");
            assert_eq!(StrTrimW(w.as_mut_ptr(), to_wide_z("B&A").as_ptr()), TRUE);
            assert_eq!(w[0], 0);
        }
    }

    #[test]
    fn packed_buffers_distinguish_total_and_appended_capacity() {
        unsafe {
            let mut packed = [0xccu8; 18];
            let p = packed.as_mut_ptr().add(1).cast::<u16>();
            let s = to_wide_z("abcde");
            assert_eq!(StrCpyNXW(p, s.as_ptr(), 4), p.add(3));
            assert_eq!(from_wide(p), "abc");
            assert_eq!(StrCatBuffW(p, s.as_ptr(), 5), p);
            assert_eq!(from_wide(p), "abca");
            assert_eq!(StrNCatW(p, s.as_ptr(), 3), p);
            assert_eq!(from_wide(p), "abcaab");
            assert_eq!(StrCatChainW(p, 8, u32::MAX, s.as_ptr()), 7);
            assert_eq!(from_wide(p), "abcaaba");
            assert_eq!(StrCatChainW(p, 8, 8, s.as_ptr()), 7);
            assert_eq!(StrCatChainW(p, 8, 9, s.as_ptr()), 9);
            assert_eq!((packed[0], packed[17]), (0xcc, 0xcc));
            assert_eq!(StrCmpNIW(p, to_wide_z("ABC").as_ptr(), 3), 0);
            assert_eq!(
                IntlStrEqWorkerW(FALSE, p, to_wide_z("Ab").as_ptr(), 2),
                TRUE
            );
            assert_eq!(
                IntlStrEqWorkerW(TRUE, p, to_wide_z("Ab").as_ptr(), 2),
                FALSE
            );
            assert_eq!(StrCmpNA(null(), null(), 0), 0);
            assert_eq!(StrCmpNIW(null(), null(), 1), -2);
        }
    }

    #[test]
    fn duplicates_are_local_allocations_including_null_source() {
        unsafe {
            let src = to_wide_z("café");
            let copy = StrDupW(src.as_ptr());
            assert!(!copy.is_null());
            assert_ne!(copy.cast_const(), src.as_ptr());
            assert_eq!(from_wide(copy), "café");
            assert!(crate::kernel32::memory::LocalFree(copy.cast()).is_null());
            let empty = StrDupA(null());
            assert!(!empty.is_null());
            assert_eq!(empty.read(), 0);
            assert!(crate::kernel32::memory::LocalFree(empty.cast()).is_null());
        }
    }
}
