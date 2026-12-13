//! Multibyte classifiers, counted string operations and the CRT case map.
//!
//! Byte classification and case table layout follow Wine 12.0-rc2,
//! dlls/msvcrt/mbcs.c (Copyright 1999 Alexandre Julliard, 2000 Jon Griffths),
//! dlls/msvcrt/errno.c (Copyright 2000 Jon Griffiths)
//! and include/msvcrt/{mbctype,mbstring}.h (Copyright 2001 Francois Gouget).
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.
//! For entries Wine declares as stubs, the Microsoft CRT reference supplies
//! the contracts, including the distinction between character and byte counts.

use super::errno::{self, EILSEQ, EINVAL, ERANGE, STRUNCATE};
use super::{convert, locale, runtime, string};
use crate::thread::defer_lock;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

// The ACP starts in UTF-8, for which only ASCII has single-byte case pairs.
// The case map is indexed by the byte itself. Unlike _mbctype it has no EOF slot.
const fn initial_mbcasemap() -> [AtomicU8; 256] {
    let mut table = [const { AtomicU8::new(0) }; 256];
    let mut offset = 0u8;
    while offset < 26 {
        table[(b'A' + offset) as usize] = AtomicU8::new(b'a' + offset);
        table[(b'a' + offset) as usize] = AtomicU8::new(b'A' + offset);
        offset += 1;
    }
    table
}

static MBCASEMAP: [AtomicU8; 256] = initial_mbcasemap();

// The import is DATA in MinGW-w64 lib-common/ucrtbase-common.def.in.
// Keep the same address across _setmbcp, including for cached data imports.
// @exports _mbcasemap
#[allow(non_upper_case_globals)]
pub const _mbcasemap: *const u8 = MBCASEMAP.as_ptr().cast();

pub unsafe extern "win64" fn __p__mbcasemap() -> *mut u8 {
    locale::thread_mbcasemap().unwrap_or(_mbcasemap.cast_mut())
}

// The same byte flags drive the process-wide data import and per-thread
// case maps. Lead bytes and non-letters do not have a case mapping.
fn build_mbcasemap(cp: u32, flags: &[u8; 257]) -> [u8; 256] {
    const SBUP: u8 = 0x10;
    const SBLOW: u8 = 0x20;
    std::array::from_fn(|b| {
        let bits = flags[b + 1];
        if bits & (SBUP | SBLOW) != 0 {
            let c = string::mb_case(b as u32, cp, bits & SBLOW != 0);
            u8::try_from(c).unwrap_or(b as u8)
        } else {
            0
        }
    })
}

// The set of resolved, supported code pages is finite. Build each pair from
// NLS data outside the lock, then copy it into the caller's own writable
// tables. A guest write to a live table must never alter the cached copy.
pub(super) fn codepage_tables(cp: u32) -> ([u8; 257], [u8; 256]) {
    type Tables = ([u8; 257], [u8; 256]);
    static CACHE: OnceLock<Mutex<HashMap<u32, Tables>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&tables) = defer_lock(cache).get(&cp) {
        return tables;
    }
    let flags = locale::build_mbctype(cp);
    let tables = (flags, build_mbcasemap(cp, &flags));
    defer_lock(cache).insert(cp, tables);
    tables
}

// Called under the _mbctype publication lock, after copying the byte flags.
pub(super) fn publish_mbcasemap(map: &[u8; 256]) {
    for (slot, &mapped) in MBCASEMAP.iter().zip(map) {
        slot.store(mapped, Ordering::Relaxed);
    }
}

// The ordinary character classes follow LC_CTYPE. The extra single-byte
// katakana classes follow _setmbcp, which can differ from LC_CTYPE.
const K_TEXT: u8 = 1;
const K_PUNCT: u8 = 2;
const ALPHA: u16 = string::_ALPHA | string::_UPPER | string::_LOWER;
const ALNUM: u16 = ALPHA | string::_DIGIT;
const GRAPH: u16 = ALNUM | string::_PUNCT;

unsafe fn byte_class(c: u32, l: *mut c_void, mask: u16, kana: u8) -> i32 {
    let b = c as u8;
    if mask != 0 && string::_isctype_l(i32::from(b), i32::from(mask), l) != 0 {
        return 1;
    }
    if kana != 0 && locale::_ismbbkana_l(u32::from(b), l) != 0 {
        let flag = if b <= 0xa5 { K_PUNCT } else { K_TEXT };
        return i32::from(kana & flag != 0);
    }
    0
}

macro_rules! byte_classifiers {
    ($($name:ident, $local:ident => $mask:expr, $kana:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(c: u32) -> i32 {
            $local(c, ptr::null_mut())
        }
        pub unsafe extern "win64" fn $local(c: u32, l: *mut c_void) -> i32 {
            byte_class(c, l, $mask, $kana)
        }
    )*};
}

byte_classifiers! {
    _ismbbalnum, _ismbbalnum_l => ALNUM, K_TEXT;
    _ismbbalpha, _ismbbalpha_l => ALPHA, K_TEXT;
    _ismbbgraph, _ismbbgraph_l => GRAPH, K_TEXT | K_PUNCT;
    _ismbbkalnum, _ismbbkalnum_l => 0, K_TEXT;
    _ismbbkprint, _ismbbkprint_l => 0, K_TEXT | K_PUNCT;
    _ismbbkpunct, _ismbbkpunct_l => 0, K_PUNCT;
    _ismbbprint, _ismbbprint_l => GRAPH | string::_BLANK, K_TEXT | K_PUNCT;
    _ismbbpunct, _ismbbpunct_l => string::_PUNCT, K_PUNCT;
}
// @exports _ismbbalnum _ismbbalnum_l _ismbbalpha _ismbbalpha_l _ismbbgraph _ismbbgraph_l
// @exports _ismbbkalnum _ismbbkalnum_l _ismbbkprint _ismbbkprint_l _ismbbkpunct _ismbbkpunct_l
// @exports _ismbbprint _ismbbprint_l _ismbbpunct _ismbbpunct_l

pub unsafe extern "win64" fn _ismbbblank_l(c: u32, l: *mut c_void) -> i32 {
    i32::from(c as u8 == b'\t' || byte_class(c, l, string::_BLANK, 0) != 0)
}

pub unsafe extern "win64" fn _ismbbblank(c: u32) -> i32 {
    _ismbbblank_l(c, ptr::null_mut())
}

// The CRT specifies exactly two single-byte values for _ismbcblank.
// In particular the packed double-byte space is not a match.
pub unsafe extern "win64" fn _ismbcblank_l(c: u32, _l: *mut c_void) -> i32 {
    i32::from(matches!(c, 9 | 32))
}

pub unsafe extern "win64" fn _ismbcblank(c: u32) -> i32 {
    _ismbcblank_l(c, ptr::null_mut())
}

// Wine 12.0-rc2 dlls/msvcrt/errno.c consults a thread-local handler only
// in UCRT. Pass a reporter explicitly so a callback reentering a different
// CRT uses that CRT's own handler policy.
type Report = fn(&str);

fn invalid(report: Report, name: &str, code: i32) -> i32 {
    errno::set(code);
    report(name);
    code
}

fn is_dbcs(cp: u32) -> bool {
    matches!(cp, 932 | 936 | 949 | 950)
}

// Stop at the last complete character when the string ends in an orphan
// lead. The count bounds traversal even when no terminator is in range.
unsafe fn prefix_bytes(s: *const u8, count: usize, cp: u32) -> usize {
    let mut bytes = 0;
    for _ in 0..count {
        let b = s.add(bytes).read();
        if b == 0 {
            break;
        }
        if locale::mb_lead(cp, b) {
            if s.add(bytes + 1).read() == 0 {
                break;
            }
            bytes += 2;
        } else {
            bytes += 1;
        }
    }
    bytes
}

pub unsafe extern "win64" fn _mbsninc_l(s: *const u8, count: usize, l: *mut c_void) -> *mut u8 {
    if s.is_null() || count == 0 {
        return s.cast_mut();
    }
    s.add(prefix_bytes(s, count, locale::mbcs_cp(l))).cast_mut()
}

pub unsafe extern "win64" fn _mbsstr_l(
    haystack: *const u8,
    needle: *const u8,
    l: *mut c_void,
) -> *mut u8 {
    find(haystack, needle, l, runtime::invalid_parameter)
}

unsafe fn find(haystack: *const u8, needle: *const u8, l: *mut c_void, report: Report) -> *mut u8 {
    if haystack.is_null() || needle.is_null() {
        invalid(report, "_mbsstr_l", EINVAL);
        return ptr::null_mut();
    }
    let cp = locale::mbcs_cp(l);
    if !is_dbcs(cp) {
        return string::strstr(haystack.cast(), needle.cast()).cast();
    }
    let n = string::strlen(needle);
    if n == 0 {
        return haystack.cast_mut();
    }
    // A DBCS trail can have the same byte value as a standalone ASCII
    // character. Only test candidates that start on a character boundary.
    let mut p = haystack;
    while p.read() != 0 {
        if p.read() == needle.read() && string::strncmp(p, needle, n) == 0 {
            return p.cast_mut();
        }
        let width = prefix_bytes(p, 1, cp);
        if width == 0 {
            break;
        }
        p = p.add(width);
    }
    ptr::null_mut()
}

// Unlike _mbsnlen, _mbstrnlen strictly validates the LC_CTYPE encoding.
// Never ask the decoder to read beyond the supplied byte bound or NUL.
pub unsafe extern "win64" fn _mbstrnlen_l(s: *const u8, max: usize, l: *mut c_void) -> usize {
    strict_len(s, max, l, runtime::invalid_parameter)
}

unsafe fn strict_len(s: *const u8, max: usize, l: *mut c_void, report: Report) -> usize {
    if s.is_null() || max > i32::MAX as usize {
        invalid(report, "_mbstrnlen_l", EINVAL);
        return usize::MAX;
    }
    let len = string::strnlen(s, max);
    let cp = locale::locale_obj_cp(l);
    if cp == 0 {
        return len;
    }
    let mut bytes = std::slice::from_raw_parts(s, len);
    if cp == 65001 {
        // Validate the entire bounded prefix. A terminal partial sequence
        // can extend past max, but an overlong or surrogate prefix cannot.
        return match std::str::from_utf8(bytes) {
            Ok(_) if len == max => max,
            Ok(text) => text.chars().count(),
            Err(err) if len == max && err.error_len().is_none() => max,
            Err(_) => {
                errno::set(EILSEQ);
                usize::MAX
            }
        };
    }
    let mut chars = 0;
    while let Some(&b) = bytes.first() {
        let used = if b < 0x80 && locale::has_ascii_prefix(cp) {
            1
        } else {
            match convert::mb_decode_cp(cp, bytes) {
                Ok(Some((_, used))) => used,
                Ok(None) if len == max => return max,
                _ => {
                    errno::set(EILSEQ);
                    return usize::MAX;
                }
            }
        };
        bytes = &bytes[used..];
        chars += 1;
    }
    if len == max {
        max
    } else {
        chars
    }
}

pub unsafe extern "win64" fn _mbstrnlen(s: *const u8, max: usize) -> usize {
    _mbstrnlen_l(s, max, ptr::null_mut())
}

unsafe fn collate_chars(
    a: *const u8,
    b: *const u8,
    count: usize,
    ignore_case: bool,
    l: *mut c_void,
    report: Report,
) -> i32 {
    if count == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() || count > i32::MAX as usize {
        invalid(
            report,
            if ignore_case {
                "_mbsnicoll_l"
            } else {
                "_mbsncoll_l"
            },
            EINVAL,
        );
        return i32::MAX;
    }
    let cp = locale::mbcs_cp(l);
    // The two strings can contain different numbers of bytes in the same
    // number of characters. Feed separate bounds to the shared NLS path.
    let (n, m) = if is_dbcs(cp) {
        (prefix_bytes(a, count, cp), prefix_bytes(b, count, cp))
    } else {
        (count, count)
    };
    locale::mb_collate(a, b, n, m, ignore_case, l)
}

pub unsafe extern "win64" fn _mbsncoll_l(
    a: *const u8,
    b: *const u8,
    count: usize,
    l: *mut c_void,
) -> i32 {
    collate_chars(a, b, count, false, l, runtime::invalid_parameter)
}

pub unsafe extern "win64" fn _mbsncoll(a: *const u8, b: *const u8, count: usize) -> i32 {
    _mbsncoll_l(a, b, count, ptr::null_mut())
}

pub unsafe extern "win64" fn _mbsnicoll_l(
    a: *const u8,
    b: *const u8,
    count: usize,
    l: *mut c_void,
) -> i32 {
    collate_chars(a, b, count, true, l, runtime::invalid_parameter)
}

pub unsafe extern "win64" fn _mbsnicoll(a: *const u8, b: *const u8, count: usize) -> i32 {
    _mbsnicoll_l(a, b, count, ptr::null_mut())
}

// This count is in characters, but both the destination capacity and the
// trailing NUL reservation are in bytes. Never truncate between a lead and
// its trail, even if the trail itself also happens to be a lead byte.
pub unsafe extern "win64" fn _mbsncat_s_l(
    dst: *mut u8,
    size: usize,
    src: *const u8,
    count: usize,
    l: *mut c_void,
) -> i32 {
    append_chars(dst, size, src, count, l, runtime::invalid_parameter)
}

unsafe fn append_chars(
    dst: *mut u8,
    size: usize,
    src: *const u8,
    count: usize,
    l: *mut c_void,
    report: Report,
) -> i32 {
    if dst.is_null() && size == 0 && count == 0 {
        return 0;
    }
    if dst.is_null() || size == 0 {
        return invalid(report, "_mbsncat_s_l", EINVAL);
    }
    if src.is_null() && count != 0 {
        dst.write(0);
        return invalid(report, "_mbsncat_s_l", EINVAL);
    }
    let cp = locale::mbcs_cp(l);
    let Some((start, orphan)) = string::mb_end(dst, size, cp) else {
        dst.write(0);
        return invalid(report, "_mbsncat_s_l", EINVAL);
    };
    let capacity = size - start - 1;
    let mut bytes = 0;
    let mut status = if orphan { EILSEQ } else { 0 };
    for _ in 0..count {
        let b = src.add(bytes).read();
        if b == 0 {
            break;
        }
        let width = if locale::mb_lead(cp, b) { 2 } else { 1 };
        if width > capacity - bytes {
            if count == usize::MAX {
                status = STRUNCATE;
                break;
            }
            dst.write(0);
            return invalid(report, "_mbsncat_s_l", ERANGE);
        }
        if width == 2 && src.add(bytes + 1).read() == 0 {
            status = EILSEQ;
            break;
        }
        bytes += width;
    }
    if bytes != 0 {
        ptr::copy(src, dst.add(start), bytes);
    }
    dst.add(start + bytes).write(0);
    if status == EILSEQ {
        errno::set(EILSEQ);
    }
    status
}

pub unsafe extern "win64" fn _mbsncat_s(
    dst: *mut u8,
    size: usize,
    src: *const u8,
    count: usize,
) -> i32 {
    _mbsncat_s_l(dst, size, src, count, ptr::null_mut())
}

enum SetLimit {
    All,
    Characters(usize),
    Bytes(usize),
}

unsafe fn set_chars(
    dst: *mut u8,
    size: usize,
    value: u32,
    limit: SetLimit,
    l: *mut c_void,
    report: Report,
) -> i32 {
    let (name, count) = match limit {
        SetLimit::All => ("_mbsset_s_l", usize::MAX),
        SetLimit::Characters(n) => ("_mbsnset_s_l", n),
        SetLimit::Bytes(n) => ("_mbsnbset_s_l", n),
    };
    if matches!(limit, SetLimit::Bytes(0)) {
        return invalid(report, name, EINVAL);
    }
    if dst.is_null() && size == 0 && count == 0 {
        return 0;
    }
    if dst.is_null() || size == 0 {
        return invalid(report, name, EINVAL);
    }
    let len = string::strnlen(dst, size);
    if len == size {
        dst.write(0);
        return invalid(report, name, EINVAL);
    }
    let cp = locale::mbcs_cp(l);
    if count == 0 || !is_dbcs(cp) || (value <= 0xff && !locale::mb_lead(cp, value as u8)) {
        ptr::write_bytes(dst, value as u8, count.min(len));
        return 0;
    }
    if value > 0xffff || locale::_ismbclegal_l(value, l) == 0 {
        // The CRT substitutes a space for an illegal multibyte setting.
        ptr::write_bytes(dst, b' ', count.min(len));
        errno::set(EINVAL);
        return EINVAL;
    }
    // _mbsnset_s counts copies of the replacement character. _mbsnbset_s
    // counts bytes. Both preserve the original NUL and bound all writes.
    let bytes = match limit {
        SetLimit::All => len,
        SetLimit::Bytes(n) => n.min(len),
        SetLimit::Characters(n) => n.saturating_mul(2).min(len),
    };
    let pair = (value as u16).to_be_bytes();
    let mut i = 0;
    while i + 1 < bytes {
        dst.add(i).write(pair[0]);
        dst.add(i + 1).write(pair[1]);
        i += 2;
    }
    if i != bytes {
        dst.add(i).write(b' ');
    }
    0
}

pub unsafe extern "win64" fn _mbsset_s_l(
    dst: *mut u8,
    size: usize,
    value: u32,
    l: *mut c_void,
) -> i32 {
    set_chars(
        dst,
        size,
        value,
        SetLimit::All,
        l,
        runtime::invalid_parameter,
    )
}

pub unsafe extern "win64" fn _mbsset_s(dst: *mut u8, size: usize, value: u32) -> i32 {
    _mbsset_s_l(dst, size, value, ptr::null_mut())
}

pub unsafe extern "win64" fn _mbsnset_s_l(
    dst: *mut u8,
    size: usize,
    value: u32,
    count: usize,
    l: *mut c_void,
) -> i32 {
    set_chars(
        dst,
        size,
        value,
        SetLimit::Characters(count),
        l,
        runtime::invalid_parameter,
    )
}

pub unsafe extern "win64" fn _mbsnset_s(
    dst: *mut u8,
    size: usize,
    value: u32,
    count: usize,
) -> i32 {
    _mbsnset_s_l(dst, size, value, count, ptr::null_mut())
}

pub unsafe extern "win64" fn _mbsnbset_s_l(
    dst: *mut u8,
    size: usize,
    value: u32,
    count: usize,
    l: *mut c_void,
) -> i32 {
    set_chars(
        dst,
        size,
        value,
        SetLimit::Bytes(count),
        l,
        runtime::invalid_parameter,
    )
}

pub unsafe extern "win64" fn _mbsnbset_s(
    dst: *mut u8,
    size: usize,
    value: u32,
    count: usize,
) -> i32 {
    _mbsnbset_s_l(dst, size, value, count, ptr::null_mut())
}

pub(crate) mod legacy {
    use super::{append_chars, collate_chars, find, set_chars, strict_len, SetLimit};
    use crate::msvcrt::compat::msvcr120_invalid_parameter as report;
    use std::{ffi::c_void, ptr};

    // Each VC8 through VC12 pair has the same Win64 signature, with an
    // additional final _locale_t argument on the explicit-locale variant.
    macro_rules! pair {
        ($plain:ident, $local:ident($($arg:ident: $ty:ty),+; $locale:ident) -> $ret:ty, $body:expr) => {
            pub(crate) unsafe extern "win64" fn $plain($($arg: $ty),+) -> $ret {
                $local($($arg,)+ ptr::null_mut())
            }
            pub(crate) unsafe extern "win64" fn $local($($arg: $ty,)+ $locale: *mut c_void) -> $ret {
                $body
            }
        };
    }

    pair!(_mbsstr, _mbsstr_l(s: *const u8, needle: *const u8; l) -> *mut u8,
        find(s, needle, l, report));
    pair!(_mbstrnlen, _mbstrnlen_l(s: *const u8, max: usize; l) -> usize,
        strict_len(s, max, l, report));
    pair!(_mbsncoll, _mbsncoll_l(a: *const u8, b: *const u8, count: usize; l) -> i32,
        collate_chars(a, b, count, false, l, report));
    pair!(_mbsnicoll, _mbsnicoll_l(a: *const u8, b: *const u8, count: usize; l) -> i32,
        collate_chars(a, b, count, true, l, report));
    pair!(_mbsncat_s, _mbsncat_s_l(dst: *mut u8, size: usize, src: *const u8, count: usize; l) -> i32,
        append_chars(dst, size, src, count, l, report));
    pair!(_mbsset_s, _mbsset_s_l(dst: *mut u8, size: usize, value: u32; l) -> i32,
        set_chars(dst, size, value, SetLimit::All, l, report));
    pair!(_mbsnset_s, _mbsnset_s_l(dst: *mut u8, size: usize, value: u32, count: usize; l) -> i32,
        set_chars(dst, size, value, SetLimit::Characters(count), l, report));
    pair!(_mbsnbset_s, _mbsnbset_s_l(dst: *mut u8, size: usize, value: u32, count: usize; l) -> i32,
        set_chars(dst, size, value, SetLimit::Bytes(count), l, report));
}

pub(crate) mod pre80 {
    use super::{collate_chars, find};
    use std::ptr::{null, null_mut};

    fn report(_: &str) {
        unsafe { crate::msvcrt::_invalid_parameter(null(), null(), null(), 0, 0) }
    }

    pub(crate) unsafe extern "win64" fn _mbsstr(s: *const u8, needle: *const u8) -> *mut u8 {
        find(s, needle, null_mut(), report)
    }

    pub(crate) unsafe extern "win64" fn _mbsncoll(a: *const u8, b: *const u8, count: usize) -> i32 {
        collate_chars(a, b, count, false, null_mut(), report)
    }

    pub(crate) unsafe extern "win64" fn _mbsnicoll(
        a: *const u8,
        b: *const u8,
        count: usize,
    ) -> i32 {
        collate_chars(a, b, count, true, null_mut(), report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Locale(*mut c_void);

    impl Locale {
        fn new(name: &'static [u8]) -> Self {
            assert_eq!(name.last(), Some(&0));
            let l = unsafe { locale::_create_locale(0, name.as_ptr()) };
            assert!(!l.is_null());
            Self(l)
        }
    }

    impl Drop for Locale {
        fn drop(&mut self) {
            unsafe { locale::_free_locale(self.0) };
        }
    }

    #[test]
    fn multibyte_exports_have_the_declared_win64_shapes() {
        macro_rules! check {
            ($sig:ty; $($name:ident),+ $(,)?) => {$(
                let f: $sig = $name;
                assert_eq!(crate::lookup("ucrtbase.dll", stringify!($name)),
                    Some(f as *const ()), "{}", stringify!($name));
            )+};
        }
        check!(unsafe extern "win64" fn() -> *mut u8; __p__mbcasemap);
        check!(unsafe extern "win64" fn(u32) -> i32;
            _ismbbalnum, _ismbbalpha, _ismbbblank, _ismbbgraph, _ismbbkalnum,
            _ismbbkprint, _ismbbkpunct, _ismbbprint, _ismbbpunct, _ismbcblank);
        check!(unsafe extern "win64" fn(u32, *mut c_void) -> i32;
            _ismbbalnum_l, _ismbbalpha_l, _ismbbblank_l, _ismbbgraph_l, _ismbbkalnum_l,
            _ismbbkprint_l, _ismbbkpunct_l, _ismbbprint_l, _ismbbpunct_l, _ismbcblank_l);
        check!(unsafe extern "win64" fn(*const u8, usize) -> usize; _mbstrnlen);
        check!(unsafe extern "win64" fn(*const u8, usize, *mut c_void) -> usize; _mbstrnlen_l);
        check!(unsafe extern "win64" fn(*const u8, usize, *mut c_void) -> *mut u8; _mbsninc_l);
        check!(unsafe extern "win64" fn(*const u8, *const u8, *mut c_void) -> *mut u8; _mbsstr_l);
        check!(unsafe extern "win64" fn(*const u8, *const u8, usize) -> i32; _mbsncoll, _mbsnicoll);
        check!(unsafe extern "win64" fn(*const u8, *const u8, usize, *mut c_void) -> i32;
            _mbsncoll_l, _mbsnicoll_l);
        check!(unsafe extern "win64" fn(*mut u8, usize, u32) -> i32; _mbsset_s);
        check!(unsafe extern "win64" fn(*mut u8, usize, u32, *mut c_void) -> i32; _mbsset_s_l);
        check!(unsafe extern "win64" fn(*mut u8, usize, u32, usize) -> i32;
            _mbsnset_s, _mbsnbset_s);
        check!(unsafe extern "win64" fn(*mut u8, usize, u32, usize, *mut c_void) -> i32;
            _mbsnset_s_l, _mbsnbset_s_l);
        check!(unsafe extern "win64" fn(*mut u8, usize, *const u8, usize) -> i32; _mbsncat_s);
        check!(unsafe extern "win64" fn(*mut u8, usize, *const u8, usize, *mut c_void) -> i32;
            _mbsncat_s_l);
        assert_eq!(
            crate::lookup("ucrtbase.dll", "_mbcasemap"),
            Some(_mbcasemap.cast())
        );
        assert_eq!(
            crate::lookup("ucrtbase.dll", "_o__mbsncat_s_l"),
            Some(_mbsncat_s_l as *const ())
        );
        macro_rules! routes {
            ($dll:literal, $module:ident; $($name:ident),+ $(,)?) => {$(
                assert_eq!(crate::lookup($dll, stringify!($name)),
                    Some($module::$name as *const ()), "{}!{}", $dll, stringify!($name));
            )+};
        }
        routes!("msvcr120.dll", legacy;
            _mbsstr, _mbsstr_l, _mbstrnlen, _mbstrnlen_l, _mbsncoll, _mbsncoll_l,
            _mbsnicoll, _mbsnicoll_l, _mbsncat_s, _mbsncat_s_l, _mbsset_s, _mbsset_s_l,
            _mbsnset_s, _mbsnset_s_l, _mbsnbset_s, _mbsnbset_s_l);
        routes!("msvcrt.dll", pre80; _mbsstr, _mbsncoll, _mbsnicoll);
        routes!("crtdll.dll", pre80; _mbsstr);
    }

    #[test]
    fn byte_classes_respect_ctype_and_separate_katakana_ranges() {
        let ja = Locale::new(b"ja-JP\0");
        let c = Locale::new(b"C\0");
        unsafe {
            assert_ne!(_ismbbalpha_l(b'Q' as u32, c.0), 0);
            assert_eq!(_ismbbalpha_l(b'3' as u32, c.0), 0);
            assert_ne!(_ismbbalnum_l(b'3' as u32, c.0), 0);
            assert_ne!(_ismbbpunct_l(b'!' as u32, c.0), 0);
            assert_eq!(_ismbbgraph_l(32, c.0), 0);
            assert_ne!(_ismbbprint_l(32, c.0), 0);
            assert_ne!(_ismbbblank_l(9, c.0), 0);
            assert_eq!(_ismbbblank_l(10, c.0), 0);
            assert_ne!(_ismbcblank(32), 0);
            assert_eq!(_ismbcblank_l(0x8140, ja.0), 0);
            for b in 0..=255 {
                assert_eq!(_ismbbkalnum_l(b, ja.0) != 0, (0xa6..=0xdf).contains(&b));
                assert_eq!(_ismbbkpunct_l(b, ja.0) != 0, (0xa1..=0xa5).contains(&b));
                assert_eq!(_ismbbkprint_l(b, ja.0) != 0, (0xa1..=0xdf).contains(&b));
                assert_eq!(_ismbbkprint_l(b, c.0), 0);
            }
            assert_ne!(_ismbbalpha_l(0xa6, ja.0), 0);
            assert_ne!(_ismbbpunct_l(0xa5, ja.0), 0);
            assert_eq!(_ismbbprint_l(0x82, ja.0), 0);
        }
    }

    #[test]
    fn case_map_data_import_and_accessor_stay_live_across_setmbcp() {
        struct Restore(i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe { locale::_setmbcp(self.0) };
            }
        }
        unsafe {
            let _restore = Restore(locale::_getmbcp());
            let table = __p__mbcasemap();
            assert_eq!(table.cast_const(), _mbcasemap);
            assert_eq!(locale::_setmbcp(1252), 0);
            assert_eq!(table.add(b'A' as usize).read(), b'a');
            assert_eq!(table.add(b'z' as usize).read(), b'Z');
            assert_eq!(table.add(b'9' as usize).read(), 0);
            assert_eq!(table.add(0xc0).read(), 0xe0);
            assert_eq!(table.add(0xe0).read(), 0xc0);
            assert_eq!(locale::_setmbcp(37), 0);
            // IBM037 encodes NBSP, 'A' and 'a' at 41, C1 and 81.
            assert_eq!(table.add(0x41).read(), 0);
            assert_eq!(table.add(0xc1).read(), 0x81);
            assert_eq!(table.add(0x81).read(), 0xc1);
            assert_eq!(locale::_setmbcp(932), 0);
            assert_eq!(table.add(0xe0).read(), 0);
            assert_ne!(_ismbbkprint(0xa6), 0);
            assert_eq!(locale::_setmbcp(0), 0);
            assert_eq!(__p__mbcasemap(), table);
            assert_eq!(table.add(0xc0).read(), 0);
            assert_eq!(_ismbbkprint(0xa6), 0);
        }
    }

    #[test]
    fn per_thread_case_map_keeps_the_global_data_import_unchanged() {
        std::thread::spawn(|| unsafe {
            let global = __p__mbcasemap();
            assert_eq!(global.cast_const(), _mbcasemap);
            let original = global.add(0xc0).read();
            assert_eq!(locale::_configthreadlocale(1), 2);
            let private = __p__mbcasemap();
            assert_ne!(private, global);
            assert_eq!(locale::_setmbcp(1252), 0);
            assert_eq!(private.add(0xc0).read(), 0xe0);
            private.add(0xc0).write(0x55);
            assert_eq!(locale::_setmbcp(932), 0);
            assert_eq!(__p__mbcasemap(), private);
            assert_eq!(private.add(0xc0).read(), 0);
            assert_eq!(locale::_setmbcp(1252), 0);
            assert_eq!(private.add(0xc0).read(), 0xe0);
            assert_eq!(global.add(0xc0).read(), original);
            assert_eq!(locale::_configthreadlocale(2), 1);
            assert_eq!(__p__mbcasemap(), global);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dbcs_search_and_increment_skip_trails_even_when_they_look_like_ascii() {
        let ja = Locale::new(b"ja-JP\0");
        let c = Locale::new(b"C\0");
        let bytes = [0xcc, 0x95, 0x5c, 0x5c, 0x82, 0xa0, 0x82, 0];
        let slash = [0x5c, 0];
        unsafe {
            let s = bytes.as_ptr().add(1);
            assert_eq!(_mbsstr_l(s, slash.as_ptr(), ja.0), s.add(2).cast_mut());
            assert_eq!(_mbsstr_l(s, slash.as_ptr(), c.0), s.add(1).cast_mut());
            assert_eq!(
                _mbsstr_l(s, [0x82, 0xa0, 0].as_ptr(), ja.0),
                s.add(3).cast_mut()
            );
            assert!(_mbsstr_l(s, [0xa0, 0].as_ptr(), ja.0).is_null());
            assert_eq!(_mbsstr_l(s, [0].as_ptr(), ja.0), s.cast_mut());
            assert_eq!(_mbsninc_l(s, 1, ja.0), s.add(2).cast_mut());
            assert_eq!(_mbsninc_l(s, 1, c.0), s.add(1).cast_mut());
            assert_eq!(_mbsninc_l(s, usize::MAX, ja.0), s.add(5).cast_mut());
            assert!(_mbsninc_l(ptr::null(), 1, ja.0).is_null());
        }
    }

    #[test]
    fn strict_lengths_use_ctype_and_never_read_past_byte_limit() {
        let ja = Locale::new(b"ja-JP\0");
        let utf = Locale::new(b"en-US.utf8\0");
        let c = Locale::new(b"C\0");
        let pair = [0x82, 0xa0, 0];
        let old = errno::get();
        unsafe {
            assert_eq!(_mbstrnlen_l(pair.as_ptr(), 3, ja.0), 1);
            assert_eq!(_mbstrnlen_l(pair.as_ptr(), 3, c.0), 2);
            assert_eq!(_mbstrnlen_l([0x82, 0xa0].as_ptr(), 2, ja.0), 2);
            assert_eq!(_mbstrnlen_l("A🦀\0".as_ptr(), 6, utf.0), 2);
            for max in 1..=4 {
                assert_eq!(_mbstrnlen_l("🦀".as_ptr(), max, utf.0), max);
            }
            for invalid in [[0xe0, 0x80], [0xed, 0xa0], [0xf4, 0x90]] {
                assert_eq!(_mbstrnlen_l(invalid.as_ptr(), 2, utf.0), usize::MAX);
                assert_eq!(errno::get(), EILSEQ);
            }
            assert_eq!(_mbstrnlen_l([0x81, 0x20, 0].as_ptr(), 3, ja.0), usize::MAX);
            assert_eq!(errno::get(), EILSEQ);
            assert_eq!(_mbstrnlen_l([0x82, 0].as_ptr(), 2, ja.0), usize::MAX);
            assert_eq!(_mbstrnlen_l([0xc0, 0].as_ptr(), 2, utf.0), usize::MAX);
            assert_eq!(_mbstrnlen(b"abc".as_ptr(), 0), 0);
        }
        errno::set(old);
    }

    #[test]
    fn character_collation_uses_complete_dbcs_prefixes() {
        let ja = Locale::new(b"ja-JP\0");
        let c = Locale::new(b"C\0");
        let a = [0x82, 0xa0, b'A', 0];
        let b = [0x82, 0xa0, b'B', 0];
        let d = [0x82, 0xa2, b'A', 0];
        unsafe {
            assert_eq!(_mbsncoll_l(a.as_ptr(), b.as_ptr(), 1, ja.0), 0);
            let diff = _mbsncoll_l(a.as_ptr(), d.as_ptr(), 1, ja.0);
            assert!(matches!(diff, -1 | 1));
            assert!(_mbsncoll_l(a.as_ptr(), b.as_ptr(), 2, ja.0) < 0);
            assert_eq!(_mbsnicoll_l(b"Aa\0".as_ptr(), b"aB\0".as_ptr(), 1, c.0), 0);
            assert!(_mbsncoll_l(b"A\0".as_ptr(), b"a\0".as_ptr(), 1, c.0) < 0);
            assert_eq!(
                _mbsncoll_l(a.as_ptr(), b"AB\0".as_ptr(), 1, ja.0),
                locale::_mbscoll_l([0x82, 0xa0, 0].as_ptr(), b"A\0".as_ptr(), ja.0)
            );
        }
    }

    #[test]
    fn secure_sets_and_append_respect_character_limits_and_canaries() {
        let ja = Locale::new(b"ja-JP\0");
        let old = errno::get();
        unsafe {
            let mut buf = *b"!abcde\0?";
            let p = buf.as_mut_ptr().add(1);
            assert_eq!(_mbsnset_s_l(p, 6, 0x82a0, 2, ja.0), 0);
            assert_eq!(&buf, b"!\x82\xa0\x82\xa0e\0?");
            assert_eq!(_mbsnbset_s_l(p, 6, 0x82a2, 3, ja.0), 0);
            assert_eq!(&buf, b"!\x82\xa2 \xa0e\0?");
            assert_eq!(_mbsset_s_l(p, 6, b'K' as u32, ja.0), 0);
            assert_eq!(&buf, b"!KKKKK\0?");
            assert_eq!(_mbsnbset_s_l(p, 6, 0x8220, 2, ja.0), EINVAL);
            assert_eq!(&buf, b"!  KKK\0?");
            assert_eq!(errno::get(), EINVAL);
            let pair = [0x82, 0xa0];
            buf[1..4].copy_from_slice(&[0x82, 0x82, 0]);
            assert_eq!(_mbsncat_s_l(p, 6, pair.as_ptr(), 1, ja.0), 0);
            assert_eq!(&buf, b"!\x82\x82\x82\xa0\0\0?");
            assert_eq!(
                _mbsncat_s_l(p, 6, pair.as_ptr(), usize::MAX, ja.0),
                STRUNCATE
            );
            assert_eq!(&buf, b"!\x82\x82\x82\xa0\0\0?");
            buf[1..4].copy_from_slice(&[b'y', 0x82, 0]);
            assert_eq!(_mbsncat_s_l(p, 6, b"X\0".as_ptr(), 1, ja.0), EILSEQ);
            assert_eq!(&buf[..4], b"!yX\0");
            assert_eq!(
                _mbsncat_s_l(p, 6, [b'z', 0x82, 0].as_ptr(), 2, ja.0),
                EILSEQ
            );
            assert_eq!(&buf[..5], b"!yXz\0");
            assert_eq!(buf[7], b'?');
        }
        errno::set(old);
    }

    #[test]
    fn invalid_parameters_select_the_calling_crt_handler_and_preserve_guards() {
        use std::sync::atomic::AtomicUsize;
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static PROCESS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn report(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe extern "win64" fn process(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            if PROCESS.fetch_add(1, Ordering::Relaxed) == 0 {
                // A UCRT call made inside the legacy process handler must
                // still see the UCRT thread-local handler.
                _mbstrnlen(ptr::null(), 0);
            }
            0
        }
        struct Restore(usize, usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    runtime::_set_thread_local_invalid_parameter_handler(self.0);
                    runtime::_set_invalid_parameter_handler(self.1);
                }
                errno::set(self.2);
            }
        }
        unsafe {
            let _restore = Restore(
                runtime::_set_thread_local_invalid_parameter_handler(report as *const () as usize),
                runtime::_set_invalid_parameter_handler(process as *const () as usize),
                errno::get(),
            );
            CALLS.store(0, Ordering::Relaxed);
            PROCESS.store(0, Ordering::Relaxed);
            let huge = i32::MAX as usize + 1;
            let s = b"a\0".as_ptr();
            assert_eq!(_mbstrnlen(s, huge), usize::MAX);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_mbstrnlen(ptr::null(), 0), usize::MAX);
            assert!(_mbsstr_l(s, ptr::null(), ptr::null_mut()).is_null());
            assert_eq!(_mbsncoll(s, s, huge), i32::MAX);
            assert_eq!(_mbsnicoll(ptr::null(), s, 1), i32::MAX);
            let mut buf = *b"!a\0?";
            let p = buf.as_mut_ptr().add(1);
            assert_eq!(_mbsncat_s(p, 2, s, 1), ERANGE);
            assert_eq!(errno::get(), ERANGE);
            assert_eq!(&buf, b"!\0\0?");
            buf[1] = b'a';
            assert_eq!(_mbsset_s(p, 1, b'x' as u32), EINVAL);
            assert_eq!(&buf, b"!\0\0?");
            assert_eq!(_mbsnset_s(ptr::null_mut(), 1, 0, 1), EINVAL);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(CALLS.load(Ordering::Relaxed), 8);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 0);

            let l = ptr::null_mut();
            assert_eq!(legacy::_mbstrnlen_l(s, huge, l), usize::MAX);
            assert!(legacy::_mbsstr(s, ptr::null()).is_null());
            assert_eq!(legacy::_mbsncoll_l(ptr::null(), s, 1, l), i32::MAX);
            assert_eq!(legacy::_mbsnicoll(s, s, huge), i32::MAX);
            buf[1] = b'a';
            assert_eq!(legacy::_mbsncat_s(p, 2, s, 1), ERANGE);
            assert_eq!(&buf, b"!\0\0?");
            buf[1] = b'a';
            assert_eq!(legacy::_mbsset_s_l(p, 1, b'x' as u32, l), EINVAL);
            assert_eq!(&buf, b"!\0\0?");
            assert_eq!(legacy::_mbsnbset_s(p, 2, 0, 0), EINVAL);
            assert_eq!(legacy::_mbsnset_s(ptr::null_mut(), 1, 0, 1), EINVAL);
            assert!(pre80::_mbsstr(ptr::null(), s).is_null());
            assert_eq!(pre80::_mbsncoll(s, s, huge), i32::MAX);
            assert_eq!(pre80::_mbsnicoll(s, ptr::null(), 1), i32::MAX);
            assert_eq!(PROCESS.load(Ordering::Relaxed), 11);
            assert_eq!(CALLS.load(Ordering::Relaxed), 9);
        }
    }
}
