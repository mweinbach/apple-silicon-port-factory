//! RTL conversions for the guest ANSI and OEM code pages.
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{locale.c,locale_private.h,rtlstr.c}.
//! Copyright (C) 1996-1998 Marcus Meissner
//! Copyright (C) 2000, 2004, 2019, 2022 Alexandre Julliard
//! Copyright (C) 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    language::Codec, upcase_unit, ANSI_STRING, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{heap, types::NTSTATUS};
use std::ptr;

// The default remains UTF-8 until RtlResetRtlTranslations selects a table.
const _: () = assert!(crate::strings::ACP == 65001);
const STATUS_SOME_NOT_MAPPED: NTSTATUS = 0x107;
const STATUS_INVALID_PARAMETER_2: NTSTATUS = 0xc000_00f0u32 as i32;
const STATUS_INVALID_PARAMETER_4: NTSTATUS = 0xc000_00f2u32 as i32;
const STATUS_INVALID_PARAMETER_5: NTSTATUS = 0xc000_00f3u32 as i32;

// Windows consumes a different number of bytes on malformed input than
// std::str::from_utf8. For example ED A0 80 produces two replacements.
// Only read bytes belonging to the current scalar, even for the uncounted
// RtlAnsiCharToUnicodeChar interface.
unsafe fn next_utf8(src: *const u8, available: usize) -> (Option<char>, usize) {
    let lead = src.read();
    let width = match lead {
        0..=0x7f => return (Some(lead as char), 1),
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return (None, 1),
    };
    if available < width {
        return (None, available);
    }
    let mut scalar = (lead & (0x7f >> width)) as u32;
    for i in 1..width {
        let byte = src.add(i).read();
        if byte & 0xc0 != 0x80 {
            return (None, i);
        }
        scalar = scalar << 6 | u32::from(byte & 0x3f);
        match width - i {
            3 if scalar < 0x10 => return (None, i + 1),
            2 if scalar >= 0x4400 => return (None, i),
            2 if scalar < 0x20 || (0x360..=0x37f).contains(&scalar) => return (None, i + 1),
            _ => {}
        }
    }
    (char::from_u32(scalar), width)
}

pub unsafe extern "win64" fn RtlAnsiCharToUnicodeChar(cursor: *mut *const u8) -> u16 {
    if cursor.is_null() {
        return 0;
    }
    let src = cursor.read_unaligned();
    if src.is_null() {
        return 0;
    }
    if let Some((unit, used)) = super::language::ansi_char(src) {
        cursor.write_unaligned(src.add(used));
        return unit;
    }
    let (scalar, used) = next_utf8(src, 4);
    cursor.write_unaligned(src.add(used));
    scalar.unwrap_or(char::REPLACEMENT_CHARACTER) as u16
}

// Capacities and returned lengths are in bytes, including for UTF-16.
// A null destination requests sizing without creating an intermediate buffer.
unsafe fn to_utf16(dst: *mut u16, capacity: u32, src: *const u8, len: u32) -> (NTSTATUS, u32) {
    let limit = if dst.is_null() {
        usize::MAX
    } else {
        capacity as usize / 2
    };
    let mut offset = 0;
    let mut written = 0usize;
    let mut status = STATUS_SUCCESS;
    while offset < len as usize {
        if written == limit {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        let (scalar, used) = next_utf8(src.add(offset), len as usize - offset);
        offset += used;
        let scalar = scalar.unwrap_or_else(|| {
            status = STATUS_SOME_NOT_MAPPED;
            char::REPLACEMENT_CHARACTER
        });
        if dst.is_null() {
            written += scalar.len_utf16();
            continue;
        }
        for &unit in scalar.encode_utf16(&mut [0; 2]).iter() {
            // A lone remaining slot receives the high surrogate, then
            // STATUS_BUFFER_TOO_SMALL, even if this is the last input scalar.
            if written == limit {
                return (STATUS_BUFFER_TOO_SMALL, (written * 2) as u32);
            }
            dst.add(written).write_unaligned(unit);
            written += 1;
        }
    }
    (status, (written * 2) as u32)
}

unsafe fn to_utf8(
    dst: *mut u8,
    capacity: u32,
    src: *const u16,
    len: u32,
    upper: bool,
) -> (NTSTATUS, u32) {
    let mut written = 0usize;
    let mut status = STATUS_SUCCESS;
    let units = (0..len as usize / 2).map(|i| {
        let ch = src.add(i).read_unaligned();
        if upper {
            upcase_unit(ch)
        } else {
            ch
        }
    });
    for scalar in char::decode_utf16(units) {
        let scalar = scalar.unwrap_or_else(|_| {
            status = STATUS_SOME_NOT_MAPPED;
            char::REPLACEMENT_CHARACTER
        });
        let size = scalar.len_utf8();
        if !dst.is_null() {
            if written + size > capacity as usize {
                status = STATUS_BUFFER_TOO_SMALL;
                break;
            }
            let mut scratch = [0u8; 4];
            let bytes = scalar.encode_utf8(&mut scratch).as_bytes();
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst.add(written), size);
        }
        written += size;
    }
    (status, written as u32)
}

pub unsafe extern "win64" fn RtlUTF8ToUnicodeN(
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    if src.is_null() {
        return STATUS_INVALID_PARAMETER_4;
    }
    if written.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (status, size) = to_utf16(dst, capacity, src, bytes);
    written.write_unaligned(size);
    status
}

pub unsafe extern "win64" fn RtlUnicodeToUTF8N(
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    if src.is_null() {
        return STATUS_INVALID_PARAMETER_4;
    }
    if written.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !dst.is_null() && bytes & 1 != 0 {
        return STATUS_INVALID_PARAMETER_5;
    }
    let (status, size) = to_utf8(dst, capacity, src, bytes, false);
    written.write_unaligned(size);
    status
}

// Code-page conversions report a successful prefix. The explicit UTF-8
// APIs above always use UTF-8 and expose the full conversion status.
unsafe fn page_to_wide(
    codec: Option<&Codec>,
    dst: *mut u16,
    capacity: u32,
    src: *const u8,
    bytes: u32,
) -> u32 {
    match codec {
        Some(codec) => codec.decode(dst, capacity, src, bytes),
        None => to_utf16(dst, capacity, src, bytes).1,
    }
}

unsafe fn wide_to_page(
    codec: Option<&Codec>,
    dst: *mut u8,
    capacity: u32,
    src: *const u16,
    bytes: u32,
    upper: bool,
) -> (NTSTATUS, u32) {
    match codec {
        Some(codec) => (
            STATUS_SUCCESS,
            codec.encode(dst, capacity, src, bytes, upper),
        ),
        None => to_utf8(dst, capacity, src, bytes, upper),
    }
}

unsafe fn decode_n(
    oem: bool,
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    if (src.is_null() && bytes != 0) || (dst.is_null() && capacity != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let size = if capacity == 0 {
        0
    } else {
        page_to_wide(Codec::new(oem).as_ref(), dst, capacity, src, bytes)
    };
    if !written.is_null() {
        written.write_unaligned(size);
    }
    STATUS_SUCCESS
}

unsafe fn encode_n(
    oem: bool,
    upper: bool,
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    if (src.is_null() && bytes != 0) || (dst.is_null() && capacity != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let codec = Codec::new(oem);
    let (status, size) = if capacity == 0 {
        if upper && codec.is_none() && bytes >= 2 {
            (STATUS_BUFFER_TOO_SMALL, 0)
        } else {
            (STATUS_SUCCESS, 0)
        }
    } else {
        wide_to_page(codec.as_ref(), dst, capacity, src, bytes, upper)
    };
    if !written.is_null() {
        written.write_unaligned(size);
    }
    if upper {
        status
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn RtlMultiByteToUnicodeN(
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    decode_n(false, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlUnicodeToMultiByteN(
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode_n(false, false, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeToMultiByteN(
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode_n(false, true, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlOemToUnicodeN(
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    decode_n(true, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlUnicodeToOemN(
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode_n(true, false, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeToOemN(
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode_n(true, true, dst, capacity, written, src, bytes)
}

pub unsafe extern "win64" fn RtlMultiByteToUnicodeSize(
    size: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    if size.is_null() || (src.is_null() && bytes != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    size.write_unaligned(page_to_wide(
        Codec::new(false).as_ref(),
        ptr::null_mut(),
        0,
        src,
        bytes,
    ));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlUnicodeToMultiByteSize(
    size: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    if size.is_null() || (src.is_null() && bytes != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    size.write_unaligned(
        wide_to_page(
            Codec::new(false).as_ref(),
            ptr::null_mut(),
            0,
            src,
            bytes,
            false,
        )
        .1,
    );
    STATUS_SUCCESS
}

unsafe fn counted_page_size(oem: bool, src: *const ANSI_STRING) -> u32 {
    if src.is_null() {
        return 0;
    }
    let s = src.read_unaligned();
    if s.len != 0 && s.buf.is_null() {
        return 0;
    }
    page_to_wide(
        Codec::new(oem).as_ref(),
        ptr::null_mut(),
        0,
        s.buf,
        s.len.into(),
    ) + 2
}

unsafe fn counted_wide_size(oem: bool, src: *const UNICODE_STRING) -> u32 {
    if src.is_null() {
        return 0;
    }
    let s = src.read_unaligned();
    if s.len != 0 && s.buf.is_null() {
        return 0;
    }
    wide_to_page(
        Codec::new(oem).as_ref(),
        ptr::null_mut(),
        0,
        s.buf,
        s.len.into(),
        false,
    )
    .1 + 1
}

unsafe fn counted_to_wide(
    oem: bool,
    dst: *mut UNICODE_STRING,
    src: *const ANSI_STRING,
    allocate: u8,
) -> NTSTATUS {
    if dst.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len != 0 && s.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let codec = Codec::new(oem);
    let need = page_to_wide(codec.as_ref(), ptr::null_mut(), 0, s.buf, s.len.into()) + 2;
    if need > u16::MAX as u32 {
        return STATUS_INVALID_PARAMETER_2;
    }
    let len = need as u16 - 2;
    ptr::addr_of_mut!((*dst).len).write_unaligned(len);
    let buf = if allocate != 0 {
        let p = heap::alloc(need as usize, false).cast::<u16>();
        ptr::addr_of_mut!((*dst).max).write_unaligned(need as u16);
        ptr::addr_of_mut!((*dst).buf).write_unaligned(p);
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        p
    } else {
        let d = dst.read_unaligned();
        if d.max < need as u16 {
            return STATUS_BUFFER_OVERFLOW;
        }
        if d.buf.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        d.buf
    };
    page_to_wide(codec.as_ref(), buf, len.into(), s.buf, s.len.into());
    buf.add(len as usize / 2).write_unaligned(0);
    STATUS_SUCCESS
}

unsafe fn counted_to_bytes(
    oem: bool,
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
    upper: bool,
    terminated: bool,
) -> NTSTATUS {
    if dst.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = src.read_unaligned();
    if s.len != 0 && s.buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let codec = Codec::new(oem);
    let bytes = wide_to_page(
        codec.as_ref(),
        ptr::null_mut(),
        0,
        s.buf,
        s.len.into(),
        upper,
    )
    .1;
    let need = bytes + u32::from(terminated);
    if need > u16::MAX as u32 {
        return STATUS_INVALID_PARAMETER_2;
    }
    let mut len = bytes as u16;
    ptr::addr_of_mut!((*dst).len).write_unaligned(len);
    let mut status = STATUS_SUCCESS;
    let buf = if allocate != 0 {
        let p = heap::alloc(need as usize, false).cast::<u8>();
        ptr::addr_of_mut!((*dst).max).write_unaligned(need as u16);
        ptr::addr_of_mut!((*dst).buf).write_unaligned(p);
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        p
    } else {
        let d = dst.read_unaligned();
        if d.max < need as u16 {
            if d.max == 0 && terminated {
                return STATUS_BUFFER_OVERFLOW;
            }
            status = STATUS_BUFFER_OVERFLOW;
            len = d.max - u16::from(terminated);
            ptr::addr_of_mut!((*dst).len).write_unaligned(len);
            if d.max == 0 {
                return status;
            }
        }
        if d.buf.is_null() && need != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        d.buf
    };
    if len != 0 {
        let (_, used) = wide_to_page(codec.as_ref(), buf, len.into(), s.buf, s.len.into(), upper);
        // Never include uninitialized bytes if the last encoded character
        // cannot fit in a caller-provided buffer.
        len = used as u16;
        ptr::addr_of_mut!((*dst).len).write_unaligned(len);
    }
    if terminated {
        buf.add(len as usize).write(0);
    }
    status
}

pub unsafe extern "win64" fn RtlAnsiStringToUnicodeSize(src: *const ANSI_STRING) -> u32 {
    counted_page_size(false, src)
}

pub unsafe extern "win64" fn RtlUnicodeStringToAnsiSize(src: *const UNICODE_STRING) -> u32 {
    counted_wide_size(false, src)
}

pub unsafe extern "win64" fn RtlAnsiStringToUnicodeString(
    dst: *mut UNICODE_STRING,
    src: *const ANSI_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_wide(false, dst, src, allocate)
}

pub unsafe extern "win64" fn RtlUnicodeStringToAnsiString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_bytes(false, dst, src, allocate, false, true)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeStringToAnsiString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_bytes(false, dst, src, allocate, true, true)
}

pub unsafe extern "win64" fn RtlOemStringToUnicodeSize(src: *const ANSI_STRING) -> u32 {
    counted_page_size(true, src)
}

pub unsafe extern "win64" fn RtlUnicodeStringToOemSize(src: *const UNICODE_STRING) -> u32 {
    counted_wide_size(true, src)
}

pub unsafe extern "win64" fn RtlOemStringToUnicodeString(
    dst: *mut UNICODE_STRING,
    src: *const ANSI_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_wide(true, dst, src, allocate)
}

pub unsafe extern "win64" fn RtlUnicodeStringToOemString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_bytes(true, dst, src, allocate, false, true)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeStringToOemString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_bytes(true, dst, src, allocate, true, true)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeStringToCountedOemString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    counted_to_bytes(true, dst, src, allocate, true, false)
}

pub use self::RtlAnsiStringToUnicodeSize as RtlxAnsiStringToUnicodeSize;
pub use self::RtlOemStringToUnicodeSize as RtlxOemStringToUnicodeSize;
pub use self::RtlUnicodeStringToAnsiSize as RtlxUnicodeStringToAnsiSize;
pub use self::RtlUnicodeStringToOemSize as RtlxUnicodeStringToOemSize;

// These APIs return RtlEqualString's comparison result on successful
// conversions, or the conversion's NTSTATUS on failure.
pub unsafe extern "win64" fn RtlEqualComputerName(
    left: *const UNICODE_STRING,
    right: *const UNICODE_STRING,
) -> NTSTATUS {
    let mut a = ANSI_STRING {
        len: 0,
        max: 0,
        buf: ptr::null_mut(),
    };
    let mut b = ANSI_STRING {
        len: 0,
        max: 0,
        buf: ptr::null_mut(),
    };
    let mut status = RtlUpcaseUnicodeStringToOemString(&mut a, left, 1);
    if status == STATUS_SUCCESS {
        status = RtlUpcaseUnicodeStringToOemString(&mut b, right, 1);
        if status == STATUS_SUCCESS {
            status = super::RtlEqualString(&a, &b, 0).into();
            super::RtlFreeOemString(&mut b);
        }
        super::RtlFreeOemString(&mut a);
    }
    status
}

pub use self::RtlEqualComputerName as RtlEqualDomainName;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn utf8_size_and_truncation_count_individual_wchars() {
        unsafe {
            let text = "aé🚀\0".as_bytes();
            let p = text.as_ptr();
            let mut out = [0xcdu8; 12];
            let wide = out.as_mut_ptr().add(1).cast::<u16>();
            let mut bytes = [0xcdu8; 6];
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            for (len, units) in [0, 1, 2, 2, 3, 3, 3, 4, 5].into_iter().enumerate() {
                let expect = if matches!(len, 2 | 4..=6) {
                    STATUS_SOME_NOT_MAPPED
                } else {
                    STATUS_SUCCESS
                };
                assert_eq!(
                    RtlUTF8ToUnicodeN(null_mut(), 0, count, p, len as u32),
                    expect
                );
                assert_eq!(count.read_unaligned(), 2 * units);
            }
            for cap in 0..=10 {
                out.fill(0xcd);
                let expect = if cap < 10 {
                    STATUS_BUFFER_TOO_SMALL
                } else {
                    STATUS_SUCCESS
                };
                assert_eq!(
                    RtlUTF8ToUnicodeN(wide, cap, count, p, text.len() as u32),
                    expect
                );
                let written = (cap & !1) as usize;
                assert_eq!(count.read_unaligned(), written as u32);
                let actual: Vec<_> = (0..written / 2)
                    .map(|i| wide.add(i).read_unaligned())
                    .collect();
                assert_eq!(
                    actual,
                    [b'a' as u16, 0xe9, 0xd83d, 0xde80, 0][..written / 2]
                );
                assert!(out[written + 1..].iter().all(|&byte| byte == 0xcd));
            }
            assert_eq!((bytes[0], bytes[5], out[0]), (0xcd, 0xcd, 0xcd));
            let mut dst = [0x55u8; 10];
            for cap in 0..=8 {
                dst.fill(0x55);
                let expect = if cap < 8 {
                    STATUS_BUFFER_TOO_SMALL
                } else {
                    STATUS_SUCCESS
                };
                assert_eq!(
                    RtlUnicodeToUTF8N(dst.as_mut_ptr(), cap, count, wide, 10),
                    expect
                );
                let used = [0, 1, 1, 3, 3, 3, 3, 7, 8][cap as usize];
                assert_eq!(count.read_unaligned(), used as u32);
                assert_eq!(dst[..used], text[..used]);
                assert!(dst[used..].iter().all(|&b| b == 0x55));
            }
        }
    }

    #[test]
    fn malformed_input_and_parameter_precedence_match_nt() {
        unsafe {
            let mut out = [0u16; 8];
            let mut size = 123;
            let bad = b"\xed\xa0\x80-\xf0\x80\x80\xad";
            assert_eq!(
                RtlUTF8ToUnicodeN(null_mut(), 0, null_mut(), null(), 0),
                STATUS_INVALID_PARAMETER_4
            );
            assert_eq!(
                RtlUTF8ToUnicodeN(null_mut(), 0, null_mut(), bad.as_ptr(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlUnicodeToUTF8N(null_mut(), 0, &mut size, null(), 0),
                STATUS_INVALID_PARAMETER_4
            );
            assert_eq!(size, 123);
            assert_eq!(
                RtlUTF8ToUnicodeN(out.as_mut_ptr(), 16, &mut size, bad.as_ptr(), 8),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(size, 12);
            assert_eq!(out, [0xfffd, 0xfffd, 45, 0xfffd, 0xfffd, 0xfffd, 0, 0]);
            let input = [0xd800u16, 0x61, 0xdc00];
            let mut bytes = [0xaau8; 9];
            assert_eq!(
                RtlUnicodeToUTF8N(bytes.as_mut_ptr(), 9, &mut size, input.as_ptr(), 5),
                STATUS_INVALID_PARAMETER_5
            );
            assert_eq!(size, 12);
            assert_eq!(
                RtlUnicodeToUTF8N(null_mut(), 0, &mut size, input.as_ptr(), 5),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(size, 4);
            assert_eq!(
                RtlUnicodeToUTF8N(bytes.as_mut_ptr(), 9, &mut size, input.as_ptr(), 6),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(size, 7);
            assert_eq!(&bytes, b"\xef\xbf\xbda\xef\xbf\xbd\xaa\xaa");
            assert_eq!(
                RtlOemToUnicodeN(out.as_mut_ptr(), 2, &mut size, bad.as_ptr(), 8),
                STATUS_SUCCESS
            );
            assert_eq!(size, 2);
            let mut cursor = "éQ".as_ptr();
            assert_eq!(RtlAnsiCharToUnicodeChar(&mut cursor), 0xe9);
            assert_eq!(RtlAnsiCharToUnicodeChar(&mut cursor), b'Q' as u16);
        }
    }

    #[test]
    fn counted_string_sizes_include_only_requested_terminators() {
        unsafe {
            let bytes = "café\0x".as_bytes();
            let input = ANSI_STRING {
                len: bytes.len() as u16,
                max: bytes.len() as u16,
                buf: bytes.as_ptr().cast_mut(),
            };
            let mut wide = UNICODE_STRING {
                len: 0,
                max: 4,
                buf: null_mut(),
            };
            assert_eq!(RtlxOemStringToUnicodeSize(&input), 14);
            assert_eq!(
                RtlOemStringToUnicodeString(&mut wide, &input, 0),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(wide.len, 12);
            assert_eq!(
                RtlOemStringToUnicodeString(&mut wide, &input, 1),
                STATUS_SUCCESS
            );
            assert_eq!((wide.len, wide.max), (12, 14));
            let mut upper_data: Vec<_> = "CAFÉ\0X".encode_utf16().collect();
            let upper = UNICODE_STRING {
                len: 12,
                max: 12,
                buf: upper_data.as_mut_ptr(),
            };
            assert_eq!(RtlEqualComputerName(&wide, &upper), 1);
            upper_data[5] = b'Y' as u16;
            assert_eq!(RtlEqualDomainName(&wide, &upper), 0);
            assert_eq!(RtlxUnicodeStringToAnsiSize(&wide), 8);
            let mut back = ANSI_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            assert_eq!(
                RtlUnicodeStringToOemString(&mut back, &wide, 1),
                STATUS_SUCCESS
            );
            assert_eq!((back.len, back.max), (7, 8));
            assert_eq!(
                std::slice::from_raw_parts(back.buf, 8),
                "café\0x\0".as_bytes()
            );
            super::super::RtlFreeOemString(&mut back);
            let mut raw = [0x55u8; 9];
            back.buf = raw.as_mut_ptr();
            back.max = 7;
            assert_eq!(
                RtlUpcaseUnicodeStringToCountedOemString(&mut back, &wide, 0),
                STATUS_SUCCESS
            );
            assert_eq!(&raw[..7], "CAFÉ\0X".as_bytes());
            assert_eq!(raw[7], 0x55);
            back.max = 4;
            assert_eq!(
                RtlUnicodeStringToAnsiString(&mut back, &wide, 0),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!((back.len, &raw[..4]), (3, b"caf\0".as_slice()));
            super::super::RtlFreeUnicodeString(&mut wide);
        }
    }

    #[test]
    fn oversized_descriptors_fail_before_allocating() {
        unsafe {
            let too_wide = [0x61u8; 32767];
            let input = ANSI_STRING {
                len: 32767,
                max: 32767,
                buf: too_wide.as_ptr().cast_mut(),
            };
            let mut wide = UNICODE_STRING {
                len: 8,
                max: 10,
                buf: null_mut(),
            };
            assert_eq!(
                RtlAnsiStringToUnicodeString(&mut wide, &input, 1),
                STATUS_INVALID_PARAMETER_2
            );
            assert_eq!((wide.len, wide.max), (8, 10));
            assert!(wide.buf.is_null());
        }
    }
}
