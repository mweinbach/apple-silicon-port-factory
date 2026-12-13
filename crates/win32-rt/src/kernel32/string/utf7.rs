//! Windows CP_UTF7 adapted from Wine 12.0-rc2 dlls/kernelbase/locale.c
//! and dlls/kernel32/tests/codepage.c. Copyright 1995 Martin von Loewis,
//! 1998 David Lee Lambert, 2000 Julio César Gázquez, 2002, 2003 Dmitry
//! Timoshkov, 2003 Jon Griffiths, 2008 Colin Finck, 2002, 2019 Alexandre
//! Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

// Windows passes a counted NUL through directly and encodes the optional
// punctuation set. A plus outside a shifted run is always escaped as "+-".
fn direct(unit: u16) -> bool {
    unit <= 0x7f && {
        let b = unit as u8;
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                0 | b'\t' | b'\r' | b'\n' | b' ' | b'\'' | b'(' | b')' | b'+' | b','..=b'/' | b':' | b'?'
            )
    }
}

fn encode(src: &[u16], mut emit: impl FnMut(&[u8]) -> Result<(), u32>) -> Result<(), u32> {
    let mut i = 0;
    while i < src.len() {
        if direct(src[i]) {
            emit(&[src[i] as u8])?;
            if src[i] == u16::from(b'+') {
                emit(b"-")?;
            }
            i += 1;
            continue;
        }
        emit(b"+")?;
        let mut bits = 0;
        let mut value = 0u32;
        while i < src.len() && !direct(src[i]) {
            value = (value << 16) | u32::from(src[i]);
            i += 1;
            bits += 16;
            while bits >= 6 {
                bits -= 6;
                emit(&[BASE64[((value >> bits) & 63) as usize]])?;
            }
        }
        if bits == 0 {
            emit(b"-")?;
        } else {
            // A padded final sextet is emitted only if the dash also fits.
            let tail = BASE64[((value << (6 - bits)) & 63) as usize];
            emit(&[tail, b'-'])?;
        }
    }
    Ok(())
}

pub(super) fn bytes(src: &[u16]) -> Result<(Vec<u8>, bool), u32> {
    let mut out = Vec::with_capacity(src.len());
    encode(src, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok((out, false))
}

pub(super) unsafe fn write(src: &[u16], dst: LPSTR, cap: usize) -> i32 {
    let mut pos = 0usize;
    let result = encode(src, |chunk| {
        let end = pos + chunk.len();
        if end > i32::MAX as usize || (cap > 0 && end > cap) {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if cap > 0 {
            std::ptr::copy_nonoverlapping(chunk.as_ptr(), dst.add(pos), chunk.len());
        }
        pos = end;
        Ok(())
    });
    if let Err(error) = result {
        set_err(error);
        return 0;
    }
    pos as i32
}

fn sextet(byte: u8) -> Option<u32> {
    let value = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

pub(super) fn decode(src: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(src.len());
    let mut pending = 0u32;
    let mut bits = 0;
    let mut input = src.iter().copied().peekable();
    while let Some(b) = input.next() {
        if b != b'+' {
            out.push(u16::from(b));
            continue;
        }
        if input.next_if_eq(&b'-').is_some() {
            out.push(u16::from(b'+'));
            continue;
        }
        while let Some(&b) = input.peek() {
            let Some(value) = sextet(b) else {
                // A high byte interrupts a shifted run but, unlike an
                // ASCII delimiter, leaves an incomplete WCHAR pending.
                if b.is_ascii() {
                    bits = 0;
                }
                if b == b'-' {
                    input.next();
                }
                break;
            };
            input.next();
            pending = (pending << 6) | value;
            bits += 6;
            if bits >= 16 {
                bits -= 16;
                out.push((pending >> bits) as u16);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn shifted_sequences_escape_plus_and_preserve_nuls_and_utf16_units() {
        let text = to_wide_z("你好吗");
        let mut out = [0xcdu8; 16];
        unsafe {
            assert_eq!(
                WideCharToMultiByte(CP_UTF7, 0, text.as_ptr(), -1, null_mut(), 0, null(), null_mut()),
                11
            );
            assert_eq!(
                WideCharToMultiByte(CP_UTF7, 0, text.as_ptr(), -2, out.as_mut_ptr(), 11, null(), null_mut()),
                11
            );
            assert_eq!(&out[..12], b"+T2BZfVQX-\0\xcd");
            assert_eq!(bytes(&to_wide("A+!\t@\0B")).unwrap().0, b"A+-+ACE-\t+AEA-\0B");
            for input in [to_wide("a\0b"), to_wide("🍏+🍋"), vec![0xd800, 0x41, 0xdc00]] {
                assert_eq!(decode(&bytes(&input).unwrap().0), input);
            }
            let mut raw = [0xcdu8; 8];
            let dst = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(MultiByteToWideChar(CP_UTF7, 0, b"+T2BZfQ-\0".as_ptr(), -1, dst, 3), 3);
            assert_eq!(read_wide_slice(dst, 3), [0x4f60, 0x597d, 0]);
            assert_eq!((raw[0], raw[7]), (0xcd, 0xcd));
            assert_eq!(decode(b"+T2-+T2-+T2-hello"), to_wide("hello"));
            assert_eq!(decode(b"+T2B-+T2BZ-"), [0x4f60, 0x4f60]);
            assert_eq!(decode(b"+T2BZ-\x82\xfe"), [0x4f60, 0x82, 0xfe]);
            assert_eq!(decode(b"+T2\x82+A-"), [0x82, 0x4f60]);
            assert_eq!(decode(b"hi+"), to_wide("hi"));
            set_err(123);
            assert_eq!(MultiByteToWideChar(CP_UTF7, 0, b"+".as_ptr(), 1, dst, 3), 0);
            assert_eq!(teb::last_error(), 123);
        }
    }

    #[test]
    fn short_output_preserves_the_final_padding_and_dash_as_a_pair() {
        unsafe {
            for (text, cap, prefix) in [
                ("你", 1, "+"),
                ("你", 2, "+T"),
                ("你", 4, "+T2"),
                ("你好吗", 9, "+T2BZfVQX"),
                ("你好吗", 10, "+T2BZfVQX-"),
                ("+", 1, "+"),
            ] {
                let mut out = [0xcdu8; 16];
                let src = to_wide_z(text);
                assert_eq!(
                    WideCharToMultiByte(CP_UTF7, 0, src.as_ptr(), -1, out.as_mut_ptr(), cap, null(), null_mut()),
                    0
                );
                assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(&out[..prefix.len()], prefix.as_bytes());
                assert_eq!(out[prefix.len()], 0xcd);
            }
            let mut used = 37;
            assert_eq!(WideCharToMultiByte(CP_UTF7, 1, &65, 1, null_mut(), 0, null(), &mut used), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(used, 37);
            assert_eq!(WideCharToMultiByte(CP_UTF7, 1, &65, 1, null_mut(), 0, null(), null_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
        }
    }
}
