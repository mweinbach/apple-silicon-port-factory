//! String-search contracts from Wine 12.0-rc2 dlls/kernelbase/locale.c and
//! dlls/kernel32/tests/locale.c. Copyright 1995 Martin von Loewis, 1998 David
//! Lee Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths, 2005 Dmitry
//! Timoshkov, 2002, 2019 Alexandre Julliard. Test vectors copyright 2002 YASAR
//! Mehmet, 2003 Dmitry Timoshkov and Jon Griffiths. Native implementation uses the
//! same Apple ICU collator and pre-processing as CompareStringEx.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const STARTS_WITH: u32 = 0x0010_0000;
const ENDS_WITH: u32 = 0x0020_0000;
const FROM_START: u32 = 0x0040_0000;
const FROM_END: u32 = 0x0080_0000;
const DIRECTION: u32 = STARTS_WITH | ENDS_WITH | FROM_START | FROM_END;
const TRANSFORM: u32 = NORM_IGNORENONSPACE
    | NORM_IGNORESYMBOLS
    | LINGUISTIC_IGNORECASE
    | LINGUISTIC_IGNOREDIACRITIC
    | NORM_IGNOREKANATYPE
    | NORM_IGNOREWIDTH;
const ALLOWED: u32 = DIRECTION | TRANSFORM | NORM_IGNORECASE | NORM_LINGUISTIC_CASING | SORT_STRINGSORT;

// The ICU search cursor indexes the text it receives. In particular, stripping
// punctuation, unifying halfwidth kana or folding ß to ss changes those indices.
// Track source ranges in UTF-16 units only for transforms that can change length.
struct Input<'a> {
    text: Cow<'a, [u16]>,
    spans: Vec<(i32, i32)>,
}

impl<'a> Input<'a> {
    fn new(api: &icu::IcuNls, locale: &str, src: &'a [u16], flags: u32) -> Self {
        let linguistic_case = flags & LINGUISTIC_IGNORECASE != 0
            || flags & (NORM_IGNORECASE | NORM_LINGUISTIC_CASING) == (NORM_IGNORECASE | NORM_LINGUISTIC_CASING);
        if flags & TRANSFORM == 0 && !linguistic_case {
            return Self {
                text: Cow::Borrowed(src),
                spans: Vec::new(),
            };
        }
        let mut text = Vec::with_capacity(src.len());
        let mut spans = Vec::with_capacity(src.len());
        let mut pos = 0;
        while pos < src.len() {
            let start = pos;
            let (cp, width) = next_utf16_cp(src, pos);
            pos += width;
            // Keep a base with its combining marks for linguistic accents.
            // Halfwidth katakana voice marks are modifiers rather than Mn.
            while pos < src.len() && src[pos] >= 0x300 {
                let (next, n) = next_utf16_cp(src, pos);
                let category = unsafe { (api.u_char_type)(next as i32) };
                // Wine chooses the shortest equivalent prefix. A trailing
                // ignored accent must not extend the reported source span.
                let combine = matches!(category, 7 | 8) || (category == 6 && flags & NORM_IGNORENONSPACE == 0);
                if !combine && !(flags & NORM_IGNOREWIDTH != 0 && matches!(next, 0xff9e | 0xff9f)) {
                    break;
                }
                pos += n;
            }
            if cp <= 0x7f && pos == start + 1 && !(linguistic_case && cp == u32::from(b'I')) {
                let c = cp as u8;
                if flags & NORM_IGNORESYMBOLS != 0 && (c.is_ascii_punctuation() || matches!(c, 9..=13 | 32)) {
                    continue;
                }
                text.push(if linguistic_case { c.to_ascii_lowercase() } else { c } as u16);
            } else {
                text.extend_from_slice(&normalize_collation_input(locale, &src[start..pos], flags));
            }
            spans.resize(text.len(), (start as i32, pos as i32));
        }
        Self {
            text: Cow::Owned(text),
            spans,
        }
    }

    // Match only complete source characters. A match inside the expansion
    // of a single input character has no corresponding Windows substring.
    fn source_range(&self, index: i32, length: i32, reverse: bool) -> Option<(i32, i32)> {
        if length <= 0 {
            return None;
        }
        let end = index.checked_add(length)?;
        if self.spans.is_empty() {
            return Some((index, end));
        }
        let start = index as usize;
        let end = end as usize;
        let first = self.spans.get(start)?;
        let last = self.spans.get(end - 1)?;
        let previous = if start == 0 { 0 } else { self.spans[start - 1].1 };
        if previous > first.0 || self.spans.get(end).is_some_and(|span| span.0 < last.1) {
            return None;
        }
        // A forward search starts at the earliest equivalent substring,
        // including any ignored punctuation immediately before the match.
        Some((if reverse { first.0 } else { previous }, last.1))
    }
}

unsafe fn search(loc: &ResolvedLocale, flags: u32, src: &[u16], needle: &[u16]) -> Result<Option<(i32, i32)>, u32> {
    const UCOL_NORMALIZATION_MODE: i32 = 4;
    let api = icu::api().ok_or(err::ERROR_NOT_SUPPORTED)?;
    let cursor = api.search.as_ref().ok_or(err::ERROR_NOT_SUPPORTED)?;
    let locale = &loc.icu_id;
    let mode = flags & DIRECTION;
    let reverse = matches!(mode, FROM_END | ENDS_WITH);
    let input = Input::new(api, locale, src, flags);
    let needle = normalize_collation_input(locale, needle, flags);
    if input.text.is_empty() || needle.is_empty() {
        return Ok(None);
    }
    let n = i32::try_from(input.text.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let m = i32::try_from(needle.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let mut status = 0;
    let col = (api.ucol_open)(icu::c_str(locale).as_ptr(), &mut status);
    if col.is_null() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    configure_ucollator(api, col, flags);
    (api.ucol_set_attribute)(col, UCOL_NORMALIZATION_MODE, icu::UCOL_ON, &mut status);
    let handle = (cursor.open)(
        needle.as_ptr(),
        m,
        input.text.as_ptr(),
        n,
        col,
        std::ptr::null_mut(),
        &mut status,
    );
    let mut result = None;
    if !handle.is_null() {
        if !input.spans.is_empty() {
            // A rejected match can end inside a case expansion. Resume one
            // position later so a complete match at that expansion survives.
            const USEARCH_OVERLAP: i32 = 0;
            const USEARCH_ON: i32 = 1;
            (cursor.set_attribute)(handle, USEARCH_OVERLAP, USEARCH_ON, &mut status);
        }
        let (first, step) = if reverse {
            (cursor.last, cursor.previous)
        } else {
            (cursor.first, cursor.next)
        };
        let mut pos = first(handle, &mut status);
        while pos >= 0 && status <= 0 {
            if let Some((start, end)) = input.source_range(pos, (cursor.length)(handle), reverse) {
                if (mode != STARTS_WITH || start == 0) && (mode != ENDS_WITH || end == src.len() as i32) {
                    result = Some((start, end - start));
                }
                break;
            }
            let next = step(handle, &mut status);
            if next == pos {
                break;
            }
            pos = next;
        }
        (cursor.close)(handle);
    }
    (api.ucol_close)(col);
    if status > 0 || handle.is_null() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(result)
}

pub(super) unsafe fn find(
    locale: Option<ResolvedLocale>,
    flags: u32,
    src: LPCWSTR,
    n: i32,
    value: LPCWSTR,
    m: i32,
    found: *mut i32,
) -> i32 {
    let Some(loc) = locale.filter(|_| !src.is_null() && !value.is_null() && n >= -1 && m >= -1 && n != 0 && m != 0) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return -1;
    };
    if (flags & DIRECTION).count_ones() != 1 || flags & !ALLOWED != 0 {
        set_err(err::ERROR_INVALID_FLAGS);
        return -1;
    }
    let (n, m) = (ordinal_len(src, n), ordinal_len(value, m));
    if n > i32::MAX as usize || m > i32::MAX as usize {
        set_err(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    let result = search(&loc, flags, &wide_units(src, n), &wide_units(value, m));
    match result {
        Ok(Some((index, len))) => {
            if !found.is_null() {
                found.write_unaligned(len);
            }
            index
        }
        Ok(None) => -1,
        Err(err) => {
            set_err(err);
            -1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn linguistic_search_returns_original_utf16_spans() {
        assert_eq!(
            crate::lookup("kernel32.dll", "FindNLSString"),
            Some(FindNLSString as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "FindNLSStringEx"),
            Some(FindNLSStringEx as *const ())
        );
        let en = to_wide_z("en-US");
        let cases = [
            (FROM_START, "SimpleSimple", "Simple", 0, 6),
            (FROM_END, "SimpleSimple", "Simp", 6, 4),
            (STARTS_WITH, "SimpleSimple", "Simp", 0, 4),
            (ENDS_WITH, "SimpleSimple", "Simple", 6, 6),
            (ENDS_WITH, "SimpleSimple", "Simp", -1, -42),
            (FROM_START, "\u{1e69}ource", "s\u{323}\u{307}ource", 0, 6),
            (FROM_START, "abq\u{307}\u{323}uote\n", "q\u{323}\u{307}uote", 2, 7),
            (STARTS_WITH, "--Option", "--", 0, 2),
            (ENDS_WITH, "Option--", "--", 6, 2),
            (FROM_START, "----", "--", 0, 2),
            (FROM_END, "----", "--", 2, 2),
            (FROM_START, "opt1--opt2--opt3", "--", 4, 2),
            (FROM_END, "opt1--opt2--opt3", "--", 10, 2),
            (FROM_START, "x-oss-security", "x-oss-", 0, 6),
            (FROM_START, "x-oss-security", "-oss", 1, 4),
            (FROM_START, "x-oss-security", "-oss--", -1, -42),
            (FROM_END, "x-oss-oss2", "-oss", 5, 4),
            (FROM_START | NORM_IGNORECASE, "🦀File", "file", 2, 4),
            (FROM_START | NORM_IGNORENONSPACE, "xélève", "eleve", 1, 5),
            (FROM_END | NORM_IGNORESYMBOLS, "xx---co-op", "coop", 5, 5),
            (FROM_START | NORM_IGNORESYMBOLS, "xx---co-op", "coop", 2, 8),
            (FROM_START | LINGUISTIC_IGNORECASE, "aStraße", "STRASSE", 1, 6),
            (FROM_START | LINGUISTIC_IGNORECASE, "aßs", "s", 2, 1),
            (FROM_START | LINGUISTIC_IGNORECASE, "sß", "ss", 1, 1),
            (FROM_END | LINGUISTIC_IGNORECASE, "ßs", "ss", 0, 1),
            (FROM_START | NORM_IGNORENONSPACE, "xe\u{301}", "e", 1, 1),
            (ENDS_WITH | NORM_IGNORENONSPACE, "xe\u{301}", "e", -1, -42),
            (FROM_START | NORM_IGNOREWIDTH, "xｶﾞ", "ガ", 1, 2),
        ];
        for (flags, text, value, index, len) in cases {
            let text_w = to_wide_z(text);
            let value_w = to_wide_z(value);
            let mut found = -42;
            set_err(1234);
            let result = unsafe {
                FindNLSStringEx(
                    en.as_ptr(),
                    flags,
                    text_w.as_ptr(),
                    -1,
                    value_w.as_ptr(),
                    -1,
                    &mut found,
                    null_mut(),
                    null_mut(),
                    0,
                )
            };
            assert_eq!(
                (result, found),
                (index, len),
                "text {text:?}, value {value:?}, flags {flags:#x}"
            );
            assert_eq!(teb::last_error(), 1234);
        }
    }

    #[test]
    fn linguistic_search_counted_odd_inputs_and_invalid_arguments() {
        #[repr(align(8))]
        struct Buffer([u8; 32]);
        let mut buf = Buffer([0xcd; 32]);
        unsafe {
            let input = buf.0.as_mut_ptr().add(1).cast::<u16>();
            for (i, x) in [65, 0, 66, 67, 0].into_iter().enumerate() {
                input.add(i).write_unaligned(x);
            }
            let found = buf.0.as_mut_ptr().add(15).cast::<i32>();
            let needle = input.add(2);
            assert_eq!(FindNLSString(0x409, FROM_START, input, 4, needle, 2, found), 2);
            assert_eq!(found.read_unaligned(), 2);
            assert_eq!(FindNLSString(0x409, FROM_START, input, -1, needle, 2, found), -1);
            assert_eq!(FindNLSString(0x409, FROM_START, input, 4, needle, -1, null_mut()), 2);
            assert_eq!(FindNLSString(0x409, FROM_START, null(), 4, needle, -1, found), -1);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for n in [0, -2] {
                assert_eq!(FindNLSString(0x409, FROM_START, input, n, needle, 1, found), -1);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            for flags in [0, FROM_START | FROM_END, FROM_START | 0x8000_0000] {
                assert_eq!(FindNLSString(0x409, flags, input, 4, needle, 1, found), -1);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            }
            assert_eq!(
                FindNLSStringEx(null(), FROM_START, input, 4, needle, 1, found, null_mut(), null_mut(), 1),
                -1
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(found.read_unaligned(), 2);
            assert_eq!((buf.0[0], buf.0[11], buf.0[14], buf.0[19]), (0xcd, 0xcd, 0xcd, 0xcd));
        }
    }
}
