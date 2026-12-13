//! Counted strings adapted from Wine 12.0-rc2 dlls/ntdll/{rtlstr,locale}.c.
//! Copyright (C) 1996-1998 Marcus Meissner
//! Copyright (C) 2000, 2004, 2019 Alexandre Julliard
//! Copyright (C) 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    upcase_unit, RtlAnsiStringToUnicodeString, RtlInitAnsiString, ANSI_STRING,
    STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{heap, types::NTSTATUS};
use std::{ffi::c_void, ptr};

const STATUS_NAME_TOO_LONG: NTSTATUS = 0xc0000106u32 as i32;

// Only scan as far as the longest representable counted string.
unsafe fn z_len<T: Copy + Default + PartialEq>(p: *const T, max: usize) -> Option<u16> {
    if p.is_null() {
        return Some(0);
    }
    (0..=max)
        .find(|&i| p.add(i).read_unaligned() == T::default())
        .map(|i| i as u16)
}

pub unsafe extern "win64" fn RtlInitString(dst: *mut ANSI_STRING, src: *const u8) {
    RtlInitAnsiString(dst, src);
}

pub unsafe extern "win64" fn RtlInitAnsiStringEx(
    dst: *mut ANSI_STRING,
    src: *const u8,
) -> NTSTATUS {
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(len) = z_len(src, 0xfffe) else {
        return STATUS_NAME_TOO_LONG;
    };
    dst.write_unaligned(ANSI_STRING {
        len,
        max: if src.is_null() { 0 } else { len + 1 },
        buf: src.cast_mut(),
    });
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlInitUnicodeStringEx(
    dst: *mut UNICODE_STRING,
    src: *const u16,
) -> NTSTATUS {
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(units) = z_len(src, 0x7ffe) else {
        return STATUS_NAME_TOO_LONG;
    };
    let len = units * 2;
    dst.write_unaligned(UNICODE_STRING {
        len,
        max: if src.is_null() { 0 } else { len + 2 },
        buf: src.cast_mut(),
    });
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFreeAnsiString(s: *mut ANSI_STRING) {
    if !s.is_null() {
        let buf = s.read_unaligned().buf;
        if !buf.is_null() {
            heap::free(buf.cast());
            s.cast::<u8>()
                .write_bytes(0, std::mem::size_of::<ANSI_STRING>());
        }
    }
}

pub unsafe extern "win64" fn RtlFreeOemString(s: *mut ANSI_STRING) {
    RtlFreeAnsiString(s);
}

unsafe fn output_ansi(dst: *mut ANSI_STRING) -> ANSI_STRING {
    ANSI_STRING {
        len: 0,
        max: ptr::addr_of!((*dst).max).read_unaligned(),
        buf: ptr::addr_of!((*dst).buf).read_unaligned(),
    }
}

pub unsafe extern "win64" fn RtlCopyString(dst: *mut ANSI_STRING, src: *const ANSI_STRING) {
    if dst.is_null() {
        return;
    }
    let mut len = 0;
    if !src.is_null() {
        let d = output_ansi(dst);
        let s = src.read_unaligned();
        len = s.len.min(d.max);
        if len != 0 {
            if s.buf.is_null() || d.buf.is_null() {
                return;
            }
            ptr::copy(s.buf, d.buf, len as usize);
        }
    }
    dst.cast::<u16>().write_unaligned(len);
}

unsafe fn append_ansi(dst: *mut ANSI_STRING, src: *const u8, len: u16) -> NTSTATUS {
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if len == 0 {
        return STATUS_SUCCESS;
    }
    let d = dst.read_unaligned();
    let Some(total) = d.len.checked_add(len).filter(|&n| n <= d.max) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    if src.is_null() || d.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    ptr::copy(src, d.buf.add(d.len as usize), len as usize);
    dst.cast::<u16>().write_unaligned(total);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlAppendAsciizToString(
    dst: *mut ANSI_STRING,
    src: *const u8,
) -> NTSTATUS {
    let Some(len) = z_len(src, 0xffff) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    append_ansi(dst, src, len)
}

pub unsafe extern "win64" fn RtlAppendStringToString(
    dst: *mut ANSI_STRING,
    src: *const ANSI_STRING,
) -> NTSTATUS {
    if src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    append_ansi(dst, s.buf, s.len)
}

pub unsafe extern "win64" fn RtlCopyUnicodeString(
    dst: *mut UNICODE_STRING,
    src: *const UNICODE_STRING,
) {
    if dst.is_null() {
        return;
    }
    if src.is_null() {
        dst.cast::<u16>().write_unaligned(0);
        return;
    }
    let max = ptr::addr_of!((*dst).max).read_unaligned();
    let s = src.read_unaligned();
    let n = s.len.min(max);
    if n > 0 || max >= 2 {
        let buf = ptr::addr_of!((*dst).buf).read_unaligned();
        if buf.is_null() || (n > 0 && s.buf.is_null()) {
            return;
        }
        if n > 0 {
            ptr::copy(s.buf.cast::<u8>(), buf.cast::<u8>(), n as usize);
        }
        if max - n >= 2 {
            buf.cast::<u8>()
                .add(n as usize)
                .cast::<u16>()
                .write_unaligned(0);
        }
    }
    dst.cast::<u16>().write_unaligned(n);
}

pub unsafe extern "win64" fn RtlAppendUnicodeToString(
    dst: *mut UNICODE_STRING,
    src: *const u16,
) -> NTSTATUS {
    if src.is_null() {
        return STATUS_SUCCESS;
    }
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let d = dst.read_unaligned();
    let Some(remaining) = d.max.checked_sub(d.len) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    let Some(units) = z_len(src, remaining as usize / 2) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    // Even an empty, non-null append supplies a terminator if it fits.
    if units == 0 {
        if remaining >= 2 {
            if d.buf.is_null() || d.len & 1 != 0 {
                return STATUS_INVALID_PARAMETER;
            }
            d.buf.add(d.len as usize / 2).write_unaligned(0);
        }
        return STATUS_SUCCESS;
    }
    let value = UNICODE_STRING {
        len: units * 2,
        max: units * 2,
        buf: src.cast_mut(),
    };
    RtlAppendUnicodeStringToString(dst, &value)
}

pub unsafe extern "win64" fn RtlFindCharInUnicodeString(
    flags: u32,
    text: *const UNICODE_STRING,
    set: *const UNICODE_STRING,
    pos: *mut u16,
) -> NTSTATUS {
    const STATUS_NOT_FOUND: NTSTATUS = 0xc000_0225u32 as i32;
    if flags > 3 {
        return STATUS_NOT_FOUND;
    }
    if text.is_null() || set.is_null() || pos.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let text = text.read_unaligned();
    let set = set.read_unaligned();
    let n = usize::from(text.len / 2);
    let m = usize::from(set.len / 2);
    if (n > 0 && text.buf.is_null()) || (m > 0 && set.buf.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let reverse = flags & 1 != 0;
    let invert = flags & 2 != 0;
    // A set of UTF-16 code units can contain embedded zeroes. Avoid a
    // quadratic scan for long character classes.
    let large = (m > 16).then(|| {
        let mut bits = vec![0u64; 1024];
        for i in 0..m {
            let c = set.buf.add(i).read_unaligned() as usize;
            bits[c / 64] |= 1u64 << (c % 64);
        }
        bits
    });
    for i in 0..n {
        let index = if reverse { n - 1 - i } else { i };
        let c = text.buf.add(index).read_unaligned();
        let present = match &large {
            Some(bits) => bits[c as usize / 64] & (1u64 << (c % 64)) != 0,
            None => (0..m).any(|j| set.buf.add(j).read_unaligned() == c),
        };
        if present != invert {
            // Forward matches return the byte position just after the
            // match, reverse matches the position of the match itself.
            pos.write_unaligned(((index + usize::from(!reverse)) * 2) as u16);
            return STATUS_SUCCESS;
        }
    }
    pos.write_unaligned(0);
    STATUS_NOT_FOUND
}

pub unsafe extern "win64" fn RtlAppendUnicodeStringToString(
    dst: *mut UNICODE_STRING,
    src: *const UNICODE_STRING,
) -> NTSTATUS {
    if dst.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len == 0 {
        return STATUS_SUCCESS;
    }
    let d = dst.read_unaligned();
    let Some(total) = d.len.checked_add(s.len).filter(|&n| n <= d.max) else {
        return STATUS_BUFFER_TOO_SMALL;
    };
    if s.buf.is_null() || d.buf.is_null() || (s.len | d.len) & 1 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    ptr::copy(
        s.buf.cast::<u8>(),
        d.buf.cast::<u8>().add(d.len as usize),
        s.len as usize,
    );
    if d.max - total >= 2 {
        d.buf.add(total as usize / 2).write_unaligned(0);
    }
    dst.cast::<u16>().write_unaligned(total);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlEraseUnicodeString(s: *mut UNICODE_STRING) {
    if !s.is_null() {
        let d = s.read_unaligned();
        if !d.buf.is_null() {
            d.buf.cast::<u8>().write_bytes(0, d.max as usize);
            s.cast::<u16>().write_unaligned(0);
        }
    }
}

pub unsafe extern "win64" fn RtlDuplicateUnicodeString(
    flags: u32,
    src: *const UNICODE_STRING,
    dst: *mut UNICODE_STRING,
) -> NTSTATUS {
    if src.is_null() || dst.is_null() || !matches!(flags, 0 | 1 | 3) {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len > s.max || (s.max != 0 && s.buf.is_null()) || s.len & 1 != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if s.len == 0 && flags != 3 {
        dst.write_unaligned(UNICODE_STRING {
            len: 0,
            max: 0,
            buf: ptr::null_mut(),
        });
        return STATUS_SUCCESS;
    }
    let Some(max) = s.len.checked_add(if flags == 0 { 0 } else { 2 }) else {
        return STATUS_NAME_TOO_LONG;
    };
    let buf = heap::alloc(max as usize, false).cast::<u16>();
    if buf.is_null() {
        return STATUS_NO_MEMORY;
    }
    if s.len > 0 {
        ptr::copy_nonoverlapping(s.buf.cast::<u8>(), buf.cast::<u8>(), s.len as usize);
    }
    if flags != 0 {
        buf.add(s.len as usize / 2).write_unaligned(0);
    }
    dst.write_unaligned(UNICODE_STRING {
        len: s.len,
        max,
        buf,
    });
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlCreateUnicodeString(
    dst: *mut UNICODE_STRING,
    src: *const u16,
) -> u8 {
    if dst.is_null() || src.is_null() {
        return 0;
    }
    let Some(units) = z_len(src, 0x7ffe) else {
        return 0;
    };
    let s = UNICODE_STRING {
        len: units * 2,
        max: units * 2 + 2,
        buf: src.cast_mut(),
    };
    (RtlDuplicateUnicodeString(3, &s, dst) == STATUS_SUCCESS) as u8
}

pub unsafe extern "win64" fn RtlCreateUnicodeStringFromAsciiz(
    dst: *mut UNICODE_STRING,
    src: *const u8,
) -> u8 {
    let mut ansi = ANSI_STRING {
        len: 0,
        max: 0,
        buf: ptr::null_mut(),
    };
    (RtlInitAnsiStringEx(&mut ansi, src) == STATUS_SUCCESS
        && RtlAnsiStringToUnicodeString(dst, &ansi, 1) == STATUS_SUCCESS) as u8
}

// Wine samples at most 256 WCHARs. Its implemented tests cover signature,
// controls, byte parity, null bytes and forward statistics.
pub unsafe extern "win64" fn RtlIsTextUnicode(buf: *const c_void, len: i32, tests: *mut i32) -> u8 {
    const STATISTICS: i32 = 0x02;
    const CONTROLS: i32 = 0x04;
    const SIGNATURE: i32 = 0x08;
    const REVERSE_CONTROLS: i32 = 0x40;
    const REVERSE_SIGNATURE: i32 = 0x80;
    const ODD_LENGTH: i32 = 0x200;
    const NULL_BYTES: i32 = 0x1000;
    if buf.is_null() || len < 2 {
        if !tests.is_null() {
            tests.write_unaligned(0);
        }
        return 0;
    }
    let requested = if tests.is_null() {
        -1
    } else {
        tests.read_unaligned()
    };
    let len = len as usize;
    let units = buf.cast::<u16>();
    let count = ((len - (buf.cast::<u8>().add(len - 1).read() == 0) as usize) / 2).min(256);
    let mut flags = match units.read_unaligned() {
        0xfeff => SIGNATURE,
        0xfffe => REVERSE_SIGNATURE,
        _ => 0,
    };
    if len & 1 != 0 {
        flags |= ODD_LENGTH;
    }
    let mut ascii = 0;
    for i in 0..count {
        let c = units.add(i).read_unaligned();
        if c <= 0xff {
            ascii += 1;
        }
        if c <= 0xff || c & 0xff == 0 {
            flags |= NULL_BYTES;
        }
        if matches!(c, 0 | 9 | 10 | 13 | 32 | 0x3000) {
            flags |= CONTROLS;
        }
        if matches!(c, 0 | 0x0900 | 0x0a00 | 0x0d00 | 0x2000) {
            flags |= REVERSE_CONTROLS;
        }
    }
    if ascii > count / 2 {
        flags |= STATISTICS;
    }
    flags &= requested;
    if !tests.is_null() {
        tests.write_unaligned(flags);
    }
    (flags & 0x0ff0 == 0 && flags & 0xf00f != 0) as u8
}

pub unsafe extern "win64" fn RtlUpperChar(c: u8) -> u8 {
    c.to_ascii_uppercase()
}

pub unsafe extern "win64" fn RtlUpperString(dest: *mut ANSI_STRING, src: *const ANSI_STRING) {
    if dest.is_null() || src.is_null() {
        return;
    }
    let d = output_ansi(dest);
    let s = src.read_unaligned();
    let n = s.len.min(d.max);
    if n != 0 && (s.buf.is_null() || d.buf.is_null()) {
        return;
    }
    for i in 0..n as usize {
        d.buf.add(i).write(s.buf.add(i).read().to_ascii_uppercase());
    }
    dest.cast::<u16>().write_unaligned(n);
}

unsafe fn compare_bytes(left: &ANSI_STRING, right: &ANSI_STRING, insensitive: u8) -> i32 {
    let fold = |c: u8| {
        if insensitive != 0 {
            c.to_ascii_uppercase()
        } else {
            c
        }
    };
    for i in 0..left.len.min(right.len) as usize {
        let a = fold(left.buf.add(i).read()) as i8;
        let b = fold(right.buf.add(i).read()) as i8;
        if a != b {
            return i32::from(a) - i32::from(b);
        }
    }
    i32::from(left.len) - i32::from(right.len)
}

pub unsafe extern "win64" fn RtlCompareString(
    a: *const ANSI_STRING,
    b: *const ANSI_STRING,
    insensitive: u8,
) -> i32 {
    compare_bytes(&a.read_unaligned(), &b.read_unaligned(), insensitive)
}

pub unsafe extern "win64" fn RtlEqualString(
    a: *const ANSI_STRING,
    b: *const ANSI_STRING,
    insensitive: u8,
) -> u8 {
    let (a, b) = (a.read_unaligned(), b.read_unaligned());
    (a.len == b.len && compare_bytes(&a, &b, insensitive) == 0) as u8
}

pub unsafe extern "win64" fn RtlPrefixString(
    prefix: *const ANSI_STRING,
    value: *const ANSI_STRING,
    insensitive: u8,
) -> u8 {
    let (prefix, mut value) = (prefix.read_unaligned(), value.read_unaligned());
    if prefix.len > value.len {
        return 0;
    }
    value.len = prefix.len;
    (compare_bytes(&prefix, &value, insensitive) == 0) as u8
}

pub unsafe extern "win64" fn RtlCompareUnicodeStrings(
    a: *const u16,
    a_len: usize,
    b: *const u16,
    b_len: usize,
    insensitive: u8,
) -> i32 {
    let fold = |c| if insensitive != 0 { upcase_unit(c) } else { c };
    for i in 0..a_len.min(b_len) {
        let ca = fold(a.add(i).read_unaligned());
        let cb = fold(b.add(i).read_unaligned());
        if ca != cb {
            return i32::from(ca) - i32::from(cb);
        }
    }
    a_len.wrapping_sub(b_len) as i32
}

pub unsafe extern "win64" fn RtlCompareUnicodeString(
    a: *const UNICODE_STRING,
    b: *const UNICODE_STRING,
    insensitive: u8,
) -> i32 {
    let (a, b) = (a.read_unaligned(), b.read_unaligned());
    RtlCompareUnicodeStrings(
        a.buf,
        a.len as usize / 2,
        b.buf,
        b.len as usize / 2,
        insensitive,
    )
}

pub unsafe extern "win64" fn RtlEqualUnicodeString(
    a: *const UNICODE_STRING,
    b: *const UNICODE_STRING,
    insensitive: u8,
) -> u8 {
    (a.cast::<u16>().read_unaligned() == b.cast::<u16>().read_unaligned()
        && RtlCompareUnicodeString(a, b, insensitive) == 0) as u8
}

pub unsafe extern "win64" fn RtlPrefixUnicodeString(
    prefix: *const UNICODE_STRING,
    value: *const UNICODE_STRING,
    insensitive: u8,
) -> u8 {
    let (a, b) = (prefix.read_unaligned(), value.read_unaligned());
    let n = a.len as usize / 2;
    (a.len <= b.len && RtlCompareUnicodeStrings(a.buf, n, b.buf, n, insensitive) == 0) as u8
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeChar(c: u16) -> u16 {
    upcase_unit(c)
}

pub unsafe extern "win64" fn RtlDowncaseUnicodeChar(c: u16) -> u16 {
    if let Some(mapped) = super::language::case_unit(c, false) {
        return mapped;
    }
    char::from_u32(c as u32)
        .and_then(|c| {
            let mut mapped = c.to_lowercase();
            let first = mapped.next()?;
            if mapped.next().is_some() {
                return None;
            }
            u16::try_from(first as u32).ok()
        })
        .unwrap_or(c)
}

unsafe fn map_unicode(
    dest: *mut UNICODE_STRING,
    src: *const UNICODE_STRING,
    alloc: u8,
    upper: bool,
) -> NTSTATUS {
    if dest.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len & 1 != 0 || (s.len != 0 && s.buf.is_null()) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut d = if alloc != 0 {
        let buf = heap::alloc(s.len as usize, false).cast::<u16>();
        if buf.is_null() {
            return STATUS_NO_MEMORY;
        }
        UNICODE_STRING {
            buf,
            len: 0,
            max: s.len,
        }
    } else {
        let d = super::output_unicode(dest);
        if d.max < s.len {
            return STATUS_BUFFER_OVERFLOW;
        }
        if s.len != 0 && d.buf.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        d
    };
    for i in 0..s.len as usize / 2 {
        let c = s.buf.add(i).read_unaligned();
        d.buf.add(i).write_unaligned(if upper {
            upcase_unit(c)
        } else {
            RtlDowncaseUnicodeChar(c)
        });
    }
    d.len = s.len;
    dest.write_unaligned(d);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeString(
    dest: *mut UNICODE_STRING,
    src: *const UNICODE_STRING,
    alloc: u8,
) -> NTSTATUS {
    map_unicode(dest, src, alloc, true)
}

pub unsafe extern "win64" fn RtlDowncaseUnicodeString(
    dest: *mut UNICODE_STRING,
    src: *const UNICODE_STRING,
    alloc: u8,
) -> NTSTATUS {
    map_unicode(dest, src, alloc, false)
}

pub unsafe extern "win64" fn RtlHashUnicodeString(
    src: *const UNICODE_STRING,
    insensitive: u8,
    algorithm: u32,
    hash: *mut u32,
) -> NTSTATUS {
    if src.is_null() || hash.is_null() || algorithm > 1 {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len != 0 && s.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut h = 0u32;
    for i in 0..s.len as usize / 2 {
        let c = s.buf.add(i).read_unaligned();
        let folded = if insensitive != 0 { upcase_unit(c) } else { c };
        h = h.wrapping_mul(65599).wrapping_add(u32::from(folded));
    }
    hash.write_unaligned(h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlGUIDFromString(
    src: *const UNICODE_STRING,
    out: *mut crate::types::GUID,
) -> NTSTATUS {
    if src.is_null() || out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.buf.is_null() || s.len != 76 {
        return STATUS_INVALID_PARAMETER;
    }
    let mut bytes = [0u8; 16];
    let mut n = 0;
    for i in 0..38 {
        let unit = s.buf.add(i).read_unaligned();
        let expected = match i {
            0 => Some(b'{'),
            9 | 14 | 19 | 24 => Some(b'-'),
            37 => Some(b'}'),
            _ => None,
        };
        if let Some(ch) = expected {
            if unit != u16::from(ch) {
                return STATUS_INVALID_PARAMETER;
            }
        } else {
            let Some(digit) = char::from_u32(unit as u32).and_then(|c| c.to_digit(16)) else {
                return STATUS_INVALID_PARAMETER;
            };
            bytes[n / 2] = (bytes[n / 2] << 4) | digit as u8;
            n += 1;
        }
    }
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
    out.cast::<[u8; 16]>().write_unaligned(bytes);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlStringFromGUID(
    guid: *const crate::types::GUID,
    out: *mut UNICODE_STRING,
) -> NTSTATUS {
    if guid.is_null() || out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let g = guid.read_unaligned();
    let [a, b, c, d, e, f, h, i] = g.data4;
    let text = format!(
        "{{{:08X}-{:04X}-{:04X}-{a:02X}{b:02X}-{c:02X}{d:02X}{e:02X}{f:02X}{h:02X}{i:02X}}}",
        g.data1, g.data2, g.data3
    );
    let data = crate::strings::to_wide_z(&text);
    if RtlCreateUnicodeString(out, data.as_ptr()) == 0 {
        out.write_unaligned(UNICODE_STRING {
            len: 0,
            max: 0,
            buf: ptr::null_mut(),
        });
        return STATUS_NO_MEMORY;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::RtlFreeUnicodeString;
    use crate::strings::to_wide_z;

    fn descriptor(text: &[u16]) -> UNICODE_STRING {
        let len = (text.len() * 2) as u16;
        UNICODE_STRING {
            len,
            max: len,
            buf: text.as_ptr().cast_mut(),
        }
    }

    #[test]
    fn counted_find_copy_append_preserve_offsets_and_odd_trailing_bytes() {
        unsafe {
            let mut raw = [0xccu8; 11];
            let buf = raw.as_mut_ptr().add(1).cast::<u16>();
            let mut dst = UNICODE_STRING {
                len: 0,
                max: 9,
                buf,
            };
            let value = [65u16, 0, 66, 65];
            let src = UNICODE_STRING {
                len: 8,
                max: 8,
                buf: value.as_ptr().cast_mut(),
            };
            let set = UNICODE_STRING {
                len: 2,
                max: 2,
                buf: value.as_ptr().cast_mut(),
            };
            RtlCopyUnicodeString(&mut dst, &src);
            assert_eq!(dst.len, 8);
            assert_eq!(&raw[9..], &[0xcc, 0xcc]);
            let mut pos = 0xaaaau16;
            for (flag, offset) in [(0, 2), (1, 6), (2, 4), (3, 4)] {
                assert_eq!(
                    RtlFindCharInUnicodeString(flag, &dst, &set, &mut pos),
                    STATUS_SUCCESS
                );
                assert_eq!(pos, offset);
            }
            assert_eq!(
                RtlFindCharInUnicodeString(8, &dst, &set, &mut pos) as u32,
                0xc0000225
            );
            assert_eq!(pos, 4);
            let before = raw;
            assert_eq!(
                RtlAppendUnicodeToString(&mut dst, value.as_ptr()),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(raw, before);
            RtlCopyUnicodeString(&mut dst, ptr::null());
            assert_eq!(dst.len, 0);
            assert_eq!(raw, before);
            assert_eq!(
                RtlAppendUnicodeToString(&mut dst, value.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(dst.len, 2);
            assert_eq!(buf.add(1).read_unaligned(), 0);
            assert_eq!(
                RtlFindCharInUnicodeString(2, &dst, &set, &mut pos) as u32,
                0xc0000225
            );
            assert_eq!(pos, 0);
            assert_eq!(raw[0], 0xcc);
        }
    }

    #[test]
    fn hash_counts_nuls_and_folds_one_wchar_at_a_time() {
        unsafe {
            let mut odd = [0x91u8; 6];
            let hash = odd.as_mut_ptr().add(1).cast::<u32>();
            for (text, fold, expected) in [
                ("Test\01", 0, 0x3280_3083),
                ("test", 0, 0x4745_d132),
                ("tést", 1, 0xa789_bfb6),
            ] {
                let data: Vec<_> = text.encode_utf16().collect();
                assert_eq!(
                    RtlHashUnicodeString(&descriptor(&data), fold, 1, hash),
                    STATUS_SUCCESS
                );
                assert_eq!(hash.read_unaligned(), expected);
            }
            assert_eq!((odd[0], odd[5]), (0x91, 0x91));
            let data = [0xd800u16, 0x00df, 0x00e9];
            assert_eq!(
                RtlHashUnicodeString(&descriptor(&data), 1, 2, hash),
                STATUS_INVALID_PARAMETER
            );
            let mut upper = descriptor(&[]);
            assert_eq!(
                RtlUpcaseUnicodeString(&mut upper, &descriptor(&data), 1),
                STATUS_SUCCESS
            );
            assert_eq!((upper.len, upper.max), (6, 6));
            assert_eq!(
                crate::strings::read_wide_slice(upper.buf, 3),
                [0xd800, 0x00df, 0x00c9]
            );
            assert_eq!(RtlEqualUnicodeString(&upper, &descriptor(&data), 1), 1);
            assert_eq!(RtlCompareUnicodeString(&upper, &descriptor(&data), 0), -32);
            assert_eq!(
                RtlPrefixUnicodeString(&descriptor(&data[..2]), &upper, 0),
                1
            );
            let in_place = std::ptr::addr_of_mut!(upper);
            assert_eq!(
                RtlDowncaseUnicodeString(in_place, in_place, 0),
                STATUS_SUCCESS
            );
            assert_eq!(RtlEqualUnicodeString(&upper, &descriptor(&data), 0), 1);
            RtlFreeUnicodeString(&mut upper);
        }
    }

    #[test]
    fn counted_append_and_duplicate_do_not_require_terminators() {
        unsafe {
            let mut storage = [0xa5u8; 10];
            let mut descriptor_bytes = [0u8; 17];
            let d = descriptor_bytes
                .as_mut_ptr()
                .add(1)
                .cast::<UNICODE_STRING>();
            d.write_unaligned(UNICODE_STRING {
                len: 0,
                max: 8,
                buf: storage.as_mut_ptr().add(1).cast(),
            });
            let input = [0x61u16, 0x62];
            let s = descriptor(&input);
            assert_eq!(RtlAppendUnicodeStringToString(d, &s), STATUS_SUCCESS);
            assert_eq!(&storage[1..7], &[97, 0, 98, 0, 0, 0]);
            assert_eq!(RtlAppendUnicodeStringToString(d, &s), STATUS_SUCCESS);
            assert_eq!(
                RtlAppendUnicodeStringToString(d, &s),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            let mut copy = descriptor(&[]);
            assert_eq!(
                RtlDuplicateUnicodeString(2, d, &mut copy),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlDuplicateUnicodeString(1, d, &mut copy), STATUS_SUCCESS);
            assert_eq!((copy.len, copy.max), (8, 10));
            assert_eq!(copy.buf.add(4).read_unaligned(), 0);
            RtlEraseUnicodeString(d);
            assert_eq!(&storage[1..9], &[0u8; 8]);
            assert_eq!(crate::strings::from_wide(copy.buf), "abab");
            RtlFreeUnicodeString(&mut copy);
            let too_long = vec![1u16; 32768];
            assert_eq!(
                RtlInitUnicodeStringEx(d, too_long.as_ptr()),
                STATUS_NAME_TOO_LONG
            );
            assert_eq!(d.read_unaligned().len, 0);
        }
    }

    #[test]
    fn ansi_counted_conversions_and_text_detection() {
        unsafe {
            let mut a = ANSI_STRING {
                len: 0,
                max: 0,
                buf: ptr::null_mut(),
            };
            assert_eq!(
                RtlInitAnsiStringEx(&mut a, b"Abc\0".as_ptr()),
                STATUS_SUCCESS
            );
            let mut out = [0xceu8; 6];
            let mut d = ANSI_STRING {
                len: 0,
                max: 4,
                buf: out.as_mut_ptr().add(1),
            };
            RtlUpperString(&mut d, &a);
            assert_eq!(RtlCompareString(&d, &a, 0), -32);
            assert_eq!(RtlEqualString(&d, &a, 1), 1);
            assert_eq!(
                RtlAppendAsciizToString(&mut d, b"d\0".as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(RtlPrefixString(&a, &d, 1), 1);
            assert_eq!(RtlAppendStringToString(&mut d, &a), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(&out, b"\xceABCd\xce");
            let mut flags = 8;
            assert_eq!(
                RtlIsTextUnicode([0xfeffu16, 97].as_ptr().cast(), 4, &mut flags),
                1
            );
            assert_eq!(flags, 8);
            assert_eq!(RtlIsTextUnicode(ptr::null(), 0, &mut flags), 0);
            assert_eq!(flags, 0);
        }
    }

    #[test]
    fn guid_round_trip_preserves_wire_endianness() {
        unsafe {
            let mut data = to_wide_z("{01020304-0506-0708-090a-0b0c0d0e0f10}");
            let s = descriptor(&data[..38]);
            let mut raw = [0u8; 18];
            let guid = raw.as_mut_ptr().add(1).cast();
            assert_eq!(RtlGUIDFromString(&s, guid), STATUS_SUCCESS);
            assert_eq!(
                &raw[1..17],
                &[4, 3, 2, 1, 6, 5, 8, 7, 9, 10, 11, 12, 13, 14, 15, 16]
            );
            let mut formatted = descriptor(&[]);
            assert_eq!(RtlStringFromGUID(guid, &mut formatted), STATUS_SUCCESS);
            assert_eq!((formatted.len, formatted.max), (76, 78));
            assert_eq!(
                crate::strings::from_wide(formatted.buf),
                "{01020304-0506-0708-090A-0B0C0D0E0F10}"
            );
            RtlFreeUnicodeString(&mut formatted);
            data[9] = b':' as u16;
            assert_eq!(RtlGUIDFromString(&s, guid), STATUS_INVALID_PARAMETER);
        }
    }
}
