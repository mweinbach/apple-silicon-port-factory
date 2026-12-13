//! Wine 12.0-rc2 dlls/kernelbase/locale.c, dlls/kernel32/locale.c,
//! tools/make_unicode and dlls/kernel32/tests/locale.c. Copyright 1995 Martin
//! von Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2000, 2002,
//! 2019 Alexandre Julliard for CodeWeavers, 2002 YASAR Mehmet, 2003 Jon
//! Griffiths and 2003, 2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const FOLD_CZONE: u32 = 0x10;
const PRECOMPOSED: u32 = 0x20;
const COMPOSITE: u32 = 0x40;
const FOLD_DIGITS: u32 = 0x80;
const EXPAND_LIGATURES: u32 = 0x2000;

// The numeric digit property plus the Windows additions (e.g. Telugu
// fractions and Aegean numbers). Neither arbitrary numeric values nor
// general compatibility normalization are equivalent to MAP_FOLDDIGITS.
// Each range is (first code point, first ASCII digit, last ASCII digit).
#[rustfmt::skip]
const DIGITS: &[(u32, u8, u8)] = &[
    (0x0030, 0, 9), (0x00b2, 2, 3), (0x00b9, 1, 1), (0x0660, 0, 9), (0x06f0, 0, 9),
    (0x07c0, 0, 9), (0x0966, 0, 9), (0x09e6, 0, 9), (0x0a66, 0, 9), (0x0ae6, 0, 9),
    (0x0b66, 0, 9), (0x0be6, 0, 9), (0x0c66, 0, 9), (0x0c78, 0, 3), (0x0c7c, 1, 3),
    (0x0ce6, 0, 9), (0x0d66, 0, 9), (0x0de6, 0, 9), (0x0e50, 0, 9), (0x0ed0, 0, 9),
    (0x0f20, 0, 9), (0x1040, 0, 9), (0x1090, 0, 9), (0x1369, 1, 9), (0x17e0, 0, 9),
    (0x1810, 0, 9), (0x1946, 0, 9), (0x19d0, 0, 9), (0x19da, 1, 1), (0x1a80, 0, 9),
    (0x1a90, 0, 9), (0x1b50, 0, 9), (0x1bb0, 0, 9), (0x1c40, 0, 9), (0x1c50, 0, 9),
    (0x2070, 0, 0), (0x2074, 4, 9), (0x2080, 0, 9), (0x2460, 1, 9), (0x2474, 1, 9),
    (0x2488, 1, 9), (0x24ea, 0, 0), (0x24f5, 1, 9), (0x24ff, 0, 0), (0x2776, 1, 9),
    (0x2780, 1, 9), (0x278a, 1, 9), (0x3007, 0, 0), (0x3021, 1, 9), (0xa620, 0, 9),
    (0xa8d0, 0, 9), (0xa8e0, 0, 9), (0xa900, 0, 9), (0xa9d0, 0, 9), (0xa9f0, 0, 9),
    (0xaa50, 0, 9), (0xabf0, 0, 9), (0xff10, 0, 9), (0x10107, 1, 9), (0x10320, 1, 1),
    (0x10321, 5, 5), (0x104a0, 0, 9), (0x10a40, 1, 4), (0x10d30, 0, 9), (0x10d40, 0, 9),
    (0x10e60, 1, 9), (0x11052, 1, 9), (0x11066, 0, 9), (0x110f0, 0, 9), (0x11136, 0, 9),
    (0x111d0, 0, 9), (0x112f0, 0, 9), (0x11450, 0, 9), (0x114d0, 0, 9), (0x11650, 0, 9),
    (0x116c0, 0, 9), (0x116d0, 0, 9), (0x116da, 0, 9), (0x11730, 0, 9), (0x118e0, 0, 9),
    (0x11950, 0, 9), (0x11bf0, 0, 9), (0x11c50, 0, 9), (0x11d50, 0, 9), (0x11da0, 0, 9),
    (0x11de0, 0, 9), (0x11f50, 0, 9), (0x16130, 0, 9), (0x16a60, 0, 9), (0x16ac0, 0, 9),
    (0x16b50, 0, 9), (0x16d70, 0, 9), (0x1ccf0, 0, 9), (0x1d7ce, 0, 9), (0x1d7d8, 0, 9),
    (0x1d7e2, 0, 9), (0x1d7ec, 0, 9), (0x1d7f6, 0, 9), (0x1e140, 0, 9), (0x1e2f0, 0, 9),
    (0x1e4f0, 0, 9), (0x1e5f1, 0, 9), (0x1e950, 0, 9), (0x1f100, 0, 0), (0x1f101, 0, 9),
    (0x1fbf0, 0, 9),
];

fn digit(cp: u32) -> Option<u16> {
    let i = DIGITS.partition_point(|&(start, _, _)| start <= cp);
    let &(start, first, last) = DIGITS.get(i.checked_sub(1)?)?;
    let delta = cp - start;
    (delta <= u32::from(last - first)).then(|| u16::from(b'0' + first + delta as u8))
}

fn ligature(unit: u16) -> Option<&'static str> {
    Some(match unit {
        0x00c6 => "AE",
        0x00de => "TH",
        0x00df => "ss",
        0x00e6 => "ae",
        0x00fe => "th",
        0x0132 => "IJ",
        0x0133 => "ij",
        0x0152 => "OE",
        0x0153 => "oe",
        0x01c4 => "D\u{017d}",
        0x01c5 => "D\u{017e}",
        0x01c6 => "d\u{017e}",
        0x01c7 => "LJ",
        0x01c8 => "Lj",
        0x01c9 => "lj",
        0x01ca => "NJ",
        0x01cb => "Nj",
        0x01cc => "nj",
        0x01e2 => "\u{0100}\u{0112}",
        0x01e3 => "\u{0101}\u{0113}",
        0x01f1 => "DZ",
        0x01f2 => "Dz",
        0x01f3 => "dz",
        0x01fc => "\u{00c1}\u{00c9}",
        0x01fd => "\u{00e1}\u{00e9}",
        0x05f0 => "\u{05d5}\u{05d5}",
        0x05f1 => "\u{05d5}\u{05d9}",
        0x05f2 => "\u{05d9}\u{05d9}",
        0xfb00 => "ff",
        0xfb01 => "fi",
        0xfb02 => "fl",
        0xfb03 => "ffi",
        0xfb04 => "ffl",
        0xfb05 => "\u{017f}t",
        0xfb06 => "st",
        _ => return None,
    })
}

fn valid(flags: u32) -> bool {
    flags != 0
        && flags & !(FOLD_CZONE | PRECOMPOSED | COMPOSITE | FOLD_DIGITS | EXPAND_LIGATURES) == 0
        && (flags & (PRECOMPOSED | COMPOSITE | EXPAND_LIGATURES)).count_ones() <= 1
}

fn fail(error: u32) -> i32 {
    set_err(error);
    0
}

fn fold_digits(src: &[u16]) -> Vec<u16> {
    let mut output = Vec::with_capacity(src.len());
    let mut index = 0;
    while index < src.len() {
        let (cp, size) = next_utf16_cp(src, index);
        if let Some(unit) = digit(cp) {
            output.push(unit);
        } else {
            output.extend_from_slice(&src[index..index + size]);
        }
        index += size;
    }
    output
}

unsafe fn normalized(form: i32, src: &[u16]) -> Result<Vec<u16>, u32> {
    // NormalizeString size probes are estimates. An actual conversion is
    // required even for FoldStringW's query, which returns the exact length.
    let len = i32::try_from(src.len()).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let saved = teb::last_error();
    let mut output = vec![0; src.len()];
    let mut count = NormalizeString(form, src.as_ptr(), len, output.as_mut_ptr(), len);
    if count < 0 && teb::last_error() == err::ERROR_INSUFFICIENT_BUFFER {
        let required = count.checked_neg().ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        output.resize(required as usize, 0);
        count = NormalizeString(form, src.as_ptr(), len, output.as_mut_ptr(), required);
    }
    if count <= 0 {
        return Err(teb::last_error());
    }
    output.truncate(count as usize);
    set_err(saved);
    Ok(output)
}

// Return the full result plus the complete prefix that fits a short WCHAR
// buffer. MAP_EXPAND_LIGATURES takes precedence over MAP_FOLDCZONE.
unsafe fn transform(flags: u32, src: &[u16], cap: usize) -> Result<(Vec<u16>, usize), u32> {
    let digits;
    let input = if flags & FOLD_DIGITS != 0 {
        digits = fold_digits(src);
        digits.as_slice()
    } else {
        src
    };
    if flags & EXPAND_LIGATURES != 0 {
        let mut output = Vec::with_capacity(input.len());
        let mut prefix = 0;
        for &unit in input {
            if let Some(s) = ligature(unit) {
                output.extend(s.encode_utf16());
            } else {
                output.push(unit);
            }
            if output.len() <= cap {
                prefix = output.len();
            }
        }
        return Ok((output, prefix));
    }
    if flags == FOLD_DIGITS {
        let mut prefix = cap.min(input.len());
        if prefix != 0
            && prefix < input.len()
            && matches!(input[prefix - 1], 0xd800..=0xdbff)
            && matches!(input[prefix], 0xdc00..=0xdfff)
        {
            prefix -= 1;
        }
        return Ok((input.to_vec(), prefix));
    }
    let form = match (flags & FOLD_CZONE != 0, flags & COMPOSITE != 0) {
        (false, false) => 1, // NFC
        (false, true) => 2,  // NFD
        (true, false) => 5,  // NFKC
        (true, true) => 6,   // NFKD
    };
    let output = normalized(form, input)?;
    let prefix = if output.len() <= cap { output.len() } else { 0 };
    Ok((output, prefix))
}

pub(super) unsafe fn wide(flags: u32, src: LPCWSTR, n: i32, dst: LPWSTR, cap: i32) -> i32 {
    if src.is_null() || src == dst || n == 0 || n < -1 || cap < 0 || (cap > 0 && dst.is_null()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !valid(flags) {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    let n = if n < 0 { wcslen(src) + 1 } else { n as usize };
    let (output, prefix) = match transform(flags, &wide_units(src, n), cap as usize) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    let Ok(length) = i32::try_from(output.len()) else {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    if cap > 0 {
        std::ptr::copy_nonoverlapping(output.as_ptr().cast::<u8>(), dst.cast(), prefix * 2);
        // Wine's wide API retries in temporary storage, returning the
        // required length and setting LastError for a short caller buffer.
        if length > cap {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
        }
    }
    length
}

pub(super) unsafe fn ansi(flags: u32, src: LPCSTR, n: i32, dst: LPSTR, cap: i32) -> i32 {
    if src.is_null() || src == dst || n == 0 || n < -1 || cap < 0 || (cap > 0 && dst.is_null()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !valid(flags) {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    let n = if n < 0 { strlen(src) + 1 } else { n as usize };
    let input = match mb_to_wide(CP_ACP, 0, std::slice::from_raw_parts(src, n)) {
        Ok(value) => value,
        Err(e) => return fail(e),
    };
    let (output, _) = match transform(flags, &input, 0) {
        Ok(result) => result,
        Err(e) => return fail(e),
    };
    let Ok(length) = i32::try_from(output.len()) else {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    };
    // The runtime ACP is UTF-8. Report the actual byte count so a size query
    // is sufficient for multibyte output, including decomposed accents.
    WideCharToMultiByte(
        CP_ACP,
        0,
        output.as_ptr(),
        length,
        dst,
        cap,
        std::ptr::null(),
        std::ptr::null_mut(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn folds_ligatures_digits_and_surrogate_pairs_on_odd_addresses() {
        assert_eq!(crate::lookup("kernel32.dll", "FoldStringA"), Some(FoldStringA as *const ()));
        assert_eq!(crate::lookup("kernel32.dll", "FoldStringW"), Some(FoldStringW as *const ()));
        #[repr(align(8))]
        struct Buffer([u8; 128]);
        let mut bytes = Buffer([0xabu8; 128]);
        unsafe {
            let src = bytes.0.as_mut_ptr().add(1).cast::<u16>();
            let dst = bytes.0.as_mut_ptr().add(65).cast::<u16>();
            for (i, unit) in "xﬃßǄÆŒǢ９٢𝟣²①🦀\0".encode_utf16().enumerate() {
                src.add(i).write_unaligned(unit);
            }
            let expected = to_wide_z("xffissDŽAEOEĀĒ92121🦀");
            let flags = EXPAND_LIGATURES | FOLD_DIGITS;
            let n = FoldStringW(flags, src, -1, null_mut(), 0);
            assert_eq!(n as usize, expected.len());
            assert_eq!(FoldStringW(flags, src, -1, dst, 3), n);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(read_wide_slice(dst, 2), [b'x' as u16, 0xabab]);
            assert_eq!(FoldStringW(flags, src, -1, dst, n), n);
            assert_eq!(read_wide_slice(dst, expected.len()), expected);
            assert_eq!(
                (bytes.0[0], bytes.0[64], bytes.0[65 + expected.len() * 2]),
                (0xab, 0xab, 0xab)
            );
            let counted = [0x2461, 0, 0x2462];
            assert_eq!(FoldStringW(FOLD_DIGITS, counted.as_ptr(), 3, dst, 3), 3);
            assert_eq!(read_wide_slice(dst, 3), [50, 0, 51]);
        }
    }

    #[test]
    fn folding_normalizes_and_counts_ansi_bytes() {
        let mut units = [0xcdcd; 32];
        let mut bytes = [0xcdu8; 32];
        unsafe {
            for (flags, input, expected) in [
                (PRECOMPOSED, "e\u{301}Ａ", "éＡ"),
                (COMPOSITE, "éＡ", "e\u{301}Ａ"),
                (FOLD_CZONE, "e\u{301}Ａ\u{a0}ª", "éA a"),
                (FOLD_CZONE | COMPOSITE, "éＡ", "e\u{301}A"),
                (FOLD_CZONE | EXPAND_LIGATURES, "ÆＡ", "AEＡ"),
                (FOLD_DIGITS | COMPOSITE, "𝟛é", "3e\u{301}"),
            ] {
                let input_w = to_wide_z(input);
                let n = FoldStringW(flags, input_w.as_ptr(), -1, null_mut(), 0);
                assert_eq!(n as usize, expected.encode_utf16().count() + 1);
                assert_eq!(FoldStringW(flags, input_w.as_ptr(), -1, units.as_mut_ptr(), n), n);
                assert_eq!(from_wide(units.as_ptr()), expected);
                let size = FoldStringA(flags, input.as_ptr(), input.len() as i32, null_mut(), 0);
                assert_eq!(size as usize, expected.len());
                assert_eq!(
                    FoldStringA(flags, input.as_ptr(), input.len() as i32, bytes.as_mut_ptr(), size),
                    size
                );
                assert_eq!(&bytes[..expected.len()], expected.as_bytes());
            }
            assert_eq!(FoldStringA(EXPAND_LIGATURES, "Œ\0".as_ptr(), -1, bytes.as_mut_ptr(), 2), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(FoldStringA(EXPAND_LIGATURES, "Œ\0".as_ptr(), -1, bytes.as_mut_ptr(), 3), 3);
            assert_eq!(&bytes[..3], b"OE\0");
        }
    }

    #[test]
    fn folding_rejects_invalid_flags_malformed_utf16_and_in_place_output() {
        let mut out = [0xcdcd; 12];
        let p = out.as_mut_ptr();
        let src = to_wide_z("Value");
        unsafe {
            for flags in [0, COMPOSITE | PRECOMPOSED, EXPAND_LIGATURES | COMPOSITE, 0x8000] {
                assert_eq!(FoldStringW(flags, src.as_ptr(), -1, p, 12), 0);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            }
            assert_eq!(FoldStringW(FOLD_DIGITS, p, 1, p, 12), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(FoldStringA(FOLD_DIGITS, null(), -1, null_mut(), 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(FoldStringW(COMPOSITE, [0xd800].as_ptr(), 1, p, 12), 0);
            assert_eq!(teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            assert_eq!(out, [0xcdcd; 12]);
        }
    }
}
