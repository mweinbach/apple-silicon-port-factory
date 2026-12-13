//! NTDLL CRT text routines adapted from Wine 12.0-rc2,
//! dlls/ntdll/{string,wcstring,locale}.c and ntdll.spec.
//! Copyright 2000, 2004, 2019 Alexandre Julliard
//! Copyright 2000 Jon Griffiths
//! Copyright 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlAnsiCharToUnicodeChar, RtlDowncaseUnicodeChar, RtlUnicodeToMultiByteN,
    RtlUnicodeToMultiByteSize, RtlUpcaseUnicodeToMultiByteN, STATUS_SUCCESS,
};
use crate::ucrt::errno::{EINVAL, ERANGE, STRUNCATE};
use crate::ucrt::string::{
    _ALPHA, _BLANK, _CONTROL, _DIGIT, _HEX, _LOWER, _PUNCT, _SPACE, _UPPER, CTYPE,
};
use std::{cell::Cell, ffi::c_void, ptr};

// These primitives have the same Win64 call shape and behavior. In
// particular, NTDLL memcpy accepts overlap and WCHARs can be unaligned.
pub use self::_stricmp as _strcmpi;
pub use super::RtlUpcaseUnicodeChar as towupper;
pub use crate::misc::vcruntime140::{memchr, memcpy, memmove, strchr, strrchr, wcschr, wcsrchr};
pub use crate::ucrt::string::{
    __isascii, __toascii, _memccpy, iswascii, strcat, strcmp, strcpy, strcspn, strlen, strncat,
    strncpy, strnlen, strpbrk, strspn, wcscat, wcscpy, wcscspn, wcslen, wcsncpy, wcsnlen, wcspbrk,
    wcsspn,
};

// NTDLL uses fixed classification tables, independent of setlocale. Its
// narrow classification exposes the upper/lower bits without C1_ALPHA.
const LETTER: u16 = _UPPER | _LOWER;
const ALNUM: u16 = LETTER | _DIGIT;
const GRAPH: u16 = ALNUM | _PUNCT;

fn narrow_class(c: i32, mask: u16) -> i32 {
    if (0..128).contains(&c) {
        i32::from(CTYPE[c as usize + 1] & mask)
    } else {
        0
    }
}

pub unsafe extern "win64" fn isalnum(c: i32) -> i32 {
    narrow_class(c, ALNUM)
}
pub unsafe extern "win64" fn isalpha(c: i32) -> i32 {
    narrow_class(c, LETTER)
}
pub unsafe extern "win64" fn iscntrl(c: i32) -> i32 {
    narrow_class(c, _CONTROL)
}
pub unsafe extern "win64" fn isdigit(c: i32) -> i32 {
    narrow_class(c, _DIGIT)
}
pub unsafe extern "win64" fn isgraph(c: i32) -> i32 {
    narrow_class(c, GRAPH)
}
pub unsafe extern "win64" fn islower(c: i32) -> i32 {
    narrow_class(c, _LOWER)
}
pub unsafe extern "win64" fn isprint(c: i32) -> i32 {
    narrow_class(c, GRAPH | _BLANK)
}
pub unsafe extern "win64" fn ispunct(c: i32) -> i32 {
    narrow_class(c, _PUNCT)
}
pub unsafe extern "win64" fn isspace(c: i32) -> i32 {
    narrow_class(c, _SPACE)
}
pub unsafe extern "win64" fn isupper(c: i32) -> i32 {
    narrow_class(c, _UPPER)
}
pub unsafe extern "win64" fn isxdigit(c: i32) -> i32 {
    narrow_class(c, _HEX)
}
pub unsafe extern "win64" fn __iscsym(c: i32) -> i32 {
    i32::from(c == i32::from(b'_') || isalnum(c) != 0)
}
pub unsafe extern "win64" fn __iscsymf(c: i32) -> i32 {
    i32::from(c == i32::from(b'_') || isalpha(c) != 0)
}

// The wide table has just 256 entries. TAB and NBSP have C1_BLANK,
// superscript digits have both C1_DIGIT and C1_PUNCT.
pub unsafe extern "win64" fn iswctype(c: u16, mask: u16) -> i32 {
    let bits = match c {
        9 => _BLANK | _CONTROL | _SPACE,
        0..=0x7f => CTYPE[c as usize + 1],
        0x80..=0x9f => _CONTROL,
        0xa0 => _SPACE | _BLANK,
        0xb2 | 0xb3 | 0xb9 => _PUNCT | _DIGIT,
        0xa1..=0xbf | 0xd7 | 0xf7 => _PUNCT,
        0xc0..=0xde => _ALPHA | _UPPER,
        0xdf..=0xff => _ALPHA | _LOWER,
        _ => 0,
    };
    i32::from(bits & mask)
}

pub unsafe extern "win64" fn iswalnum(c: u16) -> i32 {
    iswctype(c, _ALPHA | ALNUM)
}
pub unsafe extern "win64" fn iswalpha(c: u16) -> i32 {
    iswctype(c, _ALPHA | LETTER)
}
pub unsafe extern "win64" fn iswdigit(c: u16) -> i32 {
    iswctype(c, _DIGIT)
}
pub unsafe extern "win64" fn iswgraph(c: u16) -> i32 {
    iswctype(c, _ALPHA | GRAPH)
}
pub unsafe extern "win64" fn iswlower(c: u16) -> i32 {
    iswctype(c, _LOWER)
}
pub unsafe extern "win64" fn iswprint(c: u16) -> i32 {
    iswctype(c, _ALPHA | GRAPH | _BLANK)
}
pub unsafe extern "win64" fn iswspace(c: u16) -> i32 {
    iswctype(c, _SPACE)
}
pub unsafe extern "win64" fn iswxdigit(c: u16) -> i32 {
    iswctype(c, _HEX)
}

// The underscored variants do unconditional arithmetic.
pub unsafe extern "win64" fn _tolower(c: i32) -> i32 {
    c.wrapping_add(32)
}
pub unsafe extern "win64" fn _toupper(c: i32) -> i32 {
    c.wrapping_sub(32)
}
pub unsafe extern "win64" fn tolower(c: i32) -> i32 {
    if (c as u8).is_ascii_uppercase() {
        _tolower(c)
    } else {
        c
    }
}

pub unsafe extern "win64" fn toupper(c: i32) -> i32 {
    // The input is interpreted in little-endian memory order using the
    // process ACP. The result packs the first output byte into the high
    // byte for a two-byte character.
    let mut bytes = c.to_le_bytes();
    let mut cursor = bytes.as_ptr();
    let wc = RtlAnsiCharToUnicodeChar(&mut cursor);
    let mut len = 0;
    if RtlUpcaseUnicodeToMultiByteN(bytes.as_mut_ptr(), 2, &mut len, &wc, 2) != STATUS_SUCCESS {
        return c;
    }
    match len {
        1 => i32::from(bytes[0]),
        2 => i32::from(u16::from_be_bytes([bytes[0], bytes[1]])),
        _ => c,
    }
}

pub unsafe extern "win64" fn towlower(c: u16) -> u16 {
    if c < 256 {
        RtlDowncaseUnicodeChar(c)
    } else {
        c
    }
}

pub unsafe extern "win64" fn mbstowcs(dst: *mut u16, src: *const u8, n: usize) -> usize {
    if !dst.is_null() && n == 0 {
        return 0;
    }
    if src.is_null() {
        return usize::MAX;
    }
    let Ok(bytes) = u32::try_from(strlen(src)) else {
        return usize::MAX;
    };
    let mut length = 0;
    let status = if dst.is_null() {
        super::RtlMultiByteToUnicodeSize(&mut length, src, bytes)
    } else {
        let capacity = n.min(u32::MAX as usize / 2) as u32 * 2;
        super::RtlMultiByteToUnicodeN(dst, capacity, &mut length, src, bytes)
    };
    if status != STATUS_SUCCESS {
        return usize::MAX;
    }
    let count = (length / 2) as usize;
    if !dst.is_null() && count < n {
        dst.add(count).write_unaligned(0);
    }
    count
}

pub unsafe extern "win64" fn wcstombs(dst: *mut u8, src: *const u16, n: usize) -> usize {
    if !dst.is_null() && n == 0 {
        return 0;
    }
    if src.is_null() {
        return usize::MAX;
    }
    let Some(bytes) = wcslen(src)
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
    else {
        return usize::MAX;
    };
    let mut written = 0;
    let status = if dst.is_null() {
        RtlUnicodeToMultiByteSize(&mut written, src, bytes)
    } else {
        let cap = u32::try_from(n).unwrap_or(u32::MAX);
        RtlUnicodeToMultiByteN(dst, cap, &mut written, src, bytes)
    };
    if status != STATUS_SUCCESS {
        return usize::MAX;
    }
    let written = written as usize;
    if !dst.is_null() && written < n {
        dst.add(written).write(0);
    }
    written
}

// Unlike UCRT these secure functions return the error directly. They
// neither set the caller's CRT errno nor run an invalid-parameter handler.
pub unsafe extern "win64" fn memmove_s(
    dst: *mut c_void,
    capacity: usize,
    src: *const c_void,
    count: usize,
) -> i32 {
    if count == 0 {
        return 0;
    }
    if dst.is_null() || src.is_null() {
        return EINVAL;
    }
    if count > capacity || count > isize::MAX as usize {
        return ERANGE;
    }
    memmove(dst, src, count);
    0
}

pub unsafe extern "win64" fn memcpy_s(
    dst: *mut c_void,
    capacity: usize,
    src: *const c_void,
    count: usize,
) -> i32 {
    let result = memmove_s(dst, capacity, src, count);
    if result != 0 && !dst.is_null() && capacity <= isize::MAX as usize {
        ptr::write_bytes(dst.cast::<u8>(), 0, capacity);
    }
    result
}

pub unsafe extern "win64" fn _memicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let left = a.add(i).read().to_ascii_lowercase();
        let right = b.add(i).read().to_ascii_lowercase();
        if left != right {
            return i32::from(left) - i32::from(right);
        }
    }
    0
}

// The bounded comparisons and wide comparisons return the difference
// between unsigned code units. Only strcmp normalizes this to -1/0/1.
fn ascii_lower(c: u16) -> u16 {
    if (0x41..=0x5a).contains(&c) {
        c + 32
    } else {
        c
    }
}

unsafe fn compare<T: Copy + Into<u16>>(
    a: *const T,
    b: *const T,
    n: usize,
    insensitive: bool,
) -> i32 {
    for i in 0..n {
        let mut left = a.add(i).read_unaligned().into();
        let mut right = b.add(i).read_unaligned().into();
        if insensitive {
            left = ascii_lower(left);
            right = ascii_lower(right);
        }
        if left != right || left == 0 {
            return i32::from(left) - i32::from(right);
        }
    }
    0
}

pub unsafe extern "win64" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    compare(a, b, n, false)
}
pub unsafe extern "win64" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    compare(a, b, n, true)
}
pub unsafe extern "win64" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
    _strnicmp(a, b, usize::MAX)
}
pub unsafe extern "win64" fn wcscmp(a: *const u16, b: *const u16) -> i32 {
    wcsncmp(a, b, usize::MAX)
}
pub unsafe extern "win64" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    compare(a, b, n, false)
}
pub unsafe extern "win64" fn _wcsnicmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    compare(a, b, n, true)
}
pub unsafe extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
    _wcsnicmp(a, b, usize::MAX)
}

// Wine's NTDLL search starts only at non-NUL code units.
pub unsafe extern "win64" fn strstr(haystack: *const u8, needle: *const u8) -> *mut u8 {
    if haystack.is_null() || haystack.read() == 0 {
        return ptr::null_mut();
    }
    crate::misc::vcruntime140::strstr(haystack.cast(), needle.cast()).cast()
}
pub unsafe extern "win64" fn wcsstr(haystack: *const u16, needle: *const u16) -> *mut u16 {
    if haystack.is_null() || haystack.read_unaligned() == 0 {
        return ptr::null_mut();
    }
    crate::misc::vcruntime140::wcsstr(haystack, needle)
}

// NTDLL's string case operations fold ASCII alone, including for WCHARs.
unsafe fn case_string<T: Copy + Into<u16> + From<u8>>(s: *mut T, upper: bool) -> *mut T {
    let mut p = s;
    while !p.is_null() {
        let c = p.read_unaligned().into();
        if c == 0 {
            break;
        }
        if c < 128 {
            let byte = c as u8;
            let mapped = if upper {
                byte.to_ascii_uppercase()
            } else {
                byte.to_ascii_lowercase()
            };
            if mapped != byte {
                p.write_unaligned(mapped.into());
            }
        }
        p = p.add(1);
    }
    s
}

unsafe fn case_checked<T: Copy + Into<u16> + From<u8>>(s: *mut T, len: usize, upper: bool) -> i32 {
    if s.is_null() || len == 0 {
        return EINVAL;
    }
    if !(0..len).any(|i| s.add(i).read_unaligned().into() == 0) {
        s.write_unaligned(0.into());
        return EINVAL;
    }
    case_string(s, upper);
    0
}

pub unsafe extern "win64" fn _strlwr(s: *mut u8) -> *mut u8 {
    case_string(s, false)
}
pub unsafe extern "win64" fn _strupr(s: *mut u8) -> *mut u8 {
    case_string(s, true)
}
pub unsafe extern "win64" fn _strlwr_s(s: *mut u8, len: usize) -> i32 {
    case_checked(s, len, false)
}
pub unsafe extern "win64" fn _strupr_s(s: *mut u8, len: usize) -> i32 {
    case_checked(s, len, true)
}
pub unsafe extern "win64" fn _wcslwr(s: *mut u16) -> *mut u16 {
    case_string(s, false)
}
pub unsafe extern "win64" fn _wcsupr(s: *mut u16) -> *mut u16 {
    case_string(s, true)
}
pub unsafe extern "win64" fn _wcslwr_s(s: *mut u16, len: usize) -> i32 {
    case_checked(s, len, false)
}
pub unsafe extern "win64" fn _wcsupr_s(s: *mut u16, len: usize) -> i32 {
    case_checked(s, len, true)
}

// An absent count means copy through the terminator. For the counted
// versions, SIZE_MAX is the special _TRUNCATE request. Bounds are always
// in units of T. Never pre-scan the source past the requested count.
unsafe fn copy_checked<T: Copy + Default + PartialEq>(
    dst: *mut T,
    len: usize,
    src: *const T,
    count: Option<usize>,
    append: bool,
) -> i32 {
    let nul = T::default();
    if !append && count == Some(0) {
        if !dst.is_null() && len != 0 {
            dst.write_unaligned(nul);
        }
        return 0;
    }
    if dst.is_null() || len == 0 {
        return EINVAL;
    }
    if count == Some(0) {
        return 0;
    }
    if src.is_null() {
        dst.write_unaligned(nul);
        return EINVAL;
    }

    let start = if append {
        let Some(i) = (0..len).find(|&i| dst.add(i).read_unaligned() == nul) else {
            dst.write_unaligned(nul);
            return if count.is_some() { EINVAL } else { ERANGE };
        };
        i
    } else {
        0
    };
    let available = len - start;
    let out = dst.add(start);
    // NTDLL counted copies reserve the last element before reading the
    // source. Counted appends do so only in _TRUNCATE mode.
    let limit = match count {
        None => available,
        Some(n) if !append || n == usize::MAX => n.min(available - 1),
        Some(n) => n.min(available),
    };
    for i in 0..limit {
        let c = src.add(i).read_unaligned();
        out.add(i).write_unaligned(c);
        if c == nul {
            return 0;
        }
    }
    if count == Some(usize::MAX) {
        out.add(limit).write_unaligned(nul);
        return STRUNCATE;
    }
    if limit < available && count == Some(limit) {
        out.add(limit).write_unaligned(nul);
        return 0;
    }
    dst.write_unaligned(nul);
    ERANGE
}

pub unsafe extern "win64" fn strcpy_s(dst: *mut u8, len: usize, src: *const u8) -> i32 {
    copy_checked(dst, len, src, None, false)
}
pub unsafe extern "win64" fn strcat_s(dst: *mut u8, len: usize, src: *const u8) -> i32 {
    copy_checked(dst, len, src, None, true)
}
pub unsafe extern "win64" fn strncpy_s(dst: *mut u8, len: usize, src: *const u8, n: usize) -> i32 {
    copy_checked(dst, len, src, Some(n), false)
}
pub unsafe extern "win64" fn strncat_s(dst: *mut u8, len: usize, src: *const u8, n: usize) -> i32 {
    copy_checked(dst, len, src, Some(n), true)
}
pub unsafe extern "win64" fn wcscpy_s(dst: *mut u16, len: usize, src: *const u16) -> i32 {
    copy_checked(dst, len, src, None, false)
}
pub unsafe extern "win64" fn wcscat_s(dst: *mut u16, len: usize, src: *const u16) -> i32 {
    copy_checked(dst, len, src, None, true)
}
pub unsafe extern "win64" fn wcsncpy_s(
    dst: *mut u16,
    len: usize,
    src: *const u16,
    n: usize,
) -> i32 {
    copy_checked(dst, len, src, Some(n), false)
}
pub unsafe extern "win64" fn wcsncat_s(
    dst: *mut u16,
    len: usize,
    src: *const u16,
    n: usize,
) -> i32 {
    copy_checked(dst, len, src, Some(n), true)
}

// Reject invalid inputs before reaching UCRT's parameter handler. For a
// new string the caller's context is output-only, possibly uninitialized.
pub unsafe extern "win64" fn strtok_s(s: *mut u8, delim: *const u8, ctx: *mut *mut u8) -> *mut u8 {
    if delim.is_null() || ctx.is_null() || (s.is_null() && ctx.read_unaligned().is_null()) {
        return ptr::null_mut();
    }
    crate::ucrt::string::strtok_s(s, delim, ctx)
}

pub unsafe extern "win64" fn wcstok_s(
    s: *mut u16,
    delim: *const u16,
    ctx: *mut *mut u16,
) -> *mut u16 {
    if delim.is_null() || ctx.is_null() || (s.is_null() && ctx.read_unaligned().is_null()) {
        return ptr::null_mut();
    }
    crate::ucrt::string::wcstok_s(s, delim, ctx)
}

// The NTDLL export is the legacy two-argument form. Keep its continuation
// separate from UCRT and avoid sharing guest buffer pointers across threads.
thread_local! {
    static WCSTOK: Cell<*mut u16> = const { Cell::new(ptr::null_mut()) };
}

pub unsafe extern "win64" fn wcstok(s: *mut u16, delim: *const u16) -> *mut u16 {
    WCSTOK.with(|slot| {
        let mut next = slot.get();
        let token = wcstok_s(s, delim, &mut next);
        slot.set(if token.is_null() {
            ptr::null_mut()
        } else {
            next
        });
        token
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_char;

    #[test]
    fn crt_text_has_typed_direct_ntdll_exports() {
        macro_rules! registered {
            (($($arg:ty),*) -> $result:ty; $($name:ident),+) => {{
                // Type-check the reexports, then check the two runtime views
                // of the address. A local Rust item may have its own copy
                // in another codegen unit in optimized builds.
                let functions: &[(&str, unsafe extern "win64" fn($($arg),*) -> $result)] =
                    &[$((stringify!($name), crate::ntdll::$name)),+];
                for &(name, _) in functions {
                    let entry = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                    assert!(!entry.ptr.0.is_null(), "{name}");
                    assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0), "{name}");
                }
            }};
        }
        registered!((i32) -> i32; __isascii, __iscsym, __iscsymf, __toascii, isalnum, isalpha,
            iscntrl, isdigit, isgraph, islower, isprint, ispunct, isspace, isupper, isxdigit,
            _tolower, _toupper, tolower, toupper);
        registered!((u16) -> i32; iswalnum, iswalpha, iswascii, iswdigit, iswgraph, iswlower,
            iswprint, iswspace, iswxdigit);
        registered!((u16, u16) -> i32; iswctype);
        registered!((u16) -> u16; towlower, towupper);
        registered!((*mut u8, *const u16, usize) -> usize; wcstombs);
        registered!((*mut u16, *const u8, usize) -> usize; mbstowcs);
        registered!((*const c_void, i32, usize) -> *mut c_void; memchr);
        registered!((*mut c_void, *const c_void, usize) -> *mut c_void; memcpy, memmove);
        registered!((*mut c_void, usize, *const c_void, usize) -> i32; memcpy_s, memmove_s);
        registered!((*mut u8, *const u8, i32, usize) -> *mut u8; _memccpy);
        registered!((*const c_char, i32) -> *mut c_char; strchr, strrchr);
        registered!((*const u16, u16) -> *mut u16; wcschr, wcsrchr);
        registered!((*const u8) -> usize; strlen);
        registered!((*const u16) -> usize; wcslen);
        registered!((*const u8, usize) -> usize; strnlen);
        registered!((*const u16, usize) -> usize; wcsnlen);
        registered!((*const u8, *const u8) -> i32; strcmp, _stricmp, _strcmpi);
        registered!((*const u16, *const u16) -> i32; wcscmp, _wcsicmp);
        registered!((*const u8, *const u8, usize) -> i32; strncmp, _strnicmp, _memicmp);
        registered!((*const u16, *const u16, usize) -> i32; wcsncmp, _wcsnicmp);
        registered!((*const u8, *const u8) -> usize; strspn, strcspn);
        registered!((*const u16, *const u16) -> usize; wcsspn, wcscspn);
        registered!((*const u8, *const u8) -> *const u8; strpbrk);
        registered!((*const u16, *const u16) -> *const u16; wcspbrk);
        registered!((*const u8, *const u8) -> *mut u8; strstr);
        registered!((*const u16, *const u16) -> *mut u16; wcsstr);
        registered!((*mut u8) -> *mut u8; _strlwr, _strupr);
        registered!((*mut u16) -> *mut u16; _wcslwr, _wcsupr);
        registered!((*mut u8, usize) -> i32; _strlwr_s, _strupr_s);
        registered!((*mut u16, usize) -> i32; _wcslwr_s, _wcsupr_s);
        registered!((*mut u8, *const u8) -> *mut u8; strcpy, strcat);
        registered!((*mut u16, *const u16) -> *mut u16; wcscpy, wcscat, wcstok);
        registered!((*mut u8, *const u8, usize) -> *mut u8; strncpy, strncat);
        registered!((*mut u16, *const u16, usize) -> *mut u16; wcsncpy);
        registered!((*mut u8, usize, *const u8) -> i32; strcpy_s, strcat_s);
        registered!((*mut u16, usize, *const u16) -> i32; wcscpy_s, wcscat_s);
        registered!((*mut u8, usize, *const u8, usize) -> i32; strncpy_s, strncat_s);
        registered!((*mut u16, usize, *const u16, usize) -> i32; wcsncpy_s, wcsncat_s);
        registered!((*mut u8, *const u8, *mut *mut u8) -> *mut u8; strtok_s);
        registered!((*mut u16, *const u16, *mut *mut u16) -> *mut u16; wcstok_s);

        unsafe {
            let ctype: unsafe extern "win64" fn(u16, u16) -> i32 =
                std::mem::transmute(crate::lookup("ntdll.dll", "iswctype").unwrap());
            let cmp: unsafe extern "win64" fn(*const u8, *const u8) -> i32 =
                std::mem::transmute(crate::lookup("ntdll.dll", "_strcmpi").unwrap());
            assert_eq!(ctype(0xb2, 0xffff), 0x14);
            assert_eq!(cmp(b"MiX\0".as_ptr(), b"mix\0".as_ptr()), 0);
        }
    }

    #[test]
    fn ntdll_classes_are_fixed_masks_with_a_latin1_cutoff() {
        unsafe {
            assert_eq!((__isascii(-1), __isascii(127), __toascii(-1)), (0, 1, 127));
            assert_eq!((__iscsym(95), __iscsym(55), __iscsymf(55)), (1, 1, 0));
            assert_eq!((__iscsymf(95), __iscsymf(0xe9)), (1, 0));
            assert_eq!((isalpha(65), isalnum(97), isalnum(48)), (1, 2, 4));
            assert_eq!((isupper(70), islower(102), isxdigit(102)), (1, 2, 128));
            assert_eq!((isspace(9), iscntrl(9), isprint(9)), (8, 32, 0));
            assert_eq!((isprint(32), isgraph(32), ispunct(95)), (64, 0, 16));
            for c in [-1, 128, 0xe9, 255, 256, i32::MAX] {
                assert_eq!((isalpha(c), isprint(c), iscntrl(c)), (0, 0, 0));
            }
            assert_eq!(
                (iswalpha(65), iswalnum(97), iswdigit(48)),
                (0x101, 0x102, 4)
            );
            assert_eq!((iswprint(9), iswctype(9, 0xffff)), (64, 0x68));
            assert_eq!((iswspace(0x85), iswctype(0xa0, 0xffff)), (0, 0x48));
            assert_eq!(
                (iswgraph(0xb2), iswdigit(0xb9), iswalpha(0xb5)),
                (0x14, 4, 0)
            );
            assert_eq!(
                (iswalpha(0xc0), iswlower(0xff), iswgraph(0xd7)),
                (0x101, 2, 16)
            );
            for c in 0x100..=u16::MAX {
                assert_eq!(iswctype(c, 0xffff), 0, "{c:x}");
            }
        }
    }

    #[test]
    fn case_conversions_observe_ntdll_input_width_and_acp() {
        unsafe {
            assert_eq!((_tolower(48), _toupper(48)), (80, 16));
            assert_eq!(
                (_tolower(i32::MAX), _toupper(i32::MIN)),
                (i32::MIN + 31, i32::MAX - 31)
            );
            for i in -512..512 {
                let expected = if (65..=90).contains(&(i as u8)) {
                    i + 32
                } else {
                    i
                };
                assert_eq!(tolower(i), expected);
            }
            assert_eq!(toupper(0x0161), 0x41);
            assert_eq!(toupper(0xa9c3), 0xc389); // UTF-8 é -> É
            assert_eq!(toupper(0xac82e2), 0xac82e2); // € exceeds two output bytes
            assert_eq!((towlower(0xc9), towlower(0x391)), (0xe9, 0x391));
            assert_eq!((towupper(0x3b1), towupper(0xd83e)), (0x391, 0xd83e));

            let mut s = *b"aB\xe9\0!";
            let p = s.as_mut_ptr();
            assert_eq!(_strupr(p), p);
            assert_eq!(&s, b"AB\xe9\0!");
            assert_eq!(_strlwr_s(p, 4), 0);
            assert_eq!(&s, b"ab\xe9\0!");
            assert_eq!(_strupr_s(p, 2), EINVAL);
            assert_eq!(&s, b"\0b\xe9\0!");
            assert_eq!(_strlwr_s(ptr::null_mut(), 1), EINVAL);
        }
    }

    #[test]
    fn overlapping_memory_and_secure_errors_do_not_use_ucrt_handlers() {
        unsafe {
            let mut data = *b".abcdef!";
            let p = data.as_mut_ptr().add(1);
            assert_eq!(memchr(p.cast(), 0x162, 6), p.add(1).cast());
            assert_eq!(memcpy(p.add(1).cast(), p.cast(), 5), p.add(1).cast());
            assert_eq!(&data, b".aabcde!");
            assert_eq!(memmove_s(p.cast(), 5, p.add(1).cast(), 5), 0);
            assert_eq!(&data, b".abcdee!");
            assert_eq!(_memccpy(p, b"xyzw".as_ptr(), 0x179, 4), p.add(2));
            assert_eq!(&data, b".xycdee!");
            assert_eq!(_memicmp(b"A\0C".as_ptr(), b"a\0Z".as_ptr(), 3), -23);
            assert_eq!(_strnicmp(b"A\0C".as_ptr(), b"a\0Z".as_ptr(), 3), 0);

            let old = crate::ucrt::errno::get();
            crate::ucrt::errno::set(1234);
            assert_eq!(memmove_s(p.cast(), 1, p.add(1).cast(), 2), ERANGE);
            assert_eq!(memmove_s(p.cast(), 1, ptr::null(), 2), EINVAL);
            assert_eq!(&data, b".xycdee!");
            assert_eq!(memcpy_s(p.cast(), 2, ptr::null(), 3), EINVAL);
            assert_eq!(&data, b".\0\0cdee!");
            assert_eq!(memcpy_s(p.cast(), 3, p.add(1).cast(), 4), ERANGE);
            assert_eq!(&data, b".\0\0\0dee!");
            assert_eq!(memcpy_s(ptr::null_mut(), 0, ptr::null(), 0), 0);
            assert_eq!(strcpy_s(p, 3, ptr::null()), EINVAL);
            assert!(strtok_s(ptr::null_mut(), ptr::null(), ptr::null_mut()).is_null());
            assert_eq!(crate::ucrt::errno::get(), 1234);
            crate::ucrt::errno::set(old);
        }
    }

    #[test]
    fn narrow_copy_search_and_truncation_preserve_sentinels() {
        unsafe {
            let mut dst = [b'!'; 9];
            let p = dst.as_mut_ptr().add(1);
            assert_eq!(strncpy(p, b"ab\0".as_ptr(), 4), p);
            assert_eq!(&dst[1..5], b"ab\0\0");
            assert_eq!(strncat(p, b"aZ".as_ptr(), 1), p);
            assert_eq!((strlen(p), strnlen(p, 2)), (3, 2));
            assert_eq!(strchr(p.cast(), 97), p.cast());
            assert_eq!(strrchr(p.cast(), 97), p.add(2).cast());
            assert_eq!(strpbrk(p, b"b\0".as_ptr()), p.add(1).cast_const());
            assert_eq!(strspn(p, b"a\0".as_ptr()), 1);
            assert_eq!(strstr(p, b"ba\0".as_ptr()), p.add(1));
            assert!(strstr(p.add(3), b"\0".as_ptr()).is_null());
            assert_eq!(strcmp(p, b"z\0".as_ptr()), -1);
            assert_eq!(strncmp(p, b"z\0".as_ptr(), 1), -25);
            assert_eq!(_stricmp(p, b"ABA\0".as_ptr()), 0);
            assert_eq!(_strcmpi(p, b"AZ\0".as_ptr()), -24);
            assert_eq!(_strnicmp(ptr::null(), ptr::null(), 0), 0);
            assert_eq!(
                _strnicmp(b"\xff\0".as_ptr(), b"A\0".as_ptr(), usize::MAX),
                158
            );

            assert_eq!(strncpy_s(ptr::null_mut(), 0, ptr::null(), 0), 0);
            assert_eq!(strncat_s(ptr::null_mut(), 0, ptr::null(), 0), EINVAL);
            assert_eq!(strncpy_s(p, 3, b"XY".as_ptr(), 2), 0);
            assert_eq!(strncat_s(p, 3, ptr::null(), 0), 0);
            assert_eq!(&dst[1..4], b"XY\0");
            assert_eq!(strcat_s(p, 2, b"Z\0".as_ptr()), ERANGE);
            assert_eq!(p.read(), 0);
            assert_eq!(strcpy_s(p, 3, b"XY\0".as_ptr()), 0);
            assert_eq!(strncat_s(p, 2, b"Z\0".as_ptr(), 1), EINVAL);
            assert_eq!(p.read(), 0);
            assert_eq!(strncpy_s(p, 3, b"abcd\0".as_ptr(), usize::MAX), STRUNCATE);
            assert_eq!(strncat_s(p, 7, b"cdefg\0".as_ptr(), usize::MAX), STRUNCATE);
            assert_eq!(&dst, b"!abcdef\0!");
        }
    }

    #[test]
    fn odd_utf16_addresses_use_code_unit_counts() {
        unsafe {
            let mut data = [0xeeeeu16; 9];
            let p = data.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let src = [0x41u16, 0xe9, 0x61, 0];
            assert_eq!(wcsncpy(p, src.as_ptr(), 5), p);
            assert_eq!((wcslen(p), wcsnlen(p, 2)), (3, 2));
            assert_eq!(p.add(4).read_unaligned(), 0);
            assert_eq!(wcschr(p, 0), p.add(3));
            assert_eq!(wcsrchr(p, 0xe9), p.add(1));
            assert_eq!(wcsstr(p, src.as_ptr().add(1)), p.add(1));
            assert_eq!(wcspbrk(p, src.as_ptr().add(2)), p.add(2).cast_const());
            assert_eq!(
                (wcsspn(p, src.as_ptr()), wcscspn(p, src.as_ptr().add(1))),
                (3, 1)
            );
            assert_eq!(wcsncmp(p, src.as_ptr(), 3), 0);
            assert_eq!(_wcsupr_s(p, 4), 0);
            assert_eq!(p.add(1).read_unaligned(), 0xe9);
            assert_eq!(wcscmp(p, src.as_ptr()), -32);
            assert_eq!(_wcsicmp(p, src.as_ptr()), 0);
            assert_eq!(_wcsnicmp(p.add(1), [0xc9u16].as_ptr(), 1), 32);
            assert_eq!(_wcslwr(p), p);
            assert_eq!(p.read_unaligned(), 0x61);
            assert_eq!(_wcslwr_s(p, 3), EINVAL);
            assert_eq!(p.read_unaligned(), 0);

            assert_eq!(wcscpy_s(p, 4, src.as_ptr()), 0);
            assert_eq!(wcscat_s(p, 7, src.as_ptr()), 0);
            assert_eq!(wcslen(p), 6);
            assert_eq!(wcsncat_s(p, 8, src.as_ptr(), usize::MAX), STRUNCATE);
            assert_eq!(wcslen(p), 7);
            assert_eq!(wcsncpy_s(p, 4, src.as_ptr(), 2), 0);
            assert_eq!(wcslen(p), 2);
            assert_eq!(wcscpy_s(p, 3, src.as_ptr()), ERANGE);
            assert_eq!(p.read_unaligned(), 0);
            assert_eq!(data.as_ptr().cast::<u8>().read(), 0xee);
            assert_eq!(data.as_ptr().cast::<u8>().add(17).read(), 0xee);
        }
    }

    #[test]
    fn tokenizers_keep_legacy_and_explicit_cursors_separate() {
        unsafe {
            let mut chars = *b":ab::c\0";
            let s = chars.as_mut_ptr();
            let sep = b":\0".as_ptr();
            let mut context = [0usize; 2];
            let ctx = context.as_mut_ptr().cast::<u8>().add(1).cast::<*mut u8>();
            assert_eq!(strtok_s(s, sep, ctx), s.add(1));
            assert_eq!(ctx.read_unaligned(), s.add(4));
            assert!(strtok_s(ptr::null_mut(), ptr::null(), ctx).is_null());
            assert_eq!(ctx.read_unaligned(), s.add(4));
            assert_eq!(strtok_s(ptr::null_mut(), sep, ctx), s.add(5));
            assert!(strtok_s(ptr::null_mut(), sep, ctx).is_null());
            assert_eq!(ctx.read_unaligned(), s.add(6));
            assert_eq!(&chars, b":ab\0:c\0");

            let mut data = [0u16; 9];
            let p = data.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let sep = [44u16, 0];
            let src = [65u16, 44, 66, 0];
            wcscpy(p, src.as_ptr());
            wcscpy(p.add(4), src.as_ptr());
            assert_eq!(wcstok(p, sep.as_ptr()), p);
            let ctx = ctx.cast::<*mut u16>();
            assert_eq!(wcstok_s(p.add(4), sep.as_ptr(), ctx), p.add(4));
            assert_eq!(wcstok(ptr::null_mut(), sep.as_ptr()), p.add(2));
            assert!(wcstok(ptr::null_mut(), sep.as_ptr()).is_null());
            assert_eq!(wcstok_s(ptr::null_mut(), sep.as_ptr(), ctx), p.add(6));
            assert!(wcstok_s(ptr::null_mut(), sep.as_ptr(), ctx).is_null());
            assert_eq!(ctx.read_unaligned(), p.add(7));
        }
    }

    #[test]
    fn mbstowcs_uses_nt_codepage_and_a_wchar_capacity() {
        unsafe {
            let src = "Aé🍎\0".as_ptr();
            let mut bytes = [0xccu8; 12];
            let dst = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(mbstowcs(ptr::null_mut(), src, 0), 4);
            assert_eq!(mbstowcs(dst, ptr::null(), 1), usize::MAX);
            assert_eq!(mbstowcs(dst, src, 2), 2);
            assert_eq!(dst.cast::<[u16; 2]>().read_unaligned(), [65, 0xe9]);
            assert_eq!(bytes[5], 0xcc);
            assert_eq!(mbstowcs(dst, src, 5), 4);
            assert_eq!(
                dst.cast::<[u16; 5]>().read_unaligned(),
                [65, 0xe9, 0xd83c, 0xdf4e, 0]
            );
            assert_eq!((bytes[0], bytes[11]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn wcstombs_uses_utf8_acp_without_splitting_or_overwriting() {
        unsafe {
            let src: Vec<u16> = "Aé🍎\0".encode_utf16().collect();
            let mut data = [0u16; 6];
            let p = data.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            wcscpy(p, src.as_ptr());
            let mut out = [0xccu8; 9];
            let dst = out.as_mut_ptr();
            assert_eq!(wcstombs(ptr::null_mut(), p, 1), 7);
            assert_eq!(wcstombs(dst, ptr::null(), 0), 0);
            assert_eq!(wcstombs(dst, ptr::null(), 1), usize::MAX);
            assert_eq!(wcstombs(dst, p, 5), 3);
            assert_eq!(&out[..4], "Aé\0".as_bytes());
            assert_eq!(out[4], 0xcc);
            assert_eq!(wcstombs(dst, p, 7), 7);
            assert_eq!(&out[..7], "Aé🍎".as_bytes());
            assert_eq!(out[7], 0xcc);
            assert_eq!(wcstombs(dst, p, usize::MAX), 7);
            assert_eq!(&out[7..], &[0, 0xcc]);
            assert_eq!(wcstombs(dst, [0xd800u16, 0].as_ptr(), 4), 3);
            assert_eq!(&out[..4], "�\0".as_bytes());
        }
    }
}
