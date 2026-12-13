//! NT integer conversions, CRC and the seeded RtlUniform sequence.
//!
//! Adapted from Wine 12.0-rc2, dlls/ntdll/{rtlstr.c,large_int.c,rtl.c}.
//! Copyright 1996-1998 Marcus Meissner, 1999 Alex Korobka,
//! 2000 Alexandre Julliard, 2003 Thomas Mertes, 2025 Zhiyi Zhang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    NTSTATUS, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER,
    STATUS_SUCCESS, UNICODE_STRING,
};

fn radix(base: u32) -> Option<u32> {
    match base {
        0 => Some(10),
        2 | 8 | 10 | 16 => Some(base),
        _ => None,
    }
}

unsafe fn parse(input: impl Iterator<Item = i32>, base: u32, out: *mut u32) -> NTSTATUS {
    let Some(mut radix) = radix(base) else {
        return STATUS_INVALID_PARAMETER;
    };
    if out.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut chars = input.skip_while(|&c| c <= 0x20).peekable();
    let sign = chars.next_if(|&c| c == '+' as i32 || c == '-' as i32);
    // Only a zero base enables lowercase prefixes. A lone leading zero
    // leaves the radix decimal and contributes nothing to the result.
    if base == 0 && chars.next_if_eq(&('0' as i32)).is_some() {
        match chars.peek().copied().and_then(|c| char::from_u32(c as u32)) {
            Some('b') => radix = 2,
            Some('o') => radix = 8,
            Some('x') => radix = 16,
            _ => {}
        }
        if radix != 10 {
            chars.next();
        }
    }
    let mut value = 0u32;
    for unit in chars {
        let Some(digit) = char::from_u32(unit as u32).and_then(|c| c.to_digit(radix)) else {
            break;
        };
        value = value.wrapping_mul(radix).wrapping_add(digit);
    }
    out.write_unaligned(if sign == Some('-' as i32) {
        value.wrapping_neg()
    } else {
        value
    });
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlCharToInteger(
    mut input: *const u8,
    base: u32,
    out: *mut u32,
) -> NTSTATUS {
    if input.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Stop at the first invalid digit without pre-scanning guest memory.
    let chars = std::iter::from_fn(|| {
        let b = input.read();
        if b == 0 {
            return None;
        }
        input = input.add(1);
        Some(b as i8 as i32)
    });
    parse(chars, base, out)
}

pub unsafe extern "win64" fn RtlUnicodeStringToInteger(
    input: *const UNICODE_STRING,
    base: u32,
    out: *mut u32,
) -> NTSTATUS {
    if input.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let s = input.read_unaligned();
    let count = s.len as usize / 2;
    if count != 0 && s.buf.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    parse(
        (0..count).map(|i| s.buf.add(i).read_unaligned() as i32),
        base,
        out,
    )
}

fn digits(mut value: u64, base: u32, buf: &mut [u8; 64]) -> Option<&[u8]> {
    let radix = radix(base)? as u64;
    let mut start = buf.len();
    loop {
        start -= 1;
        buf[start] = b"0123456789ABCDEF"[(value % radix) as usize];
        value /= radix;
        if value == 0 {
            return Some(&buf[start..]);
        }
    }
}

unsafe fn to_char(value: u64, base: u32, size: u32, out: *mut u8) -> NTSTATUS {
    let mut buf = [0; 64];
    let Some(text) = digits(value, base, &mut buf) else {
        return STATUS_INVALID_PARAMETER;
    };
    if text.len() > size as usize {
        return STATUS_BUFFER_OVERFLOW;
    }
    if out.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    if text.len() < size as usize {
        out.add(text.len()).write(0);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlIntegerToChar(
    value: u32,
    base: u32,
    size: u32,
    out: *mut u8,
) -> NTSTATUS {
    to_char(value as u64, base, size, out)
}

pub unsafe extern "win64" fn RtlLargeIntegerToChar(
    value: *const u64,
    base: u32,
    size: u32,
    out: *mut u8,
) -> NTSTATUS {
    if value.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    to_char(value.read_unaligned(), base, size, out)
}

pub unsafe extern "win64" fn RtlIntegerToUnicodeString(
    value: u32,
    base: u32,
    out: *mut UNICODE_STRING,
) -> NTSTATUS {
    RtlInt64ToUnicodeString(value as u64, base, out)
}

pub unsafe extern "win64" fn RtlInt64ToUnicodeString(
    value: u64,
    base: u32,
    out: *mut UNICODE_STRING,
) -> NTSTATUS {
    let mut buf = [0; 64];
    let Some(text) = digits(value, base, &mut buf) else {
        return STATUS_INVALID_PARAMETER;
    };
    if out.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    // Report required bytes on overflow. Wide output requires a full NUL WCHAR.
    let len = (text.len() * 2) as u16;
    std::ptr::addr_of_mut!((*out).len).write_unaligned(len);
    if std::ptr::addr_of!((*out).max).read_unaligned() < len + 2 {
        return STATUS_BUFFER_OVERFLOW;
    }
    let dst = std::ptr::addr_of!((*out).buf).read_unaligned();
    if dst.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    for (i, &b) in text.iter().enumerate() {
        dst.add(i).write_unaligned(b as u16);
    }
    dst.add(text.len()).write_unaligned(0);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlComputeCrc32(initial: u32, data: *const u8, len: i32) -> u32 {
    // Wine uses zlib, where a null-buffer probe returns the initial CRC of zero.
    if data.is_null() {
        return 0;
    }
    if len <= 0 {
        return initial;
    }
    crate::misc::mspatcha::crc32_update(initial, std::slice::from_raw_parts(data, len as usize))
}

pub unsafe extern "win64" fn RtlUniform(seed: *mut u32) -> u32 {
    if seed.is_null() {
        return 0;
    }
    // Reduce the full 64-bit product modulo MAXLONG.
    let next = ((seed.read_unaligned() as u64 * 0x7fff_ffed + 0x7fff_ffc3) % 0x7fff_ffff) as u32;
    seed.write_unaligned(next);
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn integer_parsing_stops_at_bad_digits_and_handles_odd_buffers() {
        unsafe {
            let mut raw = [0xa5u8; 6];
            let out = raw.as_mut_ptr().add(1).cast::<u32>();
            for (text, radix, expected) in [
                (" -0x20!\0", 0, (-32i32) as u32),
                ("0b1012\0", 0, 5),
                ("0o77\0", 0, 63),
                ("077\0", 0, 77),
                ("0X11\0", 0, 0),
                ("0x11\0", 16, 0),
                ("4294967297\0", 10, 1),
                ("+FFFF\0", 16, 0xffff),
            ] {
                assert_eq!(RtlCharToInteger(text.as_ptr(), radix, out), STATUS_SUCCESS);
                assert_eq!(out.read_unaligned(), expected);
                let mut utf16 = vec![0u8; text.len() * 2 + 1];
                let ptr = utf16.as_mut_ptr().add(1).cast::<u16>();
                for (i, c) in text.encode_utf16().enumerate() {
                    ptr.add(i).write_unaligned(c);
                }
                let len = (text.len() as u16 - 1) * 2;
                let s = UNICODE_STRING {
                    len,
                    max: len,
                    buf: ptr,
                };
                assert_eq!(RtlUnicodeStringToInteger(&s, radix, out), STATUS_SUCCESS);
                assert_eq!(out.read_unaligned(), expected);
            }
            assert_eq!(
                RtlCharToInteger(b"1\0".as_ptr(), 3, out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(out.read_unaligned(), 0xffff);
            assert_eq!(
                RtlCharToInteger(b"1\0".as_ptr(), 0, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn output_lengths_crc_and_seed() {
        unsafe {
            let mut bytes = [b'!'; 6];
            assert_eq!(
                RtlIntegerToChar(0x1234, 16, 3, bytes.as_mut_ptr()),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(&bytes, b"!!!!!!");
            assert_eq!(
                RtlIntegerToChar(0x1abc, 16, 4, bytes.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(&bytes, b"1ABC!!");
            assert_eq!(
                RtlLargeIntegerToChar(&12345, 10, 6, bytes.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(&bytes, b"12345\0");
            let mut out = [0xcccdu16; 66];
            let mut s = UNICODE_STRING {
                len: 0,
                max: 128,
                buf: out.as_mut_ptr(),
            };
            assert_eq!(
                RtlInt64ToUnicodeString(u64::MAX, 2, &mut s),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(s.len, 128);
            assert_eq!(out[0], 0xcccd);
            s.max = 130;
            assert_eq!(RtlInt64ToUnicodeString(u64::MAX, 2, &mut s), STATUS_SUCCESS);
            assert_eq!(&out[..64], &[49; 64]);
            assert_eq!(&out[64..], &[0, 0xcccd]);
            let crc = RtlComputeCrc32(0, b"1234".as_ptr(), 4);
            assert_eq!(RtlComputeCrc32(crc, b"56789".as_ptr(), 5), 0xcbf4_3926);
            let mut seed = 1;
            assert_eq!(RtlUniform(&mut seed), 0x7fff_ffb1);
            assert_eq!(seed, 0x7fff_ffb1);
        }
    }
}
