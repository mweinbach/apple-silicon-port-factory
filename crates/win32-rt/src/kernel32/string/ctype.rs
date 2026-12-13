//! CT_CTYPE1, CT_CTYPE2 and CT_CTYPE3 adapted from Wine 12.0-rc2
//! tools/make_unicode (categories, c2_types and special_categories).
//! Copyright 2000 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! These properties apply to a single WCHAR, including individual surrogate
//! halves. Use the system Unicode version and preserve Windows-specific bits
//! that cannot be inferred from a general category alone.

use super::*;

const NONSPACING: u16 = 0x0001;
const DIACRITIC: u16 = 0x0002;
const VOWELMARK: u16 = 0x0004;
const SYMBOL: u16 = 0x0008;
const KATAKANA: u16 = 0x0010;
const HIRAGANA: u16 = 0x0020;
const HALFWIDTH: u16 = 0x0040;
const FULLWIDTH: u16 = 0x0080;
const IDEOGRAPH: u16 = 0x0100;
const KASHIDA: u16 = 0x0200;
const LEXICAL: u16 = 0x0400;
const HIGH_SURROGATE: u16 = 0x0800;
const LOW_SURROGATE: u16 = 0x1000;
const ALPHA: u16 = 0x8000;

// Wine 12's tables use Unicode 18. Supply its additional BMP assignments
// only when the system ICU does not know the character yet.
fn recent_assignment(c: u16) -> [u16; 3] {
    let letter = C1_DEFINED | C1_ALPHA;
    match c {
        0x0558 | 0x058b | 0x058c => [letter, 1, ALPHA | DIACRITIC],
        0x05c8 | 0x05c9 | 0x0b53 | 0x0b54 => [C1_DEFINED, 11, NONSPACING],
        0x1ade | 0x1adf | 0x1aec..=0x1af0 => [C1_DEFINED, 11, NONSPACING | DIACRITIC],
        0x208f => [letter, 11, ALPHA | DIACRITIC],
        0x209d..=0x209f => [letter, 1, ALPHA],
        0x20c2..=0x20c4 => [C1_DEFINED, 5, SYMBOL],
        0x2e60..=0x2e63 => [C1_DEFINED | C1_PUNCT, 11, 0],
        0xa7dd | 0xa7e2 | 0xab6c | 0xab6d => [letter | C1_UPPER, 1, ALPHA],
        _ => [0; 3],
    }
}

/// Shared with the CRT's wide character classification and code page tables.
pub fn ctype1(c: u16) -> u16 {
    if c < 128 {
        let b = c as u8;
        return C1_DEFINED
            | match b {
                b'A'..=b'F' => C1_ALPHA | C1_UPPER | C1_XDIGIT,
                b'a'..=b'f' => C1_ALPHA | C1_LOWER | C1_XDIGIT,
                b'G'..=b'Z' => C1_ALPHA | C1_UPPER,
                b'g'..=b'z' => C1_ALPHA | C1_LOWER,
                b'0'..=b'9' => C1_DIGIT | C1_XDIGIT,
                b'\t' => C1_SPACE | C1_CNTRL | C1_BLANK,
                10..=13 => C1_SPACE | C1_CNTRL,
                b' ' => C1_SPACE | C1_BLANK,
                _ if b.is_ascii_control() => C1_CNTRL,
                _ => C1_PUNCT,
            };
    }
    match icu::api() {
        Some(api) => primary(c, unsafe { (api.u_char_type)(c.into()) }),
        None => 0,
    }
}

fn primary(c: u16, category: i8) -> u16 {
    // Apple's ICU assigns proprietary meanings to part of the private-use
    // range. Windows treats the whole area as defined private characters.
    if (0xe000..=0xf8ff).contains(&c) {
        return C1_DEFINED;
    }
    // ICU UCharCategory -> CT_CTYPE1. Letter numbers are alphabetic.
    let mut ty = C1_DEFINED
        | match category {
            0 => return recent_assignment(c)[0],
            1 => C1_UPPER | C1_ALPHA,
            2 => C1_LOWER | C1_ALPHA,
            3 => C1_UPPER | C1_LOWER | C1_ALPHA,
            4 | 5 | 10 => C1_ALPHA,
            9 => C1_DIGIT,
            12..=14 => C1_SPACE,
            15 | 16 => C1_CNTRL,
            19..=23 | 28 | 29 => C1_PUNCT,
            _ => 0,
        };
    if matches!(c, 0x0e31 | 0x0e34..=0x0e3a | 0x0e47..=0x0e4e | 0x1885..=0x1886) {
        ty |= C1_ALPHA;
    }
    if matches!(c, 0x00aa | 0x00ba | 0x2071 | 0x207f) {
        ty |= C1_LOWER;
    }
    if matches!(c, 0x00b2 | 0x00b3 | 0x00b9) {
        ty |= C1_DIGIT;
    }
    if matches!(c, 0x00a2..=0x00be | 0x00d7 | 0x00f7) {
        ty |= C1_PUNCT;
    }
    if c == 0x85 {
        ty |= C1_SPACE;
    }
    if matches!(c, 0xa0 | 0x3000 | 0xfeff) {
        ty |= C1_BLANK;
    }
    if matches!(c, 0xff10..=0xff19 | 0xff21..=0xff26 | 0xff41..=0xff46) {
        ty |= C1_XDIGIT;
    }
    ty
}

pub(super) fn extended(c: u16, kind: u32, api: &icu::IcuNls, chars: &icu::CharacterApi) -> u16 {
    if (0xe000..=0xf8ff).contains(&c) {
        return u16::from(kind == 2);
    }
    let category = unsafe { (api.u_char_type)(c.into()) };
    if category == 0 {
        return recent_assignment(c)[(kind / 2) as usize];
    }
    let bidi = unsafe { (chars.direction)(c.into()) };
    if kind == 2 {
        // Balinese vowel signs changed direction in Unicode 18.
        if matches!(c, 0x1b3a | 0x1b3c | 0x1b42) {
            return 1;
        }
        // ICU UCharDirection -> CT_CTYPE2. Embeddings and combining
        // marks are neutral. AL shares the ordinary right-to-left bit.
        return match bidi {
            0..=10 => bidi as u16 + 1,
            13 => 2,
            18 => 0,
            _ => 11,
        };
    }

    extended_flags(c, category, bidi, chars)
}

// Wine's explicit overrides and name-based Kana and width ranges. These
// widths are unrelated to the Unicode East Asian Width display property.
#[rustfmt::skip]
fn extended_flags(c: u16, category: i8, bidi: i32, chars: &icu::CharacterApi) -> u16 {
    let mut ty = 0;
    if primary(c, category) & C1_ALPHA != 0 {
        ty |= ALPHA;
    }
    if category == 6 || bidi == 17 || matches!(c,
        0x00c0..=0x00c5 | 0x00c7..=0x00cf | 0x00d1..=0x00d6 | 0x00d8..=0x00dd |
        0x00e0..=0x00e5 | 0x00e7..=0x00ef | 0x00f1..=0x00f6 | 0x00f8..=0x00fd |
        0x00ff | 0x06de | 0x0cc0 | 0x0cc7 | 0x0cc8 | 0x0cca | 0x0ccb |
        0x1929..=0x192b | 0x1b3a..=0x1b3d | 0x1b42 | 0x1b43 | 0x302e..=0x302f) {
        ty |= NONSPACING;
    }
    if matches!(category, 24..=27) || matches!(c,
        0x09..=0x0d | 0x20..=0x26 | 0x28..=0x2c | 0x2e..=0x2f | 0x3a..=0x40 |
        0x5b..=0x60 | 0x7b..=0x7e | 0xa0..=0xa9 | 0xab..=0xb1 | 0xb4..=0xb8 |
        0xbb | 0xbf | 0x02b9..=0x02ba | 0x02c6..=0x02cf) {
        ty |= SYMBOL;
    }
    if matches!(c, 0x3031..=0x3035 | 0x3099..=0x309c | 0x30a0..=0x30ff | 0x31f0..=0x31ff | 0x32d0..=0x32fe | 0xff65..=0xff9f) {
        ty |= KATAKANA;
    }
    if matches!(c, 0x3031..=0x3035 | 0x3041..=0x3096 | 0x3099..=0x30a0 | 0x30fc | 0xff70) {
        ty |= HIRAGANA;
    }
    if matches!(c, 0x20..=0x7e | 0xa2 | 0xa3 | 0xa5 | 0xa6 | 0xac | 0xaf | 0x20a9 | 0xff61..=0xffdc | 0xffe8..=0xffee) {
        ty |= HALFWIDTH;
    }
    if matches!(c, 0x2018 | 0x2019 | 0x201c | 0x201d | 0x3000..=0x3002 | 0x300c | 0x300d |
        0x309b | 0x309c | 0x30a1..=0x30ab | 0x30ad | 0x30af | 0x30b1 | 0x30b3 | 0x30b5 |
        0x30b7 | 0x30b9 | 0x30bb | 0x30bd | 0x30bf | 0x30c1 | 0x30c3 | 0x30c4 | 0x30c6 | 0x30c8 |
        0x30ca..=0x30cf | 0x30d2 | 0x30d5 | 0x30d8 | 0x30db | 0x30de..=0x30ed |
        0x30ef | 0x30f2 | 0x30f3 | 0x30fb | 0x3131..=0x3164 | 0xff01..=0xff60 | 0xffe0..=0xffe6) {
        ty |= FULLWIDTH;
    }
    if matches!(c, 0x3006 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303a | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff) {
        ty |= IDEOGRAPH;
    }
    if matches!(c, 0x22 | 0x24 | 0x27 | 0x2d | 0x2f | 0x3d | 0x40 | 0x5c | 0x5e..=0x60 | 0x7e |
        0xa8 | 0xaa | 0xad | 0xaf | 0xb4 | 0xb8 | 0xba | 0x02b0..=0x02b8 | 0x02bc |
        0x02c7 | 0x02ca | 0x02cb | 0x02cf | 0x02d8..=0x02dd | 0x02e0..=0x02e3 |
        0x037a | 0x0384 | 0x0385 | 0x0387 | 0x0559 | 0x055a | 0x0640 | 0x1fbd..=0x1fc1 |
        0x1fcd..=0x1fcf | 0x1fdd..=0x1fdf | 0x1fed..=0x1fef | 0x1ffd | 0x1ffe | 0x2010..=0x2015 |
        0x2032..=0x2034 | 0x2038 | 0x2043 | 0x2044 | 0x207b | 0x207c | 0x207f | 0x208b | 0x208c |
        0x2212 | 0x2215 | 0x2216 | 0x2500 | 0x2504 | 0x2505 | 0x2508 | 0x2509 | 0x254c | 0x254d |
        0x3003 | 0x301c | 0x3030..=0x3035 | 0x309b..=0x309e | 0x30fd | 0x30fe | 0xfe31 | 0xfe32 |
        0xfe58 | 0xfe63 | 0xfe66 | 0xfe68 | 0xfe69 | 0xfe6b | 0xff04 | 0xff07 | 0xff0d | 0xff0f |
        0xff1d | 0xff20 | 0xff3c | 0xff3e | 0xff40 | 0xff5e) {
        ty |= LEXICAL;
    }
    ty | match c {
        0x0640 => KASHIDA,
        0xd800..=0xdbff => HIGH_SURROGATE,
        0xdc00..=0xdfff => LOW_SURROGATE,
        // Special and inherited diacritics, plus the historic Unicode
        // names of Thai vowel signs which modern ICU no longer returns.
        0x5e | 0x60 | 0xb7 | 0xd8 | 0xf8 | 0x013f | 0x0140 |
        0x01c4..=0x01c6 | 0x0374 | 0x3310 | 0x334b => DIACRITIC,
        0x0e30..=0x0e3a | 0x0e40..=0x0e44 | 0x0e47 => VOWELMARK,
        0..=0x7f | 0x3400..=0x9fff | 0xac00..=0xd7af | 0xe000..=0xfaff => 0,
        _ => marks(c, chars),
    }
}

// Wine recognizes characteristic Unicode names and inherits the diacritic
// bit of the second element of a two-character decomposition.
fn marks(c: u16, chars: &icu::CharacterApi) -> u16 {
    let mut bits = named_marks(c, chars);
    let mut status = 0;
    let mut pair = [0; 2];
    unsafe {
        let nfkd = (chars.nfkd)(&mut status);
        if !nfkd.is_null()
            && status <= 0
            && (chars.raw)(nfkd, c.into(), pair.as_mut_ptr(), 2, &mut status) == 2
            && status <= 0
        {
            bits |= named_marks(pair[1], chars) & DIACRITIC;
        }
    }
    bits
}

fn named_marks(c: u16, chars: &icu::CharacterApi) -> u16 {
    let mut bytes = [0u8; 128];
    let mut status = 0;
    let n = unsafe { (chars.name)(c.into(), 0, bytes.as_mut_ptr().cast(), bytes.len() as i32, &mut status) };
    if status > 0 || n <= 0 {
        return 0;
    }
    let Ok(name) = std::str::from_utf8(&bytes[..n as usize]) else {
        return 0;
    };
    let mut ty = 0;
    if name.starts_with("COMBINING") || name.contains("MODIFIER LETTER ") {
        ty |= DIACRITIC;
    }
    if name.contains(" VOWEL") {
        ty |= VOWELMARK;
    }
    ty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_primary_character_types_include_blank_decimal_and_defined_exceptions() {
        // Wine kernel32/tests/locale.c test_GetStringTypeW.
        for (unit, flags) in [
            (9, C1_SPACE | C1_CNTRL | C1_BLANK),
            (32, C1_SPACE | C1_BLANK),
            (0xa0, C1_SPACE | C1_BLANK),
            (0x3000, C1_SPACE | C1_BLANK),
            (0xfeff, C1_CNTRL | C1_BLANK),
            (0x01c5, C1_ALPHA | C1_UPPER | C1_LOWER),
            (0xad, C1_PUNCT | C1_CNTRL),
            (0xb2, C1_DIGIT | C1_PUNCT),
            (0x0667, C1_DIGIT),
            (0x0e31, C1_ALPHA),
            (0x1886, C1_ALPHA),
            (0x2160, C1_ALPHA),
            (0xff10, C1_DIGIT | C1_XDIGIT),
            (0xff26, C1_ALPHA | C1_UPPER | C1_XDIGIT),
            (0xff45, C1_ALPHA | C1_LOWER | C1_XDIGIT),
            (0xffe0, 0),
            (0x2153, 0),
            (0xd800, 0),
            (0xf8ff, 0),
        ] {
            assert_eq!(ctype1(unit), flags | C1_DEFINED, "{unit:#x}");
        }
        for unit in [0x0378, 0x0379, 0x05ff, 0xfff8, 0xfffe] {
            assert_eq!(ctype1(unit), 0, "{unit:#x}");
        }
    }

    #[test]
    fn character_types_preserve_bidi_classes_and_surrogate_units() {
        let samples = [
            (0x0000, 0, 0),
            (0x0009, 9, SYMBOL),
            (0x0020, 10, SYMBOL | HALFWIDTH),
            (0x00e9, 1, ALPHA | NONSPACING | DIACRITIC),
            (0x0301, 11, NONSPACING | DIACRITIC),
            (0x05d0, 2, ALPHA),
            (0x0640, 2, ALPHA | KASHIDA | LEXICAL),
            (0x0667, 6, 0),
            (0x0e31, 11, ALPHA | NONSPACING | VOWELMARK),
            (0x20c2, 5, SYMBOL),
            (0x3042, 1, ALPHA | HIRAGANA),
            (0x30a2, 1, ALPHA | FULLWIDTH | KATAKANA),
            (0x30fc, 1, ALPHA | KATAKANA | HIRAGANA),
            (0x4e00, 1, ALPHA | IDEOGRAPH),
            (0xd83e, 1, HIGH_SURROGATE),
            (0xdd80, 1, LOW_SURROGATE),
            (0xf8ff, 1, 0),
            (0xff76, 1, ALPHA | HALFWIDTH | KATAKANA),
            (0xffff, 0, 0),
        ];
        let src = samples.map(|(unit, _, _)| unit);
        let mut output = vec![0xcdu8; 2 + 2 * src.len()];
        let dst = unsafe { output.as_mut_ptr().add(1).cast::<u16>() };
        for kind in [2, 4] {
            unsafe {
                assert_eq!(GetStringTypeExW(0x411, kind, src.as_ptr(), src.len() as i32, dst), TRUE);
                for (i, (unit, bidi, extra)) in samples.into_iter().enumerate() {
                    let expected = if kind == 2 { bidi } else { extra };
                    assert_eq!(dst.add(i).read_unaligned(), expected, "kind {kind} unit {unit:#x}");
                }
            }
            assert_eq!((output[0], output[output.len() - 1]), (0xcd, 0xcd));
        }
    }
}
