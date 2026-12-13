//! DbgHelp wildcard expressions and filename suffixes. Adapted from Wine
//! 12.0-rc2 dlls/dbghelp/{symbol.c,path.c}. Copyright 1993 Eric Youngdale,
//! 2004, 2008 Eric Pouech. LGPL-2.1-or-later.
use crate::types::*;

fn upper(unit: u16) -> u16 {
    // DbgHelp compares WCHARs, not Unicode scalars or expanding case folds.
    let Some(ch) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut mapped = ch.to_uppercase();
    let Some(first) = mapped.next() else {
        return unit;
    };
    if mapped.next().is_some() {
        unit
    } else {
        u16::try_from(first as u32).unwrap_or(unit)
    }
}

enum Atom {
    Any,
    Literal(u16),
    Class(Vec<(u16, u16)>),
}

impl Atom {
    fn matches(&self, value: u16) -> bool {
        match self {
            Self::Any => true,
            Self::Literal(unit) => *unit == value,
            Self::Class(ranges) => ranges.iter().any(|&(lo, hi)| lo <= value && value <= hi),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Repeat {
    Once,
    ZeroOrMore,
    OneOrMore,
}

fn take(pattern: &mut &[u16]) -> Option<u16> {
    let (&unit, tail) = pattern.split_first()?;
    *pattern = tail;
    Some(unit)
}

fn class_unit(pattern: &mut &[u16]) -> Option<u16> {
    match take(pattern)? {
        0x5c => take(pattern),
        0x5d => None,
        value => Some(value),
    }
}

fn next_atom(pattern: &mut &[u16]) -> Option<(Atom, Repeat)> {
    let atom = match take(pattern)? {
        0x2a => return Some((Atom::Any, Repeat::ZeroOrMore)), // *
        0x3f => Atom::Any,                                    // ?
        0x5c => Atom::Literal(take(pattern)?),                // escaped metacharacter
        0x5d | 0x2b | 0x23 => return None,
        0x5b => {
            let mut ranges = Vec::new();
            loop {
                if pattern.first() == Some(&0x5d) {
                    take(pattern)?;
                    break;
                }
                let lo = class_unit(pattern)?;
                let hi = if pattern.first() == Some(&0x2d) && pattern.get(1) != Some(&0x5d) {
                    take(pattern)?;
                    class_unit(pattern)?
                } else {
                    lo
                };
                ranges.push((lo, hi));
            }
            if ranges.is_empty() {
                return None;
            }
            Atom::Class(ranges)
        }
        value => Atom::Literal(value),
    };
    let repeat = match pattern.first() {
        Some(0x23) => {
            take(pattern)?;
            Repeat::ZeroOrMore
        } // #
        Some(0x2b) => {
            take(pattern)?;
            Repeat::OneOrMore
        } // +
        _ => Repeat::Once,
    };
    Some((atom, repeat))
}

// Each entry records whether the prefix ending at that UTF-16 offset matches.
// The previous row is consumed in place. This avoids recursive backtracking on
// long runs of repeated expressions such as "*a*a*a*".
pub(super) fn matches(mut text: Vec<u16>, mut pattern: Vec<u16>, sensitive: BOOL) -> bool {
    if sensitive == FALSE {
        for unit in text.iter_mut().chain(&mut pattern) {
            *unit = upper(*unit);
        }
    }
    let mut rest = pattern.as_slice();
    let mut reachable = vec![false; text.len() + 1];
    reachable[0] = true;
    let mut first = 0;
    let mut last = 0;
    while !rest.is_empty() {
        let Some((atom, repeat)) = next_atom(&mut rest) else {
            return false;
        };
        let old_first = first;
        let end = if repeat == Repeat::Once {
            text.len().min(last + 1)
        } else {
            text.len()
        };
        let mut previous = false;
        first = end + 1;
        for i in old_first..=end {
            let was = reachable[i];
            let matched = (repeat == Repeat::ZeroOrMore && was)
                || (i > old_first
                    && (previous || (repeat != Repeat::Once && reachable[i - 1]))
                    && atom.matches(text[i - 1]));
            reachable[i] = matched;
            previous = was;
            if matched {
                first = first.min(i);
                last = i;
            }
        }
        if first > end {
            return false;
        }
    }
    reachable[text.len()]
}

pub unsafe extern "win64" fn SymMatchStringA(
    text: LPCSTR,
    pattern: LPCSTR,
    sensitive: BOOL,
) -> BOOL {
    if text.is_null() || pattern.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    matches(
        crate::strings::from_ansi(text).encode_utf16().collect(),
        crate::strings::from_ansi(pattern).encode_utf16().collect(),
        sensitive,
    ) as BOOL
}

pub unsafe extern "win64" fn SymMatchStringW(
    text: LPCWSTR,
    pattern: LPCWSTR,
    sensitive: BOOL,
) -> BOOL {
    if text.is_null() || pattern.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    matches(
        crate::strings::wide_vec_unaligned(text),
        crate::strings::wide_vec_unaligned(pattern),
        sensitive,
    ) as BOOL
}

unsafe fn suffix<T: Copy + Into<u16>>(
    file: *const T,
    mut left: usize,
    pattern: *const T,
    mut right: usize,
    file_stop: *mut *mut T,
    pattern_stop: *mut *mut T,
    normalize: fn(u16) -> u16,
) -> BOOL {
    if file.is_null() || pattern.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    while left != 0 && right != 0 {
        let a = normalize(file.add(left - 1).read_unaligned().into());
        let b = normalize(pattern.add(right - 1).read_unaligned().into());
        if a != b && !(matches!(a, 0x2f | 0x5c) && matches!(b, 0x2f | 0x5c)) {
            break;
        }
        left -= 1;
        right -= 1;
    }
    // On a complete match DbgHelp returns a sentinel one code unit before
    // the start. Compute it without ever forming an out-of-bounds reference.
    if !file_stop.is_null() {
        file_stop.write_unaligned(file.add(left).wrapping_sub(1).cast_mut());
    }
    if !pattern_stop.is_null() {
        pattern_stop.write_unaligned(pattern.add(right).wrapping_sub(1).cast_mut());
    }
    (right == 0) as BOOL
}

pub unsafe extern "win64" fn SymMatchFileName(
    file: LPCSTR,
    pattern: LPCSTR,
    file_stop: *mut LPSTR,
    pattern_stop: *mut LPSTR,
) -> BOOL {
    suffix(
        file,
        crate::strings::strlen(file),
        pattern,
        crate::strings::strlen(pattern),
        file_stop,
        pattern_stop,
        |c| (c as u8).to_ascii_uppercase() as u16,
    )
}

pub unsafe extern "win64" fn SymMatchFileNameW(
    file: LPCWSTR,
    pattern: LPCWSTR,
    file_stop: *mut LPWSTR,
    pattern_stop: *mut LPWSTR,
) -> BOOL {
    suffix(
        file,
        crate::strings::wcslen(file),
        pattern,
        crate::strings::wcslen(pattern),
        file_stop,
        pattern_stop,
        upper,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn symbol_masks_support_classes_escapes_and_closures() {
        for (text, mask, sensitive, expected) in [
            ("Kernel!Fn123", "*!fn[0-9]+", FALSE, TRUE),
            ("Kernel!Fn123", "*!fn[0-9]+", TRUE, FALSE),
            ("a*+?[]", r"a\*\+\?\[\]", TRUE, TRUE),
            ("abzz", "a[0-9]#b?+", FALSE, TRUE),
            ("ab", "a[0-9]+b", FALSE, FALSE),
            ("abcde", "a*c*e", TRUE, TRUE),
            ("abcde", "a*c*d", TRUE, FALSE),
            ("aaabb", "a+ab+", TRUE, TRUE),
            ("test", "[a-z", TRUE, FALSE),
            ("test", "te\\", TRUE, FALSE),
            ("test", "te##st", TRUE, FALSE),
            ("é", "[É]", FALSE, TRUE),
            ("🧪", "??", TRUE, TRUE),
        ] {
            let wide_text = crate::strings::to_wide_z(text);
            let wide_mask = crate::strings::to_wide_z(mask);
            let ansi_text = format!("{text}\0");
            let ansi_mask = format!("{mask}\0");
            unsafe {
                assert_eq!(
                    SymMatchStringA(ansi_text.as_ptr(), ansi_mask.as_ptr(), sensitive),
                    expected,
                    "text={text:?}, mask={mask:?}"
                );
                assert_eq!(
                    SymMatchStringW(wide_text.as_ptr(), wide_mask.as_ptr(), sensitive),
                    expected,
                    "text={text:?}, mask={mask:?}"
                );
            }
        }
        unsafe {
            assert_eq!(SymMatchStringA(null(), c"*".as_ptr().cast(), FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn suffix_stop_pointers_identify_first_nonmatching_unit_from_end() {
        unsafe {
            let file = b"C:\\sym/Foo.PDB\0";
            let mask = b"SYM\\foo.pdb\0";
            let mut fs = null_mut();
            let mut ms = null_mut();
            assert_eq!(
                SymMatchFileName(file.as_ptr(), mask.as_ptr(), &mut fs, &mut ms),
                TRUE
            );
            assert_eq!(fs, file.as_ptr().add(2).cast_mut());
            assert_eq!(ms, mask.as_ptr().wrapping_sub(1).cast_mut());

            let mut raw = [0xccu8; 64];
            let file = raw.as_mut_ptr().add(1).cast::<u16>();
            for (i, c) in "foo/á.pdb\0".encode_utf16().enumerate() {
                file.add(i).write_unaligned(c);
            }
            let mask = crate::strings::to_wide_z("bar\\Á.PDB");
            let mut slots = [0xccu8; 18];
            let fs = slots.as_mut_ptr().add(1).cast::<LPWSTR>();
            let ms = slots.as_mut_ptr().add(9).cast::<LPWSTR>();
            assert_eq!(SymMatchFileNameW(file, mask.as_ptr(), fs, ms), FALSE);
            assert_eq!(fs.read_unaligned(), file.add(2));
            assert_eq!(ms.read_unaligned(), mask.as_ptr().add(2).cast_mut());
            assert_eq!((slots[0], slots[17]), (0xcc, 0xcc));
        }
    }
}
