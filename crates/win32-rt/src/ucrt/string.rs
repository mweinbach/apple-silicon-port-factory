//! `<string.h>`, `<wchar.h>` string functions and `<ctype.h>`/`<wctype.h>`.
//!
//! Narrow classification and case mapping follow the CRT locale. Wide
//! classification uses Unicode tables even in the C locale.

// The wide classification table and selected secure string, case mapping,
// tokenization and multibyte routines below adapt Wine 12.0-rc2,
// dlls/msvcrt/{ctype,string,wcs,mbcs}.c, under LGPL-2.1-or-later.
// Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
// 1997, 2000 Uwe Bonnes, 1999 Alexandre Julliard, 2000 Jon Griffiths.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::errno::{self, EINVAL, ERANGE, STRUNCATE};
use super::runtime::invalid_parameter;
use super::locale::{has_ascii_prefix, mb_lead, mb_unit, mbcs_cp};
use crate::heap;
use std::ffi::c_void;

// ---------------------------------------------------------------------------
// ctype table (C locale): 257 entries, index 0 = EOF.
// ---------------------------------------------------------------------------

pub const _UPPER: u16 = 0x1;
pub const _LOWER: u16 = 0x2;
pub const _DIGIT: u16 = 0x4;
pub const _SPACE: u16 = 0x8;
pub const _PUNCT: u16 = 0x10;
pub const _CONTROL: u16 = 0x20;
pub const _BLANK: u16 = 0x40;
pub const _HEX: u16 = 0x80;
pub const _ALPHA: u16 = 0x100;
pub const _LEADBYTE: u16 = 0x8000;

// The MSVC classification mask combines the C1_ALPHA table bit with
// _UPPER and _LOWER. The functions return all matching bits.
pub(super) const ALPHA_MASK: u16 = _ALPHA | _UPPER | _LOWER;

const fn ctype_of(c: u8) -> u16 {
    let mut t = 0;
    if c.is_ascii_uppercase() {
        t |= _UPPER | _ALPHA;
    }
    if c.is_ascii_lowercase() {
        t |= _LOWER | _ALPHA;
    }
    if c.is_ascii_digit() {
        t |= _DIGIT;
    }
    if c == b' ' || (c >= 0x09 && c <= 0x0D) {
        t |= _SPACE;
    }
    // MSVC: _BLANK marks only the space character (tab is _SPACE|_CONTROL).
    if c == b' ' {
        t |= _BLANK;
    }
    if c < 0x20 || c == 0x7F {
        t |= _CONTROL;
    }
    if c.is_ascii_punctuation() {
        t |= _PUNCT;
    }
    if c.is_ascii_hexdigit() {
        t |= _HEX;
    }
    t
}

const fn build_ctype() -> [u16; 257] {
    let mut t = [0u16; 257];
    let mut i = 0;
    while i < 256 {
        t[i + 1] = ctype_of(i as u8);
        i += 1;
    }
    t
}

pub static CTYPE: [u16; 257] = build_ctype();

// The fixed wide table uses UCRT's Latin-1 properties even in the C locale.
// Index zero is reserved for WEOF, just like the narrow table's EOF slot.
const fn build_wctype() -> [u16; 257] {
    let mut table = build_ctype();
    let mut i = 0x80;
    while i <= 0xff {
        table[i + 1] = match i {
            0x85 => _CONTROL | _SPACE,
            0x80..=0x9f => _CONTROL,
            0xa0 => _SPACE,
            0xaa | 0xb5 | 0xba => _PUNCT | _LOWER | _ALPHA,
            0xad => _PUNCT | _CONTROL,
            0xb2 | 0xb3 | 0xb9 => _PUNCT | _DIGIT,
            0xd7 | 0xf7 => _PUNCT,
            0xc0..=0xde => _ALPHA | _UPPER,
            0xdf..=0xff => _ALPHA | _LOWER,
            _ => _PUNCT,
        };
        i += 1;
    }
    table
}

static WCTYPE: [u16; 257] = build_wctype();

// Wine's ucrtbase.spec exports the complete array (including WEOF) as
// data. __pwctype_func points one entry past this address.
// @exports _wctype
pub const _wctype: *const u16 = WCTYPE.as_ptr();

struct LocaleCaseTables {
    is_c: bool,
    icu_locale: &'static str,
    ctype: [u16; 257],
    lower: [u8; 256],
    upper: [u8; 256],
    wlower_latin1: [u16; 256],
    wupper_latin1: [u16; 256],
}

const fn build_ascii_lower() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = if i >= b'A' as usize && i <= b'Z' as usize { (i + 32) as u8 } else { i as u8 };
        i += 1;
    }
    t
}

const fn build_ascii_upper() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = if i >= b'a' as usize && i <= b'z' as usize { (i - 32) as u8 } else { i as u8 };
        i += 1;
    }
    t
}

const fn build_ascii_wlower() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = if i >= b'A' as usize && i <= b'Z' as usize { (i + 32) as u16 } else { i as u16 };
        i += 1;
    }
    t
}

const fn build_ascii_wupper() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = if i >= b'a' as usize && i <= b'z' as usize { (i - 32) as u16 } else { i as u16 };
        i += 1;
    }
    t
}

static C_TABLES: LocaleCaseTables = LocaleCaseTables {
    is_c: true,
    icu_locale: "",
    ctype: build_ctype(),
    lower: build_ascii_lower(),
    upper: build_ascii_upper(),
    wlower_latin1: build_ascii_wlower(),
    wupper_latin1: build_ascii_wupper(),
};

static ACTIVE_TABLES: std::sync::atomic::AtomicPtr<LocaleCaseTables> =
    std::sync::atomic::AtomicPtr::new(&C_TABLES as *const LocaleCaseTables as *mut LocaleCaseTables);

/// Build and cache the 257-entry MSVC `__pctype_func` classification table (`index 0 = EOF`),
/// 256-entry narrow `tolower`/`toupper` tables, and 256-entry Latin-1 wide `towlower`/`towupper`
/// tables for `(cp, icu_locale)`.
fn tables_for_locale(cp: u32, icu_locale: &str) -> &'static LocaleCaseTables {
    if cp == 0 {
        return &C_TABLES;
    }
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static TABLES: OnceLock<Mutex<HashMap<(u32, String), &'static LocaleCaseTables>>> = OnceLock::new();
    let m = TABLES.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (cp, icu_locale.to_string());
    let mut g = crate::thread::defer_lock(m);
    if let Some(&tbl) = g.get(&key) {
        return tbl;
    }
    let mut ctype = CTYPE;
    let mut lower = C_TABLES.lower;
    let mut upper = C_TABLES.upper;
    let mut wlower_latin1 = [0u16; 256];
    let mut wupper_latin1 = [0u16; 256];
    for u in 0u16..256 {
        wlower_latin1[u as usize] = crate::kernel32::string::case_map_unit_icu(icu_locale, u, false);
        wupper_latin1[u as usize] = crate::kernel32::string::case_map_unit_icu(icu_locale, u, true);
    }
    for b in 0u8..=0xFF {
        if cp == 65001 && b >= 0x80 {
            // Wine dlls/ucrtbase/tests/file.c checks the complete byte
            // range. Only valid UTF-8 starters have the LC_CTYPE lead
            // flag. This is independent of _setmbcp and _ismbblead.
            if (0xc2..=0xf4).contains(&b) {
                ctype[b as usize + 1] = _LEADBYTE;
            }
            continue;
        }
        let is_lead = cp != 65001 && unsafe { crate::kernel32::string::IsDBCSLeadByteEx(cp, b) != 0 };
        if is_lead {
            ctype[b as usize + 1] = _LEADBYTE;
            lower[b as usize] = b;
            upper[b as usize] = b;
            continue;
        }
        let ascii = b < 0x80 && has_ascii_prefix(cp);
        let unit = if ascii {
            Some(b as u16)
        } else {
            crate::kernel32::string::decode_cp_to_utf16_strict(cp, &[b], true)
                .ok()
                .filter(|u| u.len() == 1)
                .map(|u| u[0])
        };
        let Some(u) = unit else { continue };
        if !ascii {
            ctype[b as usize + 1] = crate::kernel32::string::ctype1(u) & 0x1FF;
        }
        // Apply locale-specific ICU case mapping BEFORE any ASCII fallback so Turkic locales
        // (`tr_TR`, `az_*`) map `'i'` -> `'İ'` (CP1254 `0xDD`) and `'I'` -> `'ı'` (`0xFD`).
        let lo_u = crate::kernel32::string::case_map_unit_icu(icu_locale, u, false);
        lower[b as usize] = if lo_u == u {
            b
        } else if cp == 65001 {
            if lo_u < 0x80 { lo_u as u8 } else { b }
        } else {
            crate::kernel32::string::encode_utf16_to_cp(cp, &[lo_u], None)
                .ok()
                .filter(|(out, used)| !used && out.len() == 1)
                .map(|(out, _)| out[0])
                .unwrap_or(b)
        };
        let up_u = crate::kernel32::string::case_map_unit_icu(icu_locale, u, true);
        upper[b as usize] = if up_u == u {
            b
        } else if cp == 65001 {
            if up_u < 0x80 { up_u as u8 } else { b }
        } else {
            crate::kernel32::string::encode_utf16_to_cp(cp, &[up_u], None)
                .ok()
                .filter(|(out, used)| !used && out.len() == 1)
                .map(|(out, _)| out[0])
                .unwrap_or(b)
        };
    }
    let leaked_loc: &'static str = Box::leak(icu_locale.to_string().into_boxed_str());
    let leaked: &'static LocaleCaseTables = Box::leak(Box::new(LocaleCaseTables {
        is_c: false,
        icu_locale: leaked_loc,
        ctype,
        lower,
        upper,
        wlower_latin1,
        wupper_latin1,
    }));
    g.insert(key, leaked);
    leaked
}

/// Base pointers for the Win64 _locale_t views. The classification array
/// includes EOF. The two case tables are indexed by an unsigned byte.
pub(super) fn locale_table_ptrs(cp: u32, icu_locale: &str) -> (*const u16, *const u8, *const u8) {
    let tables = tables_for_locale(cp, icu_locale);
    let ctype = if tables.is_c { &CTYPE } else { &tables.ctype };
    (ctype.as_ptr(), tables.lower.as_ptr(), tables.upper.as_ptr())
}

thread_local! {
    static THREAD_TABLES: std::cell::Cell<Option<&'static LocaleCaseTables>> =
        const { std::cell::Cell::new(None) };
}

/// Classification and folding use immutable tables so opting into a private
/// LC_CTYPE never updates the global CRT data slots.
pub(super) fn refresh_ctype_tables(cp: u32, icu_locale: &str, private: bool) {
    let tbl = tables_for_locale(cp, icu_locale);
    if private {
        THREAD_TABLES.set(Some(tbl));
    } else {
        ACTIVE_TABLES.store(
            tbl as *const LocaleCaseTables as *mut LocaleCaseTables,
            std::sync::atomic::Ordering::Release,
        );
    }
}

pub(super) fn clear_thread_ctype_tables() {
    THREAD_TABLES.set(None);
}

#[inline]
fn active_tables() -> &'static LocaleCaseTables {
    THREAD_TABLES.get().unwrap_or_else(|| unsafe {
        &*ACTIVE_TABLES.load(std::sync::atomic::Ordering::Acquire)
    })
}

unsafe fn tables_for_opt_locale(l: *mut c_void) -> &'static LocaleCaseTables {
    if l.is_null() {
        active_tables()
    } else {
        let (cp, icu_loc) = super::locale::ctype_cp_and_icu(l);
        tables_for_locale(cp, &icu_loc)
    }
}

pub unsafe extern "win64" fn __pctype_func() -> *const u16 {
    let tables = active_tables();
    let table = if tables.is_c { &CTYPE } else { &tables.ctype };
    table.as_ptr().add(1)
}
pub unsafe extern "win64" fn __pwctype_func() -> *const u16 {
    WCTYPE.as_ptr().add(1)
}

/// Classification of an `int` argument as ucrt does it (EOF and 0..=255) for `cp`.
fn cls_cp(c: i32, cp: u32) -> u16 {
    if (-1..=255).contains(&c) {
        tables_for_locale(cp, "").ctype[(c + 1) as usize]
    } else {
        0
    }
}

/// Classification of an `int` argument as ucrt does it (EOF and 0..=255).
fn cls(c: i32) -> u16 {
    if (-1..=255).contains(&c) {
        active_tables().ctype[(c + 1) as usize]
    } else {
        0
    }
}

pub unsafe extern "win64" fn _isctype(c: i32, mask: i32) -> i32 {
    (cls(c) & mask as u16) as i32
}
pub unsafe extern "win64" fn _isctype_l(c: i32, mask: i32, l: *mut c_void) -> i32 {
    (cls_cp(c, super::locale::locale_obj_cp(l)) & mask as u16) as i32
}

macro_rules! ctype_fn {
    ($($name:ident, $name_l:ident => $mask:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(c: i32) -> i32 { (cls(c) & ($mask)) as i32 }
        pub unsafe extern "win64" fn $name_l(c: i32, l: *mut c_void) -> i32 {
            (cls_cp(c, super::locale::locale_obj_cp(l)) & ($mask)) as i32
        }
    )*};
}

ctype_fn! {
    isalpha, _isalpha_l => ALPHA_MASK;
    isupper, _isupper_l => _UPPER;
    islower, _islower_l => _LOWER;
    isdigit, _isdigit_l => _DIGIT;
    isxdigit, _isxdigit_l => _HEX;
    isspace, _isspace_l => _SPACE;
    ispunct, _ispunct_l => _PUNCT;
    isalnum, _isalnum_l => ALPHA_MASK | _DIGIT;
    isprint, _isprint_l => ALPHA_MASK | _DIGIT | _PUNCT | _BLANK;
    isgraph, _isgraph_l => ALPHA_MASK | _DIGIT | _PUNCT;
    iscntrl, _iscntrl_l => _CONTROL;
}
// @exports isalpha _isalpha_l isupper _isupper_l islower _islower_l isdigit _isdigit_l isxdigit _isxdigit_l
// @exports isspace _isspace_l ispunct _ispunct_l isalnum _isalnum_l isprint _isprint_l isgraph _isgraph_l
// @exports iscntrl _iscntrl_l

pub unsafe extern "win64" fn isblank(c: i32) -> i32 {
    (c == b'\t' as i32 || cls(c) & _BLANK != 0) as i32
}
pub unsafe extern "win64" fn __isascii(c: i32) -> i32 {
    ((c as u32) < 0x80) as i32
}
pub unsafe extern "win64" fn __toascii(c: i32) -> i32 {
    c & 0x7F
}
pub unsafe extern "win64" fn __iscsym(c: i32) -> i32 {
    (cls(c) & (_ALPHA | _DIGIT) != 0 || c == b'_' as i32) as i32
}
pub unsafe extern "win64" fn __iscsymf(c: i32) -> i32 {
    (cls(c) & _ALPHA != 0 || c == b'_' as i32) as i32
}

#[inline(never)]
pub unsafe extern "win64" fn tolower(c: i32) -> i32 {
    if (0..=255).contains(&c) {
        active_tables().lower[c as usize] as i32
    } else {
        c
    }
}
#[inline(never)]
pub unsafe extern "win64" fn toupper(c: i32) -> i32 {
    if (0..=255).contains(&c) {
        active_tables().upper[c as usize] as i32
    } else {
        c
    }
}
pub unsafe extern "win64" fn _tolower(c: i32) -> i32 {
    c.wrapping_add(32)
}
pub unsafe extern "win64" fn _toupper(c: i32) -> i32 {
    c.wrapping_sub(32)
}
pub unsafe extern "win64" fn _tolower_l(c: i32, l: *mut c_void) -> i32 {
    if !(0..=255).contains(&c) {
        return c;
    }
    if l.is_null() {
        return active_tables().lower[c as usize] as i32;
    }
    let (cp, icu_loc) = super::locale::ctype_cp_and_icu(l);
    tables_for_locale(cp, &icu_loc).lower[c as usize] as i32
}
pub unsafe extern "win64" fn _toupper_l(c: i32, l: *mut c_void) -> i32 {
    if !(0..=255).contains(&c) {
        return c;
    }
    if l.is_null() {
        return active_tables().upper[c as usize] as i32;
    }
    let (cp, icu_loc) = super::locale::ctype_cp_and_icu(l);
    tables_for_locale(cp, &icu_loc).upper[c as usize] as i32
}

// Wide classification
#[inline]
fn wlow_with(tbl: &LocaleCaseTables, c: u16) -> u16 {
    if c < 256 {
        tbl.wlower_latin1[c as usize]
    } else if tbl.is_c {
        c
    } else {
        crate::kernel32::string::case_map_unit_icu(tbl.icu_locale, c, false)
    }
}

#[inline]
fn wup_with(tbl: &LocaleCaseTables, c: u16) -> u16 {
    if c < 256 {
        tbl.wupper_latin1[c as usize]
    } else if tbl.is_c {
        c
    } else {
        crate::kernel32::string::case_map_unit_icu(tbl.icu_locale, c, true)
    }
}

fn wlow(c: u16) -> u16 {
    wlow_with(active_tables(), c)
}
fn wup(c: u16) -> u16 {
    wup_with(active_tables(), c)
}

pub unsafe extern "win64" fn towlower(c: u16) -> u16 {
    wlow(c)
}
pub unsafe extern "win64" fn towupper(c: u16) -> u16 {
    wup(c)
}
pub unsafe extern "win64" fn _towlower_l(c: u16, l: *mut c_void) -> u16 {
    wlow_with(tables_for_opt_locale(l), c)
}
pub unsafe extern "win64" fn _towupper_l(c: u16, l: *mut c_void) -> u16 {
    wup_with(tables_for_opt_locale(l), c)
}

/// Wide ctype bits (same encoding as `_pctype`), Unicode-aware for c >= 0x80.
pub fn wctype_bits(c: u16) -> u16 {
    if c < 256 {
        return WCTYPE[c as usize + 1];
    }
    if c == u16::MAX { // WEOF
        return 0;
    }
    // Wine wcs.c forwards the full CTYPE1 word, including C1_DEFINED,
    // to iswctype for characters outside the fixed CRT byte table.
    crate::kernel32::string::ctype1(c)
}

// Keep the wint_t entry points literal. The Win64 ABI pass inserts low-16
// register guards for these signatures before macro expansion on ARM64.
pub unsafe extern "win64" fn iswalnum(c: u16) -> i32 {
    (wctype_bits(c) & (ALPHA_MASK | _DIGIT)) as i32
}
pub unsafe extern "win64" fn iswalpha(c: u16) -> i32 {
    (wctype_bits(c) & ALPHA_MASK) as i32
}
pub unsafe extern "win64" fn iswcntrl(c: u16) -> i32 {
    (wctype_bits(c) & _CONTROL) as i32
}
pub unsafe extern "win64" fn iswdigit(c: u16) -> i32 {
    (wctype_bits(c) & _DIGIT) as i32
}
pub unsafe extern "win64" fn iswgraph(c: u16) -> i32 {
    (wctype_bits(c) & (ALPHA_MASK | _DIGIT | _PUNCT)) as i32
}
pub unsafe extern "win64" fn iswlower(c: u16) -> i32 {
    (wctype_bits(c) & _LOWER) as i32
}
pub unsafe extern "win64" fn iswprint(c: u16) -> i32 {
    (wctype_bits(c) & (ALPHA_MASK | _DIGIT | _PUNCT | _BLANK)) as i32
}
pub unsafe extern "win64" fn iswpunct(c: u16) -> i32 {
    (wctype_bits(c) & _PUNCT) as i32
}
pub unsafe extern "win64" fn iswspace(c: u16) -> i32 {
    (wctype_bits(c) & _SPACE) as i32
}
pub unsafe extern "win64" fn iswupper(c: u16) -> i32 {
    (wctype_bits(c) & _UPPER) as i32
}
pub unsafe extern "win64" fn iswxdigit(c: u16) -> i32 {
    (wctype_bits(c) & _HEX) as i32
}
pub unsafe extern "win64" fn iswblank(c: u16) -> i32 {
    (c == b'\t' as u16 || wctype_bits(c) & _BLANK != 0) as i32
}
pub unsafe extern "win64" fn iswctype(c: u16, mask: u16) -> i32 {
    (wctype_bits(c) & mask) as i32
}
pub unsafe extern "win64" fn iswascii(c: u16) -> i32 {
    (c < 0x80) as i32
}
pub unsafe extern "win64" fn _iswctype_l(c: u16, mask: u16, _l: *mut c_void) -> i32 {
    (wctype_bits(c) & mask) as i32
}

// ---------------------------------------------------------------------------
// Narrow strings
// ---------------------------------------------------------------------------

#[inline(never)]
pub unsafe extern "win64" fn strlen(s: *const u8) -> usize {
    crate::strings::strlen(s)
}
pub unsafe extern "win64" fn strnlen(s: *const u8, n: usize) -> usize {
    if n == 0 || s.is_null() {
        return 0;
    }
    libc::strnlen(s.cast(), n)
}
#[inline(never)]
pub unsafe extern "win64" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    if a == b {
        return 0;
    }
    if a.is_null() {
        return -1;
    }
    if b.is_null() {
        return 1;
    }
    libc::strcmp(a.cast(), b.cast()).signum()
}
#[inline(never)]
pub unsafe extern "win64" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    if n == 0 || a == b {
        return 0;
    }
    if a.is_null() {
        return -1;
    }
    if b.is_null() {
        return 1;
    }
    libc::strncmp(a.cast(), b.cast(), n).signum()
}
pub(crate) unsafe fn checked_strnicmp(
    a: *const u8, b: *const u8, n: usize, locale: *mut c_void, invalid: fn(&str),
) -> i32 {
    if n == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() || n > i32::MAX as usize {
        errno::set(EINVAL);
        invalid("_strnicmp");
        return i32::MAX;
    }
    let tbl = tables_for_opt_locale(locale);
    for i in 0..n {
        let (x, y) = (tbl.lower[*a.add(i) as usize], tbl.lower[*b.add(i) as usize]);
        if x != y {
            return x as i32 - y as i32;
        }
        if x == 0 {
            return 0;
        }
    }
    0
}

pub unsafe extern "win64" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
    checked_strnicmp(a, b, i32::MAX as usize, std::ptr::null_mut(), invalid_parameter)
}
pub unsafe extern "win64" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    checked_strnicmp(a, b, n, std::ptr::null_mut(), invalid_parameter)
}
pub unsafe extern "win64" fn _stricmp_l(a: *const u8, b: *const u8, l: *mut c_void) -> i32 {
    checked_strnicmp(a, b, i32::MAX as usize, l, invalid_parameter)
}
pub unsafe extern "win64" fn _strnicmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    checked_strnicmp(a, b, n, l, invalid_parameter)
}
pub unsafe extern "win64" fn _strcmpi(a: *const u8, b: *const u8) -> i32 {
    _stricmp(a, b)
}
unsafe fn narrow_coll_impl(a: *const u8, b: *const u8, max: Option<usize>, ignore_case: bool) -> i32 {
    super::locale::narrow_coll(a, b, max, ignore_case, std::ptr::null_mut())
}

unsafe fn mbstrlen_cp(s: *const u8, cp: u32) -> usize {
    if s.is_null() {
        errno::set(EINVAL);
        invalid_parameter("_mbstrlen");
        return 0;
    }
    if cp == 0 {
        return strlen(s);
    }
    let bytes = std::slice::from_raw_parts(s, strlen(s));
    let mut i = 0usize;
    let mut count = 0usize;
    while i < bytes.len() {
        match super::convert::mb_decode_cp(cp, &bytes[i..]) {
            Ok(Some((_, used))) => {
                i += used;
                count += 1;
            }
            Ok(None) | Err(()) => {
                errno::set(super::errno::EILSEQ);
                return usize::MAX;
            }
        }
    }
    count
}

pub unsafe extern "win64" fn _mbstrlen(s: *const u8) -> usize {
    mbstrlen_cp(s, super::locale::mb_cp())
}

pub unsafe extern "win64" fn _mbstrlen_l(s: *const u8, l: *mut c_void) -> usize {
    mbstrlen_cp(s, super::locale::locale_obj_cp(l))
}

unsafe fn mbscmp_cp(mut s1: *const u8, mut s2: *const u8, cp: u32) -> i32 {
    if s1.is_null() || s2.is_null() {
        errno::set(EINVAL);
        invalid_parameter("_mbscmp");
        return i32::MAX; // _NLSCMPERROR
    }
    let is_dbcs = cp != 0 && cp != 65001;
    loop {
        let mut c1 = *s1 as u16;
        s1 = s1.add(1);
        if is_dbcs && c1 != 0 && crate::kernel32::string::IsDBCSLeadByteEx(cp, c1 as u8) != 0 {
            let t1 = *s1 as u16;
            if t1 == 0 {
                c1 = 0;
            } else {
                s1 = s1.add(1);
                c1 = (c1 << 8) | t1;
            }
        }
        let mut c2 = *s2 as u16;
        s2 = s2.add(1);
        if is_dbcs && c2 != 0 && crate::kernel32::string::IsDBCSLeadByteEx(cp, c2 as u8) != 0 {
            let t2 = *s2 as u16;
            if t2 == 0 {
                c2 = 0;
            } else {
                s2 = s2.add(1);
                c2 = (c2 << 8) | t2;
            }
        }
        if c1 != c2 {
            return if c1 < c2 { -1 } else { 1 };
        }
        if c1 == 0 {
            return 0;
        }
    }
}

pub unsafe extern "win64" fn _mbscmp(s1: *const u8, s2: *const u8) -> i32 {
    mbscmp_cp(s1, s2, super::locale::_getmbcp().max(0) as u32)
}

pub unsafe extern "win64" fn _mbscmp_l(s1: *const u8, s2: *const u8, l: *mut c_void) -> i32 {
    mbscmp_cp(s1, s2, super::locale::mbcs_cp(l))
}

// The _mbs family uses the snapshot's multibyte code page, independent
// of LC_CTYPE. Windows treats these as single- or double-byte operations,
// even when the separate restartable conversion routines support UTF-8.
// @exports _mbsdup
pub use self::_strdup as _mbsdup;

pub unsafe extern "win64" fn _mbsstr(haystack: *const u8, needle: *const u8) -> *mut u8 {
    super::mbcs::_mbsstr_l(haystack, needle, std::ptr::null_mut())
}

fn mb_error(name: &str, error: i32) -> i32 {
    errno::set(error);
    invalid_parameter(name);
    error
}

// Return the packed big-endian DBCS value and the number of non-NUL bytes.
// For a terminal orphan, _mbsnextc still returns lead << 8, but traversal
// must stop at its NUL. A hard byte limit never permits a second-byte read.
unsafe fn mb_at(s: *const u8, cp: u32, available: usize) -> (u32, usize) {
    if available == 0 || *s == 0 {
        return (0, 0);
    }
    if !mb_lead(cp, *s) {
        return (u32::from(*s), 1);
    }
    if available == 1 {
        return (0, 0);
    }
    let second = *s.add(1);
    ((u32::from(*s) << 8) | u32::from(second), 1 + usize::from(second != 0))
}

pub unsafe extern "win64" fn _mbsnextc_l(s: *const u8, l: *mut c_void) -> u32 {
    if s.is_null() { return 0; }
    mb_at(s, mbcs_cp(l), 2).0
}

pub unsafe extern "win64" fn _mbclen_l(s: *const u8, l: *mut c_void) -> usize {
    if s.is_null() { return 0; }
    mb_at(s, mbcs_cp(l), 2).1.max(1)
}

pub unsafe extern "win64" fn _mbsinc_l(s: *const u8, l: *mut c_void) -> *mut u8 {
    if s.is_null() { return std::ptr::null_mut(); }
    s.add(_mbclen_l(s, l)).cast_mut()
}

pub unsafe extern "win64" fn _mbsdec_l(
    start: *const u8, cur: *const u8, l: *mut c_void,
) -> *mut u8 {
    if start.is_null() || cur.is_null() {
        mb_error("_mbsdec_l", EINVAL);
        return std::ptr::null_mut();
    }
    if cur <= start { return std::ptr::null_mut(); }
    let prev = cur.sub(1);
    if super::locale::_ismbstrail_l(start, prev, l) != 0 {
        prev.sub(1).cast_mut()
    } else {
        prev.cast_mut()
    }
}

pub unsafe extern "win64" fn _mbsninc(s: *const u8, count: usize) -> *mut u8 {
    super::mbcs::_mbsninc_l(s, count, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _mbsnlen_l(s: *const u8, max: usize, l: *mut c_void) -> usize {
    if s.is_null() || max == 0 { return 0; }
    let cp = mbcs_cp(l);
    let (mut bytes, mut chars) = (0, 0);
    while bytes < max {
        let p = s.add(bytes);
        if *p == 0 { return chars; }
        let (value, width) = mb_at(p, cp, max - bytes);
        if width == 0 { break; }
        if value > 255 && width == 1 { return chars; }
        bytes += width;
        chars += 1;
    }
    // _mbsnlen returns the byte limit if there was no terminator in range.
    max
}

pub unsafe extern "win64" fn _mbslen_l(s: *const u8, l: *mut c_void) -> usize {
    _mbsnlen_l(s, usize::MAX, l)
}

pub unsafe extern "win64" fn _mbsnccnt_l(s: *const u8, max: usize, l: *mut c_void) -> usize {
    if max == 0 { return 0; }
    if s.is_null() {
        mb_error("_mbsnccnt_l", EINVAL);
        return 0;
    }
    let cp = mbcs_cp(l);
    let (mut bytes, mut chars) = (0, 0);
    while bytes < max {
        let (value, width) = mb_at(s.add(bytes), cp, max - bytes);
        if width == 0 { break; }
        bytes += width;
        chars += 1;
        if value > 255 && width == 1 { break; }
    }
    chars
}

pub unsafe extern "win64" fn _mbsnbcnt_l(s: *const u8, chars: usize, l: *mut c_void) -> usize {
    if chars == 0 { return 0; }
    if s.is_null() {
        mb_error("_mbsnbcnt_l", EINVAL);
        return 0;
    }
    let cp = mbcs_cp(l);
    let mut bytes = 0;
    for _ in 0..chars {
        let (value, width) = mb_at(s.add(bytes), cp, 2);
        if width == 0 { break; }
        if value > 255 && width == 1 {
            // The CRT includes the NUL that stands in for a missing trail byte.
            return bytes + 2;
        }
        bytes += width;
    }
    bytes
}

pub unsafe extern "win64" fn _mbccpy_s_l(
    dst: *mut u8, size: usize, copied: *mut i32, src: *const u8, l: *mut c_void,
) -> i32 {
    if !copied.is_null() { copied.write_unaligned(0); }
    if dst.is_null() || size == 0 { return mb_error("_mbccpy_s_l", EINVAL); }
    *dst = 0;
    if src.is_null() { return mb_error("_mbccpy_s_l", EINVAL); }
    let (value, width) = mb_at(src, mbcs_cp(l), 2);
    if value > 255 && width == 1 {
        if !copied.is_null() { copied.write_unaligned(1); }
        errno::set(super::errno::EILSEQ);
        return super::errno::EILSEQ;
    }
    let count = width.max(1);
    if count > size { return mb_error("_mbccpy_s_l", ERANGE); }
    std::ptr::copy(src, dst, count);
    if !copied.is_null() { copied.write_unaligned(count as i32); }
    0
}

pub unsafe extern "win64" fn _mbccpy_l(dst: *mut u8, src: *const u8, l: *mut c_void) {
    _mbccpy_s_l(dst, 2, std::ptr::null_mut(), src, l);
}

unsafe fn mb_find(mut s: *const u8, mut c: u32, cp: u32, last: bool) -> *mut u8 {
    let mut found = std::ptr::null_mut();
    if !matches!(cp, 932 | 936 | 949 | 950) { c &= 0xff; }
    loop {
        let (value, width) = mb_at(s, cp, 2);
        if value == c {
            found = s.cast_mut();
            if !last { return found; }
        }
        if width == 0 { return found; }
        s = s.add(width);
    }
}

pub unsafe extern "win64" fn _mbschr_l(s: *const u8, c: u32, l: *mut c_void) -> *mut u8 {
    if s.is_null() {
        mb_error("_mbschr_l", EINVAL);
        return std::ptr::null_mut();
    }
    mb_find(s, c, mbcs_cp(l), false)
}

pub unsafe extern "win64" fn _mbsrchr_l(s: *const u8, c: u32, l: *mut c_void) -> *mut u8 {
    if s.is_null() {
        mb_error("_mbsrchr_l", EINVAL);
        return std::ptr::null_mut();
    }
    mb_find(s, c, mbcs_cp(l), true)
}

unsafe fn mb_span(s: *const u8, set: *const u8, cp: u32, accept: bool) -> usize {
    let mut pos = 0;
    loop {
        let (value, width) = mb_at(s.add(pos), cp, 2);
        if width == 0 || mb_find(set, value, cp, false).is_null() == accept {
            return pos;
        }
        pos += width;
    }
}

pub unsafe extern "win64" fn _mbsspn_l(s: *const u8, set: *const u8, l: *mut c_void) -> usize {
    if s.is_null() || set.is_null() {
        mb_error("_mbsspn_l", EINVAL);
        return 0;
    }
    mb_span(s, set, mbcs_cp(l), true)
}

pub unsafe extern "win64" fn _mbscspn_l(s: *const u8, set: *const u8, l: *mut c_void) -> usize {
    if s.is_null() || set.is_null() {
        mb_error("_mbscspn_l", EINVAL);
        return 0;
    }
    mb_span(s, set, mbcs_cp(l), false)
}

pub unsafe extern "win64" fn _mbsspnp_l(s: *const u8, set: *const u8, l: *mut c_void) -> *mut u8 {
    let span = _mbsspn_l(s, set, l);
    if s.is_null() || set.is_null() || *s.add(span) == 0 { std::ptr::null_mut() }
    else { s.add(span).cast_mut() }
}

pub unsafe extern "win64" fn _mbspbrk_l(s: *const u8, set: *const u8, l: *mut c_void) -> *mut u8 {
    let span = _mbscspn_l(s, set, l);
    if s.is_null() || set.is_null() || *s.add(span) == 0 { std::ptr::null_mut() }
    else { s.add(span).cast_mut() }
}

pub unsafe extern "win64" fn _mbsrev_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
    if s.is_null() {
        mb_error("_mbsrev_l", EINVAL);
        return std::ptr::null_mut();
    }
    let cp = mbcs_cp(l);
    let mut p = s;
    while *p != 0 {
        if mb_lead(cp, *p) {
            if *p.add(1) == 0 {
                *p = 0;
                break;
            }
            std::ptr::swap(p, p.add(1));
            p = p.add(1);
        }
        p = p.add(1);
    }
    _strrev(s)
}

pub unsafe extern "win64" fn _mbstok_s_l(
    s: *mut u8, delim: *const u8, context: *mut *mut u8, l: *mut c_void,
) -> *mut u8 {
    if context.is_null() || delim.is_null() || (s.is_null() && context.read_unaligned().is_null()) {
        mb_error("_mbstok_s_l", EINVAL);
        return std::ptr::null_mut();
    }
    let cp = mbcs_cp(l);
    let p = if s.is_null() { context.read_unaligned() } else { s };
    let start = p.add(mb_span(p, delim, cp, true));
    if *start == 0 {
        context.write_unaligned(start);
        return std::ptr::null_mut();
    }
    let end = start.add(mb_span(start, delim, cp, false));
    let (_, width) = mb_at(end, cp, 2);
    if width != 0 {
        end.write_bytes(0, width);
    }
    context.write_unaligned(end.add(width));
    start
}

pub unsafe extern "win64" fn _mbstok_l(s: *mut u8, delim: *const u8, l: *mut c_void) -> *mut u8 {
    let ctx = crate::msvcrt::ptd::PTD.with(|ptd| ptd.mbstok_next.as_ptr());
    _mbstok_s_l(s, delim, ctx, l)
}

pub(super) fn mb_case(value: u32, cp: u32, upper: bool) -> u32 {
    if value < 128 && has_ascii_prefix(cp) {
        let b = value as u8;
        return u32::from(if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() });
    }
    if value > 0xffff || (value > 0xff && !mb_lead(cp, (value >> 8) as u8)) {
        return value;
    }
    let Some(unit) = mb_unit(cp, value) else { return value };
    let mapped = crate::kernel32::string::case_map_unit_icu("", unit, upper);
    if mapped == unit { return value; }
    match crate::kernel32::string::encode_utf16_to_cp(cp, &[mapped], None) {
        Ok((bytes, false)) if bytes.len() == 1 => u32::from(bytes[0]),
        Ok((bytes, false)) if bytes.len() == 2 => u32::from(u16::from_be_bytes([bytes[0], bytes[1]])),
        _ => value,
    }
}

pub unsafe extern "win64" fn _mbctolower_l(c: u32, l: *mut c_void) -> u32 {
    mb_case(c, mbcs_cp(l), false)
}
pub unsafe extern "win64" fn _mbctoupper_l(c: u32, l: *mut c_void) -> u32 {
    mb_case(c, mbcs_cp(l), true)
}

unsafe fn mb_cmp(
    mut a: *const u8, mut b: *const u8, mut count: usize, l: *mut c_void,
    by_bytes: bool, ignore_case: bool,
) -> i32 {
    if count == 0 { return 0; }
    if a.is_null() || b.is_null() {
        mb_error("multibyte comparison", EINVAL);
        return i32::MAX;
    }
    let cp = mbcs_cp(l);
    while count != 0 {
        if *a == 0 || *b == 0 {
            return (*a != 0) as i32 - (*b != 0) as i32;
        }
        let bound = if by_bytes { count } else { 2 };
        let (mut av, aw) = mb_at(a, cp, bound);
        let (mut bv, bw) = mb_at(b, cp, bound);
        if ignore_case {
            av = mb_case(av, cp, false);
            bv = mb_case(bv, cp, false);
        }
        if av != bv { return if av < bv { -1 } else { 1 }; }
        if aw == 0 || bw == 0 { break; }
        a = a.add(aw);
        b = b.add(bw);
        count -= if by_bytes { aw } else { 1 };
    }
    0
}

pub unsafe extern "win64" fn _mbsicmp_l(a: *const u8, b: *const u8, l: *mut c_void) -> i32 {
    mb_cmp(a, b, usize::MAX, l, false, true)
}
pub unsafe extern "win64" fn _mbsncmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    mb_cmp(a, b, n, l, false, false)
}
pub unsafe extern "win64" fn _mbsnicmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    mb_cmp(a, b, n, l, false, true)
}
pub unsafe extern "win64" fn _mbsnbcmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    mb_cmp(a, b, n, l, true, false)
}
// The private UCRT spelling lacks the second underscore in ucrtbase.spec.
// Stripping "_o_" alone would incorrectly look for mbsnbcmp_l.
// @exports _o_mbsnbcmp_l
pub use self::_mbsnbcmp_l as _o_mbsnbcmp_l;

pub unsafe extern "win64" fn _mbsnbicmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    mb_cmp(a, b, n, l, true, true)
}

// Copy routines differ in their units and terminator rules. The plain
// versions pad to the requested count, while checked versions always
// reserve a terminator and preserve bytes outside the stated capacity.
pub unsafe extern "win64" fn _mbsnbcpy_l(
    dst: *mut u8, src: *const u8, n: usize, l: *mut c_void,
) -> *mut u8 {
    if n == 0 { return dst; }
    if dst.is_null() || src.is_null() {
        mb_error("_mbsnbcpy_l", EINVAL);
        return std::ptr::null_mut();
    }
    let cp = mbcs_cp(l);
    let mut lead = false;
    let mut pos = 0;
    while pos < n && *src.add(pos) != 0 {
        let b = *src.add(pos);
        lead = !lead && mb_lead(cp, b);
        *dst.add(pos) = b;
        pos += 1;
    }
    if lead { *dst.add(pos - 1) = 0; }
    dst.add(pos).write_bytes(0, n - pos);
    dst
}

pub unsafe extern "win64" fn _mbsncpy_l(
    dst: *mut u8, src: *const u8, mut n: usize, l: *mut c_void,
) -> *mut u8 {
    if n == 0 { return dst; }
    if dst.is_null() || src.is_null() {
        mb_error("_mbsncpy_l", EINVAL);
        return std::ptr::null_mut();
    }
    let cp = mbcs_cp(l);
    let mut pos = 0;
    while n != 0 && *src.add(pos) != 0 {
        let (value, width) = mb_at(src.add(pos), cp, 2);
        n -= 1;
        if value > 255 && width == 1 {
            dst.add(pos).write_bytes(0, 2);
            pos += 2;
            break;
        }
        std::ptr::copy(src.add(pos), dst.add(pos), width);
        pos += width;
    }
    dst.add(pos).write_bytes(0, n);
    dst
}

pub unsafe extern "win64" fn _mbsnbcpy_s_l(
    dst: *mut u8, size: usize, src: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    if dst.is_null() || size == 0 { return EINVAL; }
    if src.is_null() { *dst = 0; return EINVAL; }
    if n == 0 { return 0; }
    let cp = mbcs_cp(l);
    let mut lead = false;
    let mut pos = 0;
    while pos < n.min(size) && *src.add(pos) != 0 {
        let b = *src.add(pos);
        lead = !lead && mb_lead(cp, b);
        *dst.add(pos) = b;
        pos += 1;
    }
    if lead { *dst.add(pos - 1) = 0; }
    // This family reports ERANGE directly. Wine's tests check that only
    // dst[0] is cleared after the prefix filled all available bytes.
    if pos == size { *dst = 0; return ERANGE; }
    *dst.add(pos) = 0;
    0
}

pub unsafe extern "win64" fn _mbscpy_s_l(
    dst: *mut u8, size: usize, src: *const u8, l: *mut c_void,
) -> i32 {
    _mbsnbcpy_s_l(dst, size, src, usize::MAX, l)
}

pub unsafe extern "win64" fn _mbsncpy_s_l(
    dst: *mut u8, size: usize, src: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    if dst.is_null() && size == 0 && n == 0 { return 0; }
    if dst.is_null() || size == 0 { return mb_error("_mbsncpy_s_l", EINVAL); }
    if src.is_null() {
        *dst = 0;
        return mb_error("_mbsncpy_s_l", EINVAL);
    }
    let cp = mbcs_cp(l);
    let mut pos = 0;
    for _ in 0..n {
        let (value, width) = mb_at(src.add(pos), cp, 2);
        if width == 0 { break; }
        if width == 1 && value > 255 {
            if n == usize::MAX { break; }
            *dst = 0;
            errno::set(super::errno::EILSEQ);
            return super::errno::EILSEQ;
        }
        if width >= size - pos {
            if n == usize::MAX {
                *dst.add(pos) = 0;
                return STRUNCATE;
            }
            *dst = 0;
            return mb_error("_mbsncpy_s_l", ERANGE);
        }
        std::ptr::copy(src.add(pos), dst.add(pos), width);
        pos += width;
    }
    *dst.add(pos) = 0;
    0
}

// Scan by character boundaries, since a trail byte can itself fall in
// the lead-byte range. Return the terminator offset and any orphan lead.
pub(super) unsafe fn mb_end(s: *const u8, size: usize, cp: u32) -> Option<(usize, bool)> {
    let mut pos = 0;
    let mut lead = false;
    while pos < size {
        let b = *s.add(pos);
        if b == 0 { return Some((pos - usize::from(lead), lead)); }
        lead = !lead && mb_lead(cp, b);
        pos += 1;
    }
    None
}

pub unsafe extern "win64" fn _mbscat_s_l(
    dst: *mut u8, size: usize, src: *const u8, l: *mut c_void,
) -> i32 {
    if dst.is_null() || src.is_null() { return mb_error("_mbscat_s_l", EINVAL); }
    let cp = mbcs_cp(l);
    let Some((start, orphan)) = mb_end(dst, size, cp) else {
        if size != 0 { *dst = 0; }
        return mb_error("_mbscat_s_l", EINVAL);
    };
    let mut pos = start;
    let mut lead = false;
    while pos < size && *src.add(pos - start) != 0 {
        let b = *src.add(pos - start);
        lead = !lead && mb_lead(cp, b);
        *dst.add(pos) = b;
        pos += 1;
    }
    if pos == size {
        *dst = 0;
        return mb_error("_mbscat_s_l", ERANGE);
    }
    *dst.add(pos - usize::from(lead)) = 0;
    if orphan || lead { super::errno::EILSEQ } else { 0 }
}

pub unsafe extern "win64" fn _mbsnbcat_s_l(
    dst: *mut u8, size: usize, src: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    if dst.is_null() && size == 0 && n == 0 { return 0; }
    if dst.is_null() || src.is_null() || size == 0 {
        if !dst.is_null() && size != 0 { *dst = 0; }
        return mb_error("_mbsnbcat_s_l", EINVAL);
    }
    let Some((start, _)) = mb_end(dst, size, mbcs_cp(l)) else {
        *dst = 0;
        errno::set(EINVAL);
        return EINVAL;
    };
    let copied = strnlen(src, n.min(size - start));
    std::ptr::copy(src, dst.add(start), copied);
    if copied == size - start {
        *dst = 0;
        errno::set(ERANGE);
        return ERANGE;
    }
    *dst.add(start + copied) = 0;
    0
}

pub unsafe extern "win64" fn _mbsnbcat_l(
    dst: *mut u8, src: *const u8, n: usize, l: *mut c_void,
) -> *mut u8 {
    if dst.is_null() || src.is_null() {
        mb_error("_mbsnbcat_l", EINVAL);
        return std::ptr::null_mut();
    }
    let Some((pos, _)) = mb_end(dst, usize::MAX, mbcs_cp(l)) else { return std::ptr::null_mut() };
    let bytes = strnlen(src, n);
    std::ptr::copy(src, dst.add(pos), bytes);
    *dst.add(pos + bytes) = 0;
    dst
}

pub unsafe extern "win64" fn _mbsncat_l(
    dst: *mut u8, src: *const u8, n: usize, l: *mut c_void,
) -> *mut u8 {
    if n == 0 { return dst; }
    if dst.is_null() || src.is_null() {
        mb_error("_mbsncat_l", EINVAL);
        return std::ptr::null_mut();
    }
    let cp = mbcs_cp(l);
    let Some((pos, _)) = mb_end(dst, usize::MAX, cp) else { return std::ptr::null_mut() };
    let mut bytes = 0;
    for _ in 0..n {
        let (value, width) = mb_at(src.add(bytes), cp, 2);
        if width == 0 || (width == 1 && value > 255) { break; }
        bytes += width;
    }
    std::ptr::copy(src, dst.add(pos), bytes);
    *dst.add(pos + bytes) = 0;
    dst
}

unsafe fn mb_set(s: *mut u8, value: u32, n: usize, by_bytes: bool, l: *mut c_void) -> *mut u8 {
    if n == 0 { return s; }
    if s.is_null() {
        mb_error("multibyte set", EINVAL);
        return std::ptr::null_mut();
    }
    if value < 256 || !matches!(mbcs_cp(l), 932 | 936 | 949 | 950) {
        return _strnset(s, value as i32, n);
    }
    let pair = (value as u16).to_be_bytes();
    let mut left = n;
    let mut p = s;
    while left != 0 && *p != 0 {
        if (by_bytes && left == 1) || *p.add(1) == 0 {
            *p = if by_bytes { b' ' } else { 0 };
            break;
        }
        *p = pair[0];
        *p.add(1) = pair[1];
        p = p.add(2);
        left -= if by_bytes { 2 } else { 1 };
    }
    s
}

pub unsafe extern "win64" fn _mbsset_l(s: *mut u8, c: u32, l: *mut c_void) -> *mut u8 {
    mb_set(s, c, usize::MAX, false, l)
}
pub unsafe extern "win64" fn _mbsnset_l(s: *mut u8, c: u32, n: usize, l: *mut c_void) -> *mut u8 {
    mb_set(s, c, n, false, l)
}
pub unsafe extern "win64" fn _mbsnbset_l(s: *mut u8, c: u32, n: usize, l: *mut c_void) -> *mut u8 {
    mb_set(s, c, n, true, l)
}

unsafe fn mb_change_case(s: *mut u8, size: usize, upper: bool, l: *mut c_void) -> i32 {
    if s.is_null() && size == 0 { return 0; }
    if s.is_null() || size == 0 { return mb_error("multibyte case conversion", EINVAL); }
    let cp = mbcs_cp(l);
    let Some((len, orphan)) = mb_end(s, size, cp) else {
        *s = 0;
        return mb_error("multibyte case conversion", EINVAL);
    };
    if orphan {
        *s = 0;
        errno::set(super::errno::EILSEQ);
        return super::errno::EILSEQ;
    }
    let mut pos = 0;
    while pos < len {
        let (value, width) = mb_at(s.add(pos), cp, len - pos);
        let mapped = mb_case(value, cp, upper);
        // In-place conversion must never grow a character into its neighbor.
        match width {
            1 if mapped <= 255 => *s.add(pos) = mapped as u8,
            2 if mapped > 255 => {
                *s.add(pos) = (mapped >> 8) as u8;
                *s.add(pos + 1) = mapped as u8;
            }
            0 => break,
            _ => {}
        }
        pos += width;
    }
    0
}

pub unsafe extern "win64" fn _mbslwr_s_l(s: *mut u8, n: usize, l: *mut c_void) -> i32 {
    mb_change_case(s, n, false, l)
}
pub unsafe extern "win64" fn _mbsupr_s_l(s: *mut u8, n: usize, l: *mut c_void) -> i32 {
    mb_change_case(s, n, true, l)
}
pub unsafe extern "win64" fn _mbslwr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
    if s.is_null() || mb_change_case(s, usize::MAX, false, l) != 0 { std::ptr::null_mut() } else { s }
}
pub unsafe extern "win64" fn _mbsupr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
    if s.is_null() || mb_change_case(s, usize::MAX, true, l) != 0 { std::ptr::null_mut() } else { s }
}

macro_rules! current_mb {
    ($name:ident, $local:ident, ($($arg:ident: $ty:ty),*) -> $ret:ty) => {
        pub unsafe extern "win64" fn $name($($arg: $ty),*) -> $ret {
            $local($($arg,)* std::ptr::null_mut())
        }
    };
}
current_mb!(_mbsncpy, _mbsncpy_l, (dst: *mut u8, src: *const u8, n: usize) -> *mut u8);
current_mb!(_mbsnbcpy, _mbsnbcpy_l, (dst: *mut u8, src: *const u8, n: usize) -> *mut u8);
current_mb!(_mbscpy_s, _mbscpy_s_l, (dst: *mut u8, size: usize, src: *const u8) -> i32);
current_mb!(_mbsnbcpy_s, _mbsnbcpy_s_l, (dst: *mut u8, size: usize, src: *const u8, n: usize) -> i32);
current_mb!(_mbsncpy_s, _mbsncpy_s_l, (dst: *mut u8, size: usize, src: *const u8, n: usize) -> i32);
current_mb!(_mbscat_s, _mbscat_s_l, (dst: *mut u8, size: usize, src: *const u8) -> i32);
current_mb!(_mbsnbcat_s, _mbsnbcat_s_l, (dst: *mut u8, size: usize, src: *const u8, n: usize) -> i32);
current_mb!(_mbsnbcat, _mbsnbcat_l, (dst: *mut u8, src: *const u8, n: usize) -> *mut u8);
current_mb!(_mbsncat, _mbsncat_l, (dst: *mut u8, src: *const u8, n: usize) -> *mut u8);
current_mb!(_mbsset, _mbsset_l, (s: *mut u8, c: u32) -> *mut u8);
current_mb!(_mbsnset, _mbsnset_l, (s: *mut u8, c: u32, n: usize) -> *mut u8);
current_mb!(_mbsnbset, _mbsnbset_l, (s: *mut u8, c: u32, n: usize) -> *mut u8);
current_mb!(_mbslwr, _mbslwr_l, (s: *mut u8) -> *mut u8);
current_mb!(_mbsupr, _mbsupr_l, (s: *mut u8) -> *mut u8);
current_mb!(_mbslwr_s, _mbslwr_s_l, (s: *mut u8, n: usize) -> i32);
current_mb!(_mbsupr_s, _mbsupr_s_l, (s: *mut u8, n: usize) -> i32);
// @exports _mbsncpy _mbsnbcpy _mbscpy_s _mbsnbcpy_s _mbsncpy_s _mbscat_s _mbsnbcat_s _mbsnbcat _mbsncat
// @exports _mbsset _mbsnset _mbsnbset _mbslwr _mbsupr _mbslwr_s _mbsupr_s
current_mb!(_mbsnextc, _mbsnextc_l, (s: *const u8) -> u32);
current_mb!(_mbclen, _mbclen_l, (s: *const u8) -> usize);
current_mb!(_mbsinc, _mbsinc_l, (s: *const u8) -> *mut u8);
current_mb!(_mbsdec, _mbsdec_l, (start: *const u8, cur: *const u8) -> *mut u8);
current_mb!(_mbslen, _mbslen_l, (s: *const u8) -> usize);
current_mb!(_mbsnlen, _mbsnlen_l, (s: *const u8, n: usize) -> usize);
current_mb!(_mbsnccnt, _mbsnccnt_l, (s: *const u8, n: usize) -> usize);
current_mb!(_mbsnbcnt, _mbsnbcnt_l, (s: *const u8, n: usize) -> usize);
current_mb!(_mbccpy, _mbccpy_l, (dst: *mut u8, src: *const u8) -> ());
current_mb!(_mbccpy_s, _mbccpy_s_l, (dst: *mut u8, n: usize, copied: *mut i32, src: *const u8) -> i32);
current_mb!(_mbschr, _mbschr_l, (s: *const u8, c: u32) -> *mut u8);
current_mb!(_mbsrchr, _mbsrchr_l, (s: *const u8, c: u32) -> *mut u8);
current_mb!(_mbsspn, _mbsspn_l, (s: *const u8, set: *const u8) -> usize);
current_mb!(_mbscspn, _mbscspn_l, (s: *const u8, set: *const u8) -> usize);
current_mb!(_mbsspnp, _mbsspnp_l, (s: *const u8, set: *const u8) -> *mut u8);
current_mb!(_mbspbrk, _mbspbrk_l, (s: *const u8, set: *const u8) -> *mut u8);
current_mb!(_mbsrev, _mbsrev_l, (s: *mut u8) -> *mut u8);
current_mb!(_mbstok, _mbstok_l, (s: *mut u8, delim: *const u8) -> *mut u8);
current_mb!(_mbstok_s, _mbstok_s_l, (s: *mut u8, delim: *const u8, ctx: *mut *mut u8) -> *mut u8);
current_mb!(_mbctolower, _mbctolower_l, (c: u32) -> u32);
current_mb!(_mbctoupper, _mbctoupper_l, (c: u32) -> u32);
current_mb!(_mbsicmp, _mbsicmp_l, (a: *const u8, b: *const u8) -> i32);
current_mb!(_mbsncmp, _mbsncmp_l, (a: *const u8, b: *const u8, n: usize) -> i32);
current_mb!(_mbsnicmp, _mbsnicmp_l, (a: *const u8, b: *const u8, n: usize) -> i32);
current_mb!(_mbsnbcmp, _mbsnbcmp_l, (a: *const u8, b: *const u8, n: usize) -> i32);
current_mb!(_mbsnbicmp, _mbsnbicmp_l, (a: *const u8, b: *const u8, n: usize) -> i32);
// @exports _mbsnextc _mbclen _mbsinc _mbsdec _mbslen _mbsnlen _mbsnccnt _mbsnbcnt _mbccpy _mbccpy_s
// @exports _mbschr _mbsrchr _mbsspn _mbscspn _mbsspnp _mbspbrk _mbsrev _mbstok _mbstok_s
// @exports _mbctolower _mbctoupper _mbsicmp _mbsncmp _mbsnicmp _mbsnbcmp _mbsnbicmp

pub unsafe extern "win64" fn strcoll(a: *const u8, b: *const u8) -> i32 {
    narrow_coll_impl(a, b, None, false)
}
pub unsafe extern "win64" fn _stricoll(a: *const u8, b: *const u8) -> i32 {
    narrow_coll_impl(a, b, None, true)
}
pub unsafe extern "win64" fn _strncoll(a: *const u8, b: *const u8, n: usize) -> i32 {
    narrow_coll_impl(a, b, Some(n), false)
}
pub unsafe extern "win64" fn _strnicoll(a: *const u8, b: *const u8, n: usize) -> i32 {
    narrow_coll_impl(a, b, Some(n), true)
}
pub unsafe extern "win64" fn strxfrm(d: *mut u8, s: *const u8, n: usize) -> usize {
    super::locale::_strxfrm_l(d, s, n, std::ptr::null_mut())
}

pub unsafe extern "win64" fn strcpy(d: *mut u8, s: *const u8) -> *mut u8 {
    std::ptr::copy(s, d, strlen(s) + 1);
    d
}
pub unsafe extern "win64" fn strcat(d: *mut u8, s: *const u8) -> *mut u8 {
    strcpy(d.add(strlen(d)), s);
    d
}
#[inline(never)]
pub unsafe extern "win64" fn strncpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    if n == 0 || d.is_null() || s.is_null() {
        return d;
    }
    libc::strncpy(d.cast(), s.cast(), n).cast()
}
pub unsafe extern "win64" fn strncat(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    let dl = strlen(d);
    let mut i = 0;
    while i < n && *s.add(i) != 0 {
        *d.add(dl + i) = *s.add(i);
        i += 1;
    }
    *d.add(dl + i) = 0;
    d
}

const TRUNCATE: usize = usize::MAX;

// The public entry points have the same argument types across generations,
// but only UCRT consults a thread-local invalid-parameter handler. Pass the
// dispatch function down explicitly. A handler can re-enter a different CRT.
#[derive(Clone, Copy)]
pub(crate) enum StringOp {
    Copy,
    CopyN(usize),
    Append,
    AppendN(usize),
    LegacyAppendN(usize),
}

pub(crate) unsafe fn checked_assign<T: Copy + Default + PartialEq>(
    what: &str,
    d: *mut T,
    size: usize,
    s: *const T,
    op: StringOp,
    invalid: fn(&str),
) -> i32 {
    let fail = |error| {
        if !d.is_null() && size != 0 {
            d.write_unaligned(T::default());
        }
        errno::set(error);
        invalid(what);
        error
    };
    if matches!(op, StringOp::CopyN(0) | StringOp::AppendN(0)) && d.is_null() && size == 0 {
        return 0;
    }
    if d.is_null() || size == 0 {
        return fail(EINVAL);
    }
    match op {
        StringOp::CopyN(0) => {
            d.write_unaligned(T::default());
            return 0;
        }
        // Wine's pre-UCRT append checks the destination pointer first,
        // but skips its terminator check when no characters are requested.
        StringOp::LegacyAppendN(0) => return 0,
        _ => {}
    }
    if s.is_null() && !matches!(op, StringOp::AppendN(0)) {
        return fail(EINVAL);
    }

    // Keep wchar_t lengths in code units. x86 callers can point at odd
    // addresses, including an odd destination for the terminating NUL.
    let width = std::mem::size_of::<T>();
    let size = size.min(isize::MAX as usize / width);
    let mut offset = 0;
    if matches!(op, StringOp::Append | StringOp::AppendN(_) | StringOp::LegacyAppendN(_)) {
        while offset < size && d.add(offset).read_unaligned() != T::default() {
            offset += 1;
        }
        if offset == size {
            return fail(EINVAL);
        }
    }
    if matches!(op, StringOp::AppendN(0)) {
        return 0;
    }
    let room = size - offset;
    let (limit, truncate) = match op {
        StringOp::CopyN(count) | StringOp::AppendN(count) | StringOp::LegacyAppendN(count) => {
            (room.min(count), count == TRUNCATE)
        }
        _ => (room, false),
    };
    let mut len = 0;
    while len < limit && s.add(len).read_unaligned() != T::default() {
        len += 1;
    }
    let dst = d.add(offset);
    let result = if len == room {
        if !truncate {
            // The release CRT has already copied these units before
            // resetting the first one. The tail is observable in Wine
            // dlls/msvcrt/tests/string.c test_strcpy_s and test_strcat_s.
            std::ptr::copy(s.cast::<u8>(), dst.cast::<u8>(), len * width);
            return fail(ERANGE);
        }
        len -= 1;
        STRUNCATE
    } else {
        0
    };
    std::ptr::copy(s.cast::<u8>(), dst.cast::<u8>(), len * width);
    dst.add(len).write_unaligned(T::default());
    result
}

pub unsafe extern "win64" fn strcpy_s(d: *mut u8, sz: usize, s: *const u8) -> i32 {
    checked_assign("strcpy_s", d, sz, s, StringOp::Copy, invalid_parameter)
}
pub unsafe extern "win64" fn strcat_s(d: *mut u8, sz: usize, s: *const u8) -> i32 {
    checked_assign("strcat_s", d, sz, s, StringOp::Append, invalid_parameter)
}
pub unsafe extern "win64" fn strncpy_s(d: *mut u8, sz: usize, s: *const u8, count: usize) -> i32 {
    checked_assign("strncpy_s", d, sz, s, StringOp::CopyN(count), invalid_parameter)
}
pub unsafe extern "win64" fn strncat_s(d: *mut u8, sz: usize, s: *const u8, count: usize) -> i32 {
    checked_assign("strncat_s", d, sz, s, StringOp::AppendN(count), invalid_parameter)
}

pub unsafe extern "win64" fn _strdup(s: *const u8) -> *mut u8 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let n = strlen(s) + 1;
    let p = heap::alloc(n, false) as *mut u8;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(s, p, n);
    }
    p
}

fn in_set(set: *const u8, c: u8) -> bool {
    unsafe {
        let mut p = set;
        while *p != 0 {
            if *p == c {
                return true;
            }
            p = p.add(1);
        }
    }
    false
}

pub unsafe extern "win64" fn strspn(s: *const u8, set: *const u8) -> usize {
    let mut i = 0;
    while *s.add(i) != 0 && in_set(set, *s.add(i)) {
        i += 1;
    }
    i
}
pub unsafe extern "win64" fn strcspn(s: *const u8, set: *const u8) -> usize {
    let mut i = 0;
    while *s.add(i) != 0 && !in_set(set, *s.add(i)) {
        i += 1;
    }
    i
}
pub unsafe extern "win64" fn strpbrk(s: *const u8, set: *const u8) -> *const u8 {
    let i = strcspn(s, set);
    if *s.add(i) != 0 {
        s.add(i)
    } else {
        std::ptr::null()
    }
}

pub(crate) unsafe fn checked_strtok_s(
    s: *mut u8,
    delim: *const u8,
    ctx: *mut *mut u8,
    invalid: fn(&str),
) -> *mut u8 {
    if delim.is_null() || ctx.is_null() || (s.is_null() && ctx.read_unaligned().is_null()) {
        errno::set(EINVAL);
        invalid("strtok_s");
        return std::ptr::null_mut();
    }
    let mut p = if s.is_null() { ctx.read_unaligned() } else { s };
    p = p.add(strspn(p, delim));
    if p.read_unaligned() == 0 {
        ctx.write_unaligned(p);
        return std::ptr::null_mut();
    }
    let start = p;
    p = p.add(strcspn(p, delim));
    if p.read_unaligned() != 0 {
        p.write_unaligned(0);
        p = p.add(1);
    }
    ctx.write_unaligned(p);
    start
}

pub unsafe extern "win64" fn strtok_s(s: *mut u8, delim: *const u8, ctx: *mut *mut u8) -> *mut u8 {
    checked_strtok_s(s, delim, ctx, invalid_parameter)
}
pub(crate) unsafe fn checked_strtok(
    s: *mut u8,
    delim: *const u8,
    invalid: fn(&str),
) -> *mut u8 {
    let ctx = crate::msvcrt::ptd::PTD.with(|ptd| ptd.strtok_next.as_ptr());
    if s.is_null() && ctx.read_unaligned().is_null() {
        return std::ptr::null_mut();
    }
    checked_strtok_s(s, delim, ctx, invalid)
}

pub unsafe extern "win64" fn strtok(s: *mut u8, delim: *const u8) -> *mut u8 {
    checked_strtok(s, delim, invalid_parameter)
}

pub unsafe extern "win64" fn __strncnt(s: *const u8, n: usize) -> usize {
    strnlen(s, n)
}

// Validate the terminator before converting. A failing bounded conversion
// must leave the buffer empty, with no partially converted suffix.
unsafe fn case_string<T: Copy + Default + PartialEq>(
    s: *mut T,
    size: usize,
    what: &str,
    invalid: fn(&str),
    map: impl Fn(T) -> T,
) -> i32 {
    if !s.is_null() && size != 0 {
        for end in 0..size {
            if s.add(end).read_unaligned() == T::default() {
                for i in 0..end {
                    let p = s.add(i);
                    p.write_unaligned(map(p.read_unaligned()));
                }
                return 0;
            }
        }
        s.write_unaligned(T::default());
    }
    errno::set(EINVAL);
    invalid(what);
    EINVAL
}

pub(crate) unsafe fn checked_case_narrow(
    s: *mut u8, size: usize, locale: *mut c_void, upper: bool, invalid: fn(&str),
) -> i32 {
    let table = tables_for_opt_locale(locale);
    if upper {
        case_string(s, size, "_strupr_s", invalid, |c| table.upper[c as usize])
    } else {
        case_string(s, size, "_strlwr_s", invalid, |c| table.lower[c as usize])
    }
}

pub(crate) unsafe fn checked_case_wide(
    s: *mut u16, size: usize, locale: *mut c_void, upper: bool, invalid: fn(&str),
) -> i32 {
    let table = tables_for_opt_locale(locale);
    if upper {
        case_string(s, size, "_wcsupr_s", invalid, |c| wup_with(table, c))
    } else {
        case_string(s, size, "_wcslwr_s", invalid, |c| wlow_with(table, c))
    }
}

pub unsafe extern "win64" fn _strlwr_s_l(s: *mut u8, sz: usize, l: *mut c_void) -> i32 {
    checked_case_narrow(s, sz, l, false, invalid_parameter)
}
pub unsafe extern "win64" fn _strlwr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
    _strlwr_s_l(s, usize::MAX, l);
    s
}
pub unsafe extern "win64" fn _strlwr(s: *mut u8) -> *mut u8 {
    _strlwr_l(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _strlwr_s(s: *mut u8, sz: usize) -> i32 {
    _strlwr_s_l(s, sz, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _strupr_s_l(s: *mut u8, sz: usize, l: *mut c_void) -> i32 {
    checked_case_narrow(s, sz, l, true, invalid_parameter)
}
pub unsafe extern "win64" fn _strupr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
    _strupr_s_l(s, usize::MAX, l);
    s
}
pub unsafe extern "win64" fn _strupr(s: *mut u8) -> *mut u8 {
    _strupr_l(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _strupr_s(s: *mut u8, sz: usize) -> i32 {
    _strupr_s_l(s, sz, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _strrev(s: *mut u8) -> *mut u8 {
    let n = strlen(s);
    std::slice::from_raw_parts_mut(s, n).reverse();
    s
}
pub unsafe extern "win64" fn _strset(s: *mut u8, c: i32) -> *mut u8 {
    std::ptr::write_bytes(s, c as u8, strlen(s));
    s
}
pub unsafe extern "win64" fn _strnset(s: *mut u8, c: i32, n: usize) -> *mut u8 {
    std::ptr::write_bytes(s, c as u8, strnlen(s, n));
    s
}

// Reserve the last element for the original NUL. Even after the replacement
// count is exhausted the CRT checks that a terminator exists within size.
pub(crate) unsafe fn checked_set<T: Copy + Default + PartialEq>(
    what: &str,
    s: *mut T,
    size: usize,
    value: T,
    count: usize,
    invalid: fn(&str),
) -> i32 {
    if s.is_null() && size == 0 && count == 0 {
        return 0;
    }
    if !s.is_null() && size != 0 {
        for i in 0..size {
            let p = s.add(i);
            if p.read_unaligned() == T::default() {
                return 0;
            }
            if i < count && i < size - 1 {
                p.write_unaligned(value);
            }
        }
        s.write_unaligned(T::default());
    }
    errno::set(EINVAL);
    invalid(what);
    EINVAL
}

pub unsafe extern "win64" fn _strset_s(s: *mut u8, size: usize, c: i32) -> i32 {
    checked_set("_strset_s", s, size, c as u8, usize::MAX, invalid_parameter)
}
pub unsafe extern "win64" fn _strnset_s(s: *mut u8, size: usize, c: i32, count: usize) -> i32 {
    checked_set("_strnset_s", s, size, c as u8, count, invalid_parameter)
}
pub unsafe extern "win64" fn _wcsset_s(s: *mut u16, size: usize, c: u16) -> i32 {
    checked_set("_wcsset_s", s, size, c, usize::MAX, invalid_parameter)
}
pub unsafe extern "win64" fn _wcsnset_s(s: *mut u16, size: usize, c: u16, count: usize) -> i32 {
    checked_set("_wcsnset_s", s, size, c, count, invalid_parameter)
}

pub unsafe extern "win64" fn _swab(src: *const u8, dst: *mut u8, len: i32) {
    // Reading both bytes before writing also handles in-place swaps.
    for pair in 0..(len.max(0) as usize / 2) {
        let i = 2 * pair;
        let (a, b) = (*src.add(i), *src.add(i + 1));
        *dst.add(i) = b;
        *dst.add(i + 1) = a;
    }
}

pub unsafe extern "win64" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    crate::misc::vcruntime140::memcpy(dst, src, n)
}
pub unsafe extern "win64" fn memmove(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    crate::misc::vcruntime140::memmove(dst, src, n)
}
pub unsafe extern "win64" fn memset(dst: *mut c_void, c: i32, n: usize) -> *mut c_void {
    crate::misc::vcruntime140::memset(dst, c, n)
}
pub unsafe extern "win64" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    crate::misc::vcruntime140::memcmp(a, b, n)
}
pub unsafe extern "win64" fn memchr(s: *const c_void, c: i32, n: usize) -> *mut c_void {
    crate::misc::vcruntime140::memchr(s, c, n)
}
pub unsafe extern "win64" fn strchr(s: *const std::ffi::c_char, c: i32) -> *mut std::ffi::c_char {
    crate::misc::vcruntime140::strchr(s, c)
}
pub unsafe extern "win64" fn strrchr(s: *const std::ffi::c_char, c: i32) -> *mut std::ffi::c_char {
    crate::misc::vcruntime140::strrchr(s, c)
}
pub unsafe extern "win64" fn strstr(
    haystack: *const std::ffi::c_char,
    needle: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    crate::misc::vcruntime140::strstr(haystack, needle)
}

// Per Microsoft Learn memcpy_s and memmove_s, a failed copy clears the
// destination, while a failed move leaves it untouched. Both count elements,
// including wchar_t on the wide forms. Zero-length calls may use null pointers.
pub(crate) unsafe fn checked_memory<T>(
    what: &str,
    dst: *mut T,
    capacity: usize,
    src: *const T,
    count: usize,
    clear_on_error: bool,
    invalid: fn(&str),
) -> i32 {
    if count == 0 {
        return 0;
    }
    let width = std::mem::size_of::<T>();
    let limit = isize::MAX as usize / width;
    let problem = if dst.is_null() || src.is_null() {
        EINVAL
    } else if capacity < count || count > limit || (width > 1 && capacity > limit) {
        ERANGE
    } else {
        // Preserve the existing CRT tolerance for overlapping byte ranges.
        std::ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), count * width);
        return 0;
    };
    if clear_on_error && !dst.is_null() && capacity != 0 && capacity <= limit {
        let bytes = capacity * width;
        if crate::kernel32::memory::inaccessible(dst as usize, bytes, true).is_none() {
            std::ptr::write_bytes(dst.cast::<u8>(), 0, bytes);
        }
    }
    errno::set(problem);
    invalid(what);
    problem
}

pub unsafe extern "win64" fn memcpy_s(d: *mut c_void, dsz: usize, s: *const c_void, n: usize) -> i32 {
    checked_memory("memcpy_s", d.cast::<u8>(), dsz, s.cast(), n, true, invalid_parameter)
}
pub unsafe extern "win64" fn memmove_s(d: *mut c_void, dsz: usize, s: *const c_void, n: usize) -> i32 {
    checked_memory("memmove_s", d.cast::<u8>(), dsz, s.cast(), n, false, invalid_parameter)
}
pub unsafe extern "win64" fn wmemcpy_s(d: *mut u16, dsz: usize, s: *const u16, n: usize) -> i32 {
    checked_memory("wmemcpy_s", d, dsz, s, n, true, invalid_parameter)
}
pub unsafe extern "win64" fn wmemmove_s(d: *mut u16, dsz: usize, s: *const u16, n: usize) -> i32 {
    checked_memory("wmemmove_s", d, dsz, s, n, false, invalid_parameter)
}
pub(crate) unsafe fn checked_memicmp(
    a: *const u8,
    b: *const u8,
    n: usize,
    l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    if n == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() {
        errno::set(EINVAL);
        invalid("_memicmp_l");
        return i32::MAX;
    }
    let tbl = tables_for_opt_locale(l);
    for i in 0..n {
        let x = tbl.lower[*a.add(i) as usize];
        let y = tbl.lower[*b.add(i) as usize];
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

pub unsafe extern "win64" fn _memicmp_l(a: *const u8, b: *const u8, n: usize, l: *mut c_void) -> i32 {
    checked_memicmp(a, b, n, l, invalid_parameter)
}
pub unsafe extern "win64" fn _memicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    _memicmp_l(a, b, n, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _memccpy(d: *mut u8, s: *const u8, c: i32, n: usize) -> *mut u8 {
    for i in 0..n {
        *d.add(i) = *s.add(i);
        if *s.add(i) == c as u8 {
            return d.add(i + 1);
        }
    }
    std::ptr::null_mut()
}

// ---------------------------------------------------------------------------
// Wide strings
// ---------------------------------------------------------------------------

#[inline(never)]
pub unsafe extern "win64" fn wcslen(s: *const u16) -> usize {
    crate::strings::wcslen(s)
}
pub unsafe extern "win64" fn wcsnlen(s: *const u16, n: usize) -> usize {
    crate::strings::wcsnlen(s, n)
}
// tchar.h declares __wcsncnt(const wchar_t *, size_t).
// @exports __wcsncnt
pub use self::wcsnlen as __wcsncnt;

pub unsafe extern "win64" fn wcscmp(a: *const u16, b: *const u16) -> i32 {
    crate::strings::wcsncmp(a, b, usize::MAX)
}
pub unsafe extern "win64" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    crate::strings::wcsncmp(a, b, n)
}
pub(crate) unsafe fn checked_wcsnicmp(
    a: *const u16, b: *const u16, n: usize, locale: *mut c_void, invalid: fn(&str),
) -> i32 {
    if n == 0 {
        return 0;
    }
    if a.is_null() || b.is_null() {
        errno::set(EINVAL);
        invalid("_wcsnicmp");
        return i32::MAX;
    }
    let tbl = tables_for_opt_locale(locale);
    for i in 0..n {
        let ca = std::ptr::read_unaligned(a.add(i));
        let cb = std::ptr::read_unaligned(b.add(i));
        let (x, y) = (wlow_with(tbl, ca), wlow_with(tbl, cb));
        if x != y {
            return x as i32 - y as i32;
        }
        if x == 0 {
            return 0;
        }
    }
    0
}

pub unsafe extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
    checked_wcsnicmp(a, b, usize::MAX, std::ptr::null_mut(), invalid_parameter)
}
pub unsafe extern "win64" fn _wcsnicmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    checked_wcsnicmp(a, b, n, std::ptr::null_mut(), invalid_parameter)
}
pub unsafe extern "win64" fn _wcsicmp_l(a: *const u16, b: *const u16, l: *mut c_void) -> i32 {
    checked_wcsnicmp(a, b, usize::MAX, l, invalid_parameter)
}
pub unsafe extern "win64" fn _wcsnicmp_l(a: *const u16, b: *const u16, n: usize, l: *mut c_void) -> i32 {
    checked_wcsnicmp(a, b, n, l, invalid_parameter)
}
unsafe fn wide_coll_impl(a: *const u16, b: *const u16, max: Option<usize>, ignore_case: bool) -> i32 {
    super::locale::wide_coll(a, b, max, ignore_case, std::ptr::null_mut())
}

pub unsafe extern "win64" fn wcscoll(a: *const u16, b: *const u16) -> i32 {
    wide_coll_impl(a, b, None, false)
}
pub unsafe extern "win64" fn _wcsicoll(a: *const u16, b: *const u16) -> i32 {
    wide_coll_impl(a, b, None, true)
}
pub unsafe extern "win64" fn _wcsncoll(a: *const u16, b: *const u16, n: usize) -> i32 {
    wide_coll_impl(a, b, Some(n), false)
}
pub unsafe extern "win64" fn _wcsnicoll(a: *const u16, b: *const u16, n: usize) -> i32 {
    wide_coll_impl(a, b, Some(n), true)
}
pub unsafe extern "win64" fn wcsxfrm(d: *mut u16, s: *const u16, n: usize) -> usize {
    super::locale::_wcsxfrm_l(d, s, n, std::ptr::null_mut())
}
pub unsafe extern "win64" fn wcschr(s: *const u16, c: u16) -> *mut u16 {
    crate::misc::vcruntime140::wcschr(s, c)
}
pub unsafe extern "win64" fn wcsrchr(s: *const u16, c: u16) -> *mut u16 {
    crate::misc::vcruntime140::wcsrchr(s, c)
}
pub unsafe extern "win64" fn wcsstr(haystack: *const u16, needle: *const u16) -> *mut u16 {
    crate::misc::vcruntime140::wcsstr(haystack, needle)
}
unsafe fn copy_wide(src: *const u16, dst: *mut u16, units: usize) {
    // A typed ptr::copy would require aligned UTF-16 guest buffers.
    std::ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), units * 2);
}

pub unsafe extern "win64" fn wcscpy(d: *mut u16, s: *const u16) -> *mut u16 {
    copy_wide(s, d, wcslen(s) + 1);
    d
}
pub unsafe extern "win64" fn wcscat(d: *mut u16, s: *const u16) -> *mut u16 {
    wcscpy(d.add(wcslen(d)), s);
    d
}
pub unsafe extern "win64" fn wcsncpy(d: *mut u16, s: *const u16, n: usize) -> *mut u16 {
    let len = crate::strings::wcsnlen(s, n);
    if len > 0 {
        copy_wide(s, d, len);
    }
    if len < n {
        std::ptr::write_bytes(d.add(len).cast::<u8>(), 0, (n - len) * 2);
    }
    d
}
pub unsafe extern "win64" fn wcsncat(d: *mut u16, s: *const u16, n: usize) -> *mut u16 {
    let dl = wcslen(d);
    let sl = crate::strings::wcsnlen(s, n);
    if sl > 0 {
        copy_wide(s, d.add(dl), sl);
    }
    d.add(dl + sl).write_unaligned(0);
    d
}

pub unsafe extern "win64" fn wcscpy_s(d: *mut u16, sz: usize, s: *const u16) -> i32 {
    checked_assign("wcscpy_s", d, sz, s, StringOp::Copy, invalid_parameter)
}
pub unsafe extern "win64" fn wcscat_s(d: *mut u16, sz: usize, s: *const u16) -> i32 {
    checked_assign("wcscat_s", d, sz, s, StringOp::Append, invalid_parameter)
}
pub unsafe extern "win64" fn wcsncpy_s(d: *mut u16, sz: usize, s: *const u16, count: usize) -> i32 {
    checked_assign("wcsncpy_s", d, sz, s, StringOp::CopyN(count), invalid_parameter)
}
pub unsafe extern "win64" fn wcsncat_s(d: *mut u16, sz: usize, s: *const u16, count: usize) -> i32 {
    checked_assign("wcsncat_s", d, sz, s, StringOp::AppendN(count), invalid_parameter)
}

pub unsafe extern "win64" fn _wcsdup(s: *const u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let n = wcslen(s) + 1;
    let p = heap::alloc(n * 2, false) as *mut u16;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(s as *const u8, p as *mut u8, n * 2);
    }
    p
}

fn win_set(set: *const u16, c: u16) -> bool {
    unsafe {
        let mut p = set;
        while p.read_unaligned() != 0 {
            if p.read_unaligned() == c {
                return true;
            }
            p = p.add(1);
        }
    }
    false
}
pub unsafe extern "win64" fn wcsspn(s: *const u16, set: *const u16) -> usize {
    let mut i = 0;
    while s.add(i).read_unaligned() != 0 && win_set(set, s.add(i).read_unaligned()) {
        i += 1;
    }
    i
}
pub unsafe extern "win64" fn wcscspn(s: *const u16, set: *const u16) -> usize {
    let mut i = 0;
    while s.add(i).read_unaligned() != 0 && !win_set(set, s.add(i).read_unaligned()) {
        i += 1;
    }
    i
}
pub unsafe extern "win64" fn wcspbrk(s: *const u16, set: *const u16) -> *const u16 {
    let i = wcscspn(s, set);
    if s.add(i).read_unaligned() != 0 {
        s.add(i)
    } else {
        std::ptr::null()
    }
}
pub(crate) unsafe fn checked_wcstok_s(
    s: *mut u16,
    delim: *const u16,
    ctx: *mut *mut u16,
    invalid: fn(&str),
) -> *mut u16 {
    if delim.is_null() || ctx.is_null() || (s.is_null() && ctx.read_unaligned().is_null()) {
        errno::set(EINVAL);
        invalid("wcstok_s");
        return std::ptr::null_mut();
    }
    let mut p = if s.is_null() { ctx.read_unaligned() } else { s };
    p = p.add(wcsspn(p, delim));
    if p.read_unaligned() == 0 {
        ctx.write_unaligned(p);
        return std::ptr::null_mut();
    }
    let start = p;
    p = p.add(wcscspn(p, delim));
    if p.read_unaligned() != 0 {
        p.write_unaligned(0);
        p = p.add(1);
    }
    ctx.write_unaligned(p);
    start
}

pub unsafe extern "win64" fn wcstok_s(s: *mut u16, delim: *const u16, ctx: *mut *mut u16) -> *mut u16 {
    checked_wcstok_s(s, delim, ctx, invalid_parameter)
}
/// ISO `wcstok(s, delim, ctx)` (ucrt exports the 3-argument form).
pub unsafe extern "win64" fn wcstok(s: *mut u16, delim: *const u16, ctx: *mut *mut u16) -> *mut u16 {
    if ctx.is_null() {
        let slot = crate::msvcrt::ptd::PTD.with(|ptd| ptd.wcstok_next.as_ptr());
        return wcstok_s(s, delim, slot);
    }
    wcstok_s(s, delim, ctx)
}
pub unsafe extern "win64" fn _wcstok(s: *mut u16, delim: *const u16) -> *mut u16 {
    wcstok(s, delim, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _wcslwr_s_l(s: *mut u16, sz: usize, l: *mut c_void) -> i32 {
    checked_case_wide(s, sz, l, false, invalid_parameter)
}
pub unsafe extern "win64" fn _wcslwr_l(s: *mut u16, l: *mut c_void) -> *mut u16 {
    _wcslwr_s_l(s, usize::MAX, l);
    s
}
pub unsafe extern "win64" fn _wcslwr(s: *mut u16) -> *mut u16 {
    _wcslwr_l(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wcslwr_s(s: *mut u16, sz: usize) -> i32 {
    _wcslwr_s_l(s, sz, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wcsupr_s_l(s: *mut u16, sz: usize, l: *mut c_void) -> i32 {
    checked_case_wide(s, sz, l, true, invalid_parameter)
}
pub unsafe extern "win64" fn _wcsupr_l(s: *mut u16, l: *mut c_void) -> *mut u16 {
    _wcsupr_s_l(s, usize::MAX, l);
    s
}
pub unsafe extern "win64" fn _wcsupr(s: *mut u16) -> *mut u16 {
    _wcsupr_l(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wcsupr_s(s: *mut u16, sz: usize) -> i32 {
    _wcsupr_s_l(s, sz, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wcsrev(s: *mut u16) -> *mut u16 {
    let n = wcslen(s);
    for i in 0..n / 2 {
        let (left, right) = (s.add(i), s.add(n - 1 - i));
        let tmp = left.read_unaligned();
        left.write_unaligned(right.read_unaligned());
        right.write_unaligned(tmp);
    }
    s
}
pub unsafe extern "win64" fn _wcsset(s: *mut u16, c: u16) -> *mut u16 {
    for i in 0..wcslen(s) {
        s.add(i).write_unaligned(c);
    }
    s
}
pub unsafe extern "win64" fn _wcsnset(s: *mut u16, c: u16, n: usize) -> *mut u16 {
    for i in 0..wcsnlen(s, n) {
        s.add(i).write_unaligned(c);
    }
    s
}

// Wide versions of vcruntime-less helpers (wmem* are inline in headers, but
// some code imports them).
pub unsafe extern "win64" fn wmemset(d: *mut u16, c: u16, n: usize) -> *mut u16 {
    for i in 0..n {
        d.add(i).write_unaligned(c);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cp932_copy_set_case_and_append_keep_character_boundaries() {
        unsafe {
            let loc = crate::ucrt::locale::_create_locale(2, b"ja-JP\0".as_ptr());
            assert!(!loc.is_null());
            let pair = [0x82u8, 0xa0, b'A', 0];
            let mut dst = [0xccu8; 8];
            let d = dst.as_mut_ptr();
            _mbsnbcpy_l(d, pair.as_ptr(), 1, loc);
            assert_eq!(&dst[..3], &[0, 0xcc, 0xcc]);
            _mbsncpy_l(d, pair.as_ptr(), 1, loc);
            assert_eq!(&dst[..3], &[0x82, 0xa0, 0xcc]);
            assert_eq!(_mbsncpy_s_l(d, 3, pair.as_ptr(), usize::MAX, loc), STRUNCATE);
            assert_eq!(&dst[..4], &[0x82, 0xa0, 0, 0xcc]);
            assert_eq!(_mbsncpy_s_l(d, 8, [0x82, 0].as_ptr(), 1, loc), super::super::errno::EILSEQ);
            assert_eq!(dst[0], 0);
            assert_eq!(_mbsnbcpy_s_l(d, 6, b"atoolong\0".as_ptr(), 6, loc), ERANGE);
            assert_eq!(dst, [0, b't', b'o', b'o', b'l', b'o', 0xcc, 0xcc]);
            assert_eq!(_mbscpy_s_l(d, 8, [b'a', 0x82, 0x60, 0].as_ptr(), loc), 0);
            assert_eq!(_mbslwr_s_l(d, 4, loc), 0);
            assert_eq!(&dst[..4], &[b'a', 0x82, 0x81, 0]);
            assert_eq!(_mbsupr_l(d, loc), d);
            assert_eq!(&dst[..4], &[b'A', 0x82, 0x60, 0]);
            _mbsncat_l(d, pair.as_ptr(), 1, loc);
            assert_eq!(&dst[..6], &[b'A', 0x82, 0x60, 0x82, 0xa0, 0]);
            _mbsnbset_l(d, 0x82a2, 3, loc);
            assert_eq!(&dst[..6], &[0x82, 0xa2, b' ', 0x82, 0xa0, 0]);
            _mbsnset_l(d, 0x82a0, 1, loc);
            assert_eq!(&dst[..3], &[0x82, 0xa0, b' ']);
            dst[..3].copy_from_slice(&[b'a', 0x81, 0]);
            assert_eq!(_mbscat_s_l(d, 8, b"R\0".as_ptr(), loc), super::super::errno::EILSEQ);
            assert_eq!(&dst[..3], b"aR\0");
            assert_eq!(_mbscat_s_l(d, 8, [b'z', 0x81, 0].as_ptr(), loc), super::super::errno::EILSEQ);
            assert_eq!(&dst[..4], b"aRz\0");
            assert_eq!(_mbsnbcat_s_l(d, 5, b"xy\0".as_ptr(), 2, loc), ERANGE);
            assert_eq!((dst[0], dst[7]), (0, 0xcc));
            crate::ucrt::locale::_free_locale(loc);
        }
    }

    #[test]
    fn cp932_walkers_distinguish_byte_limits_and_character_limits() {
        unsafe {
            let loc = crate::ucrt::locale::_create_locale(2, b"ja-JP\0".as_ptr());
            assert!(!loc.is_null());
            let text = [0x82, 0xa0, b'x', 0x82, 0xa0, 0];
            let p = text.as_ptr();
            assert_eq!(_mbslen_l(p, loc), 3);
            assert_eq!(_mbsnlen_l(p, 5, loc), 5);
            assert_eq!(_mbsnlen_l(p, 6, loc), 3);
            assert_eq!(_mbsnextc_l(p, loc), 0x82a0);
            assert_eq!(_mbclen_l(p, loc), 2);
            assert_eq!(_mbsinc_l(p, loc), p.add(2).cast_mut());
            assert_eq!(_mbsdec_l(p, p.add(2), loc), p.cast_mut());
            assert_eq!(_mbsdec_l(p, p.add(3), loc), p.add(2).cast_mut());
            assert!(_mbsdec_l(p, p, loc).is_null());
            for (n, expected) in [0, 0, 1, 2, 2, 3, 3].into_iter().enumerate() {
                assert_eq!(_mbsnccnt_l(p, n, loc), expected);
            }
            for (n, expected) in [0, 2, 3, 5, 5].into_iter().enumerate() {
                assert_eq!(_mbsnbcnt_l(p, n, loc), expected);
            }
            assert_eq!(_mbschr_l(p, 0x82a0, loc), p.cast_mut());
            assert_eq!(_mbsrchr_l(p, 0x82a0, loc), p.add(3).cast_mut());
            assert_eq!(_mbschr_l(p, 0, loc), p.add(5).cast_mut());
            assert!(_mbschr_l(p, 0xa0, loc).is_null());
            let set = [0x82, 0xa0, 0];
            assert_eq!(_mbsspn_l(p, set.as_ptr(), loc), 2);
            assert_eq!(_mbsspnp_l(p, set.as_ptr(), loc), p.add(2).cast_mut());
            assert_eq!(_mbscspn_l(p, b"x\0".as_ptr(), loc), 2);
            assert_eq!(_mbspbrk_l(p, b"x\0".as_ptr(), loc), p.add(2).cast_mut());
            // The hard byte bound ends after the lead, before the differing trail.
            let other = [0x82, 0xa1, 0];
            assert_eq!(_mbsnbcmp_l(p, other.as_ptr(), 1, loc), 0);
            assert_eq!(_mbsncmp_l(p, other.as_ptr(), 1, loc), -1);
            assert_eq!(_mbsnicmp_l(p, [0x82, 0xa0, b'X', 0].as_ptr(), 2, loc), 0);
            assert_eq!(_mbctolower_l(0x8260, loc), 0x8281);
            assert_eq!(_mbctoupper_l(0x8281, loc), 0x8260);
            crate::ucrt::locale::_free_locale(loc);
        }
    }

    #[test]
    fn cp932_token_copy_and_reverse_preserve_pairs_and_canaries() {
        unsafe {
            let loc = crate::ucrt::locale::_create_locale(2, b"ja-JP\0".as_ptr());
            assert!(!loc.is_null());
            let mut chars = [b'A', 0x82, 0xa0, b'B', 0x82, 0, 0xcc];
            let p = chars.as_mut_ptr();
            assert_eq!(_mbslen_l(p, loc), 3);
            assert_eq!(_mbsrev_l(p, loc), p);
            assert_eq!(chars, [b'B', 0x82, 0xa0, b'A', 0, 0, 0xcc]);
            let mut raw = [0xccu8; 10];
            let copied = raw.as_mut_ptr().add(1).cast::<i32>();
            let mut dest = [0xccu8; 3];
            assert_eq!(_mbccpy_s_l(dest.as_mut_ptr(), 2, copied, p.add(1), loc), 0);
            assert_eq!(copied.read_unaligned(), 2);
            assert_eq!(dest, [0x82, 0xa0, 0xcc]);
            assert_eq!(_mbccpy_s_l(dest.as_mut_ptr(), 2, copied, [0x82, 0].as_ptr(), loc),
                       crate::ucrt::errno::EILSEQ);
            assert_eq!(copied.read_unaligned(), 1);
            assert_eq!(dest, [0, 0xa0, 0xcc]);
            let ctx = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let delim = [0x82, 0xa0, 0];
            assert_eq!(_mbstok_s_l(p, delim.as_ptr(), ctx, loc), p);
            assert_eq!(ctx.read_unaligned(), p.add(3));
            assert_eq!(chars, [b'B', 0, 0, b'A', 0, 0, 0xcc]);
            assert_eq!(_mbstok_s_l(std::ptr::null_mut(), delim.as_ptr(), ctx, loc), p.add(3));
            assert!(_mbstok_s_l(std::ptr::null_mut(), delim.as_ptr(), ctx, loc).is_null());
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            crate::ucrt::locale::_free_locale(loc);
        }
    }

    #[test]
    fn bounded_mutators_preserve_guards_and_accept_zero_counts() {
        unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
        unsafe {
            let null = std::ptr::null();
            assert_eq!(_strnicmp(null, null, 0), 0);
            assert_eq!(_wcsnicmp(null.cast(), null.cast(), 0), 0);
            assert_eq!(_memicmp_l(null, null, 0, std::ptr::null_mut()), 0);
            assert_eq!(_strnset_s(std::ptr::null_mut(), 0, 7, 0), 0);
            let mut chars = *b"abcde\0!";
            let buf = chars.as_mut_ptr();
            _swab(buf, buf, 5);
            assert_eq!(&chars, b"badce\0!");
            assert_eq!(_strnset_s(buf, 6, b'X' as i32, 2), 0);
            assert_eq!(&chars, b"XXdce\0!");
            let mut bytes = [0x55u8, 1, 0, 2, 0, 0, 0, 0x55];
            let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_wcsnset_s(wide, 3, 0x2603, 1), 0);
            assert_eq!(bytes, [0x55, 3, 0x26, 2, 0, 0, 0, 0x55]);
            assert_eq!(_wcsset_s(wide, 3, 0x1234), 0);
            assert_eq!(bytes, [0x55, 0x34, 0x12, 0x34, 0x12, 0, 0, 0x55]);
            let previous = crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(
                ignore as *const () as usize,
            );
            let rc = _strset_s(buf, 5, 1);
            crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler(previous);
            assert_eq!(rc, EINVAL);
            assert_eq!(chars[0], 0);
            assert_eq!(&chars[5..], b"\0!");
        }
    }

    #[test]
    fn utf8_classification_marks_only_valid_lead_bytes_and_preserves_case() {
        unsafe {
            use crate::ucrt::locale::{_create_locale, _free_locale, _isleadbyte_l, _ismbblead_l};
            let l = _create_locale(2, b".utf8\0".as_ptr());
            assert!(!l.is_null());
            for byte in 128..=255 {
                let lead = if (0xc2..=0xf4).contains(&byte) { 0x8000 } else { 0 };
                assert_eq!(_isctype_l(byte, -1, l), lead, "{byte:#x}");
                assert_eq!(_isleadbyte_l(byte, l), lead);
                assert_eq!(_ismbblead_l(byte as u32, l), 0);
                assert_eq!(_tolower_l(byte, l), byte);
                assert_eq!(_toupper_l(byte, l), byte);
            }
            _free_locale(l);
        }
    }

    #[test]
    fn wide_blank_has_the_ucrt_unicode_exceptions() {
        // Wine dlls/ucrtbase/tests/misc.c also distinguishes iswblank
        // from the generic table query for a horizontal tab.
        unsafe {
            for wc in 0..=u16::MAX {
                let blank = matches!(wc, 0x20 | 0x3000 | 0xfeff);
                assert_eq!(iswctype(wc, _BLANK) != 0, blank, "{wc:#x}");
                assert_eq!(iswblank(wc) != 0, wc == 9 || blank, "{wc:#x}");
            }
        }
    }

    #[test]
    fn wide_classifiers_preserve_the_wint_argument_and_mask() {
        // The Win64 caller owns the unspecified upper 48 bits. Exercise
        // the actual import targets, including OS-mode aliases and _l
        // entry points, with these bits set in the AArch64 argument slot.
        #[cfg(target_arch = "aarch64")]
        unsafe fn invoke(f: *const (), ch: u16, arg: usize) -> i32 {
            let result: usize;
            core::arch::asm!(
                "blr x16",
                in("x16") f,
                inlateout("x0") (0xfeed_beef_cafe_0000usize | ch as usize) => result,
                in("x1") arg,
                clobber_abi("C"),
            );
            result as i32
        }
        unsafe {
            let address = |name: &str| crate::lookup("ucrtbase.dll", name).unwrap();
            let generic = address("_o_iswctype");
            let by_mask: unsafe extern "win64" fn(u16, u16) -> i32 = std::mem::transmute(generic);
            for (name, mask) in [
                ("iswalpha", 0x103), ("iswalnum", 0x107), ("iswupper", 1), ("iswlower", 2),
                ("iswxdigit", 0x80), ("iswdigit", 4), ("iswgraph", 0x117), ("iswprint", 0x157),
                ("iswcntrl", 0x20), ("iswspace", 8), ("iswpunct", 0x10), ("iswblank", 0x40),
            ] {
                let plain = address(name);
                let os = address(&format!("_o_{name}"));
                let local = address(&format!("_{name}_l"));
                let regular: unsafe extern "win64" fn(u16) -> i32 = std::mem::transmute(plain);
                let alias: unsafe extern "win64" fn(u16) -> i32 = std::mem::transmute(os);
                let localized: unsafe extern "win64" fn(u16, *mut c_void) -> i32 =
                    std::mem::transmute(local);
                for (ch, flags) in [
                    (9, 0x28u16), (32, 0x48), (0x41, 0x181), (0x61, 0x182), (0x85, 0x28),
                    (0xaa, 0x112), (0xb2, 0x14), (0x3042, 0x100), (0xffff, 0),
                ] {
                    let bits = i32::from(flags & mask);
                    let expected = if mask == 0x40 { i32::from(ch == 9 || bits != 0) } else { bits };
                    assert_eq!(by_mask(ch, mask), bits, "{name} {ch:#x}");
                    assert_eq!(regular(ch), expected);
                    assert_eq!(alias(ch), expected);
                    assert_eq!(localized(ch, std::ptr::null_mut()), expected);
                    #[cfg(target_arch = "aarch64")]
                    {
                        assert_eq!(invoke(generic, ch, 0xffaa_eecc_dead_0000 | mask as usize), bits);
                        for f in [plain, os, local] {
                            assert_eq!(invoke(f, ch, 0), expected, "{name} {ch:#x}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ebcdic_classification_uses_the_code_page_for_low_bytes() {
        let table = tables_for_locale(37, "en_US");
        // IBM037 has NBSP at 0x41, 'a' at 0x81, 'A' at 0xc1.
        assert_eq!(mb_unit(37, 0x41), Some(0xa0));
        assert_eq!(table.ctype[0x41 + 1] & ALPHA_MASK, 0);
        assert_eq!(table.ctype[0x41 + 1] & _SPACE, _SPACE);
        assert_eq!(table.lower[0x41], 0x41);
        assert_eq!(mb_case(0x41, 37, false), 0x41);
        assert_eq!(table.ctype[0xc1 + 1] & ALPHA_MASK, 0x101);
        assert_eq!((table.upper[0x81], table.lower[0xc1]), (0xc1, 0x81));
        assert_eq!(mb_case(0x81, 37, true), 0xc1);
        assert_eq!(mb_case(0xc1, 37, false), 0x81);
    }

    #[test]
    fn wide_data_and_private_multibyte_names_bind_to_the_correct_objects() {
        unsafe {
            let table = crate::lookup("ucrtbase.dll", "_wctype").unwrap().cast::<u16>();
            assert_eq!(table.add(1), __pwctype_func());
            assert_eq!(table.read_unaligned(), 0);
            assert_ne!(table.add(1 + 0xc0).read_unaligned() & _UPPER, 0);
            let count: unsafe extern "win64" fn(*const u16, usize) -> usize =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "__wcsncnt").unwrap());
            let text = [0xffu8, 65, 0, 66, 0, 0, 0];
            let wide = text.as_ptr().add(1).cast::<u16>();
            assert_eq!((count(wide, 1), count(wide, 3)), (1, 2));
            let cmp: unsafe extern "win64" fn(*const u8, *const u8, usize, *mut c_void) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_o_mbsnbcmp_l").unwrap());
            let l = crate::ucrt::locale::_create_locale(2, b"ja-JP\0".as_ptr());
            assert!(!l.is_null());
            let a = [0x82u8, 0xa0, 0];
            let b = [0x82u8, 0xa2, 0];
            assert_eq!(cmp(a.as_ptr(), b.as_ptr(), 1, l), 0);
            assert!(cmp(a.as_ptr(), b.as_ptr(), 2, l) < 0);
            crate::ucrt::locale::_free_locale(l);
        }
    }

    #[test]
    fn ctype_table() {
        unsafe {
            assert_ne!(isdigit(b'5' as i32), 0);
            assert_eq!(isdigit(b'a' as i32), 0);
            assert_ne!(isspace(b'\n' as i32), 0);
            assert_eq!(isalpha(-1), 0);
            assert_eq!(*__pctype_func().offset(-1), 0);

            // Narrow ctype & case mapping honor the active LC_CTYPE code page (CP1252 de-DE).
            assert_eq!(isalpha(0xE4), 0); // "C" locale: ASCII-only
            assert_eq!(isprint(0xE4), 0);
            assert!(!crate::ucrt::locale::setlocale(0, b"de-DE\0".as_ptr()).is_null());
            assert_ne!(isalpha(0xE4), 0); // 'ä' in CP1252
            assert_ne!(islower(0xE4), 0);
            assert_ne!(isprint(0xE4), 0);
            assert_ne!(*__pctype_func().add(0xE4) & _ALPHA, 0);
            assert_eq!(toupper(0xE4), 0xC4); // 'Ä'
            assert_eq!(tolower(0xC4), 0xE4); // 'ä'
            // Turkish locale (CP1254) applies Turkic dotted/dotless-I casing before ASCII rules.
            assert!(!crate::ucrt::locale::setlocale(0, b"tr-TR\0".as_ptr()).is_null());
            assert_eq!(toupper(b'i' as i32), 0xDD); // 'İ' in CP1254
            assert_eq!(tolower(b'I' as i32), 0xFD); // 'ı' in CP1254
            assert_eq!(toupper(0xFD), b'I' as i32); // 'ı' -> 'I'
            assert_eq!(tolower(0xDD), b'i' as i32); // 'İ' -> 'i'
            // A UTF-8 starter is not a printable character on its own.
            assert!(!crate::ucrt::locale::setlocale(0, b"en-US.utf8\0".as_ptr()).is_null());
            assert_eq!(isalpha(0xE4), 0);
            assert_eq!(isprint(0xE4), 0);
            // Explicit _locale_t honors tr-TR narrow + wide casing even while global locale is "C".
            assert!(!crate::ucrt::locale::setlocale(0, b"C\0".as_ptr()).is_null());
            let l_tr = crate::ucrt::locale::_create_locale(0, b"tr-TR\0".as_ptr());
            assert!(!l_tr.is_null());
            assert_eq!(_toupper_l(b'i' as i32, l_tr), 0xDD);
            assert_eq!(_tolower_l(b'I' as i32, l_tr), 0xFD);
            assert_eq!(_towupper_l(b'i' as u16, l_tr), 0x0130); // 'İ'
            assert_eq!(_towlower_l(b'I' as u16, l_tr), 0x0131); // 'ı'
            assert_eq!(_towlower_l(0x0130, l_tr), b'i' as u16);
            assert_eq!(_towupper_l(0x0131, l_tr), b'I' as u16);
            let wi_up = [b'I' as u16, 0];
            let wi_lo = [b'i' as u16, 0];
            let wi_dotless = [0x0131u16, 0];
            let wi_dotted = [0x0130u16, 0];
            assert_ne!(_wcsicmp_l(wi_up.as_ptr(), wi_lo.as_ptr(), l_tr), 0);
            assert_eq!(_wcsicmp_l(wi_up.as_ptr(), wi_dotless.as_ptr(), l_tr), 0);
            assert_eq!(_wcsicmp_l(wi_dotted.as_ptr(), wi_lo.as_ptr(), l_tr), 0);
            assert_ne!(_stricmp_l(b"I\0".as_ptr(), b"i\0".as_ptr(), l_tr), 0);
            assert_eq!(_stricmp_l(b"I\0".as_ptr(), b"\xFD\0".as_ptr(), l_tr), 0);
            // Global "C" still folds ASCII I/i normally.
            assert_eq!(toupper(b'i' as i32), b'I' as i32);
            assert_eq!(towupper(b'i' as u16), b'I' as u16);
            assert_eq!(_wcsicmp(wi_up.as_ptr(), wi_lo.as_ptr()), 0);
            // Global tr-TR applies to towupper/towlower/_wcsicmp/_wcsupr/_wcslwr.
            assert!(!crate::ucrt::locale::setlocale(2 /* LC_CTYPE */, b"tr-TR\0".as_ptr()).is_null());
            assert_eq!(towupper(b'i' as u16), 0x0130);
            assert_eq!(towlower(b'I' as u16), 0x0131);
            assert_ne!(_wcsicmp(wi_up.as_ptr(), wi_lo.as_ptr()), 0);
            assert_eq!(_wcsicmp(wi_up.as_ptr(), wi_dotless.as_ptr()), 0);
            let mut wmut = [b'I' as u16, b'i' as u16, 0];
            _wcslwr(wmut.as_mut_ptr());
            assert_eq!(wmut, [0x0131, b'i' as u16, 0]);
            _wcsupr(wmut.as_mut_ptr());
            assert_eq!(wmut, [b'I' as u16, 0x0130, 0]);
            assert!(!crate::ucrt::locale::setlocale(2, b"C\0".as_ptr()).is_null());
            crate::ucrt::locale::_free_locale(l_tr);

            // LC_COLLATE = de-DE sorts 'ä' (CP1252 0xE4) before 'b' (whereas C byte order puts 0xE4 > 'b').
            assert!(!crate::ucrt::locale::setlocale(1 /* LC_COLLATE */, b"de-DE\0".as_ptr()).is_null());
            assert!(strcoll(b"\xE4\0".as_ptr(), b"b\0".as_ptr()) < 0);
            let wa: Vec<u16> = "ä\0".encode_utf16().collect();
            let wb: Vec<u16> = "b\0".encode_utf16().collect();
            assert!(wcscoll(wa.as_ptr(), wb.as_ptr()) < 0);
            let mut ka = [0u8; 64];
            let mut kb = [0u8; 64];
            let la = strxfrm(ka.as_mut_ptr(), b"\xE4\0".as_ptr(), ka.len());
            let lb = strxfrm(kb.as_mut_ptr(), b"b\0".as_ptr(), kb.len());
            assert!(la > 0 && lb > 0 && strcmp(ka.as_ptr(), kb.as_ptr()) < 0);
            // Empty source terminates destination with NUL in both strxfrm and wcsxfrm.
            ka[0] = b'X';
            assert_eq!(strxfrm(ka.as_mut_ptr(), b"\0".as_ptr(), ka.len()), 0);
            assert_eq!(ka[0], 0);
            // Unaligned (odd-addressed) destination buffer works for both non-empty and empty wcsxfrm.
            let mut raw_unaligned = [0xAAu8; 131];
            let odd_dst = raw_unaligned.as_mut_ptr().add(1) as *mut u16;
            let wlen = wcsxfrm(odd_dst, wa.as_ptr(), 64);
            assert!(wlen > 0);
            assert_eq!(std::ptr::read_unaligned(odd_dst.add(wlen)), 0);
            let wempty = [0u16];
            std::ptr::write_unaligned(odd_dst, 0x1234);
            assert_eq!(wcsxfrm(odd_dst, wempty.as_ptr(), 64), 0);
            assert_eq!(std::ptr::read_unaligned(odd_dst), 0);
            assert!(!crate::ucrt::locale::setlocale(1, b"C\0".as_ptr()).is_null());
            assert!(strcoll(b"\xE4\0".as_ptr(), b"b\0".as_ptr()) > 0);
        }
    }
    #[test]
    fn strtok_and_s_funcs() {
        unsafe {
            let mut s = *b"a,b,,c\0";
            let mut ctx = std::ptr::null_mut();
            let d = b",\0";
            let t1 = strtok_s(s.as_mut_ptr(), d.as_ptr(), &mut ctx);
            assert_eq!(crate::strings::from_ansi(t1), "a");
            let t2 = strtok_s(std::ptr::null_mut(), d.as_ptr(), &mut ctx);
            assert_eq!(crate::strings::from_ansi(t2), "b");
            let t3 = strtok_s(std::ptr::null_mut(), d.as_ptr(), &mut ctx);
            assert_eq!(crate::strings::from_ansi(t3), "c");
            assert!(strtok_s(std::ptr::null_mut(), d.as_ptr(), &mut ctx).is_null());
            let mut buf = [0u8; 4];
            assert_eq!(strncpy_s(buf.as_mut_ptr(), 4, b"hello\0".as_ptr(), TRUNCATE), STRUNCATE);
            assert_eq!(&buf, b"hel\0");

            // memcpy_s tolerates overlapping buffers and _wcsdup tolerates odd-aligned wide strings.
            let mut ov = *b"abcdefgh";
            assert_eq!(memcpy_s(ov.as_mut_ptr().add(2).cast(), 6, ov.as_ptr().add(1).cast(), 4), 0);
            assert_eq!(&ov, b"abbcdegh");
            let mut raw_w = [0u8; 11];
            for (i, u) in [b'H' as u16, b'i' as u16, 0u16].iter().enumerate() {
                raw_w[1 + i * 2..1 + (i + 1) * 2].copy_from_slice(&u.to_le_bytes());
            }
            let odd_ws = raw_w.as_ptr().add(1) as *const u16;
            assert!(!odd_ws.is_aligned());
            let dup = _wcsdup(odd_ws);
            assert!(!dup.is_null());
            assert_eq!(crate::strings::from_wide(dup), "Hi");
            crate::ucrt::heap::free(dup.cast());

            // UCRT memory and search exports resolve via api-ms-win-crt-string/private and tolerate overlap/unaligned inputs.
            for (dll, sym) in [
                ("api-ms-win-crt-string-l1-1-0.dll", "memset"),
                ("api-ms-win-crt-string-l1-1-0.dll", "memcpy"),
                ("api-ms-win-crt-string-l1-1-0.dll", "memmove"),
                ("api-ms-win-crt-string-l1-1-0.dll", "memcmp"),
                ("api-ms-win-crt-string-l1-1-0.dll", "memchr"),
                ("api-ms-win-crt-string-l1-1-0.dll", "strchr"),
                ("api-ms-win-crt-string-l1-1-0.dll", "strrchr"),
                ("api-ms-win-crt-string-l1-1-0.dll", "strstr"),
                ("api-ms-win-crt-string-l1-1-0.dll", "wcschr"),
                ("api-ms-win-crt-string-l1-1-0.dll", "wcsrchr"),
                ("api-ms-win-crt-private-l1-1-0.dll", "memset"),
                ("api-ms-win-crt-private-l1-1-0.dll", "memcpy"),
            ] {
                assert!(crate::lookup(dll, sym).is_some(), "missing {dll}!{sym}");
            }
            let mut m = *b"abcdefgh";
            assert_eq!(memset(m.as_mut_ptr().add(1).cast(), b'Z' as i32, 3), m.as_mut_ptr().add(1).cast());
            assert_eq!(&m, b"aZZZefgh");
            assert_eq!(memcpy(m.as_mut_ptr().add(2).cast(), m.as_ptr().cast(), 4), m.as_mut_ptr().add(2).cast());
            assert_eq!(&m, b"aZaZZZgh");
            assert_eq!(memmove(m.as_mut_ptr().cast(), m.as_ptr().add(2).cast(), 4), m.as_mut_ptr().cast());
            assert_eq!(&m, b"aZZZZZgh");
            assert_eq!(memcmp(m.as_ptr().cast(), b"aZZZ".as_ptr().cast(), 4), 0);
            assert_eq!(memchr(m.as_ptr().cast(), b'g' as i32, m.len()), m.as_mut_ptr().add(6).cast());
            let hay = b"abracadabra\0";
            assert_eq!(strchr(hay.as_ptr().cast(), b'r' as i32), hay.as_ptr().add(2) as *mut std::ffi::c_char);
            assert_eq!(strrchr(hay.as_ptr().cast(), b'r' as i32), hay.as_ptr().add(9) as *mut std::ffi::c_char);
            assert_eq!(strstr(hay.as_ptr().cast(), b"cada\0".as_ptr().cast()), hay.as_ptr().add(4) as *mut std::ffi::c_char);
            assert_eq!(wcschr(odd_ws, b'i' as u16), odd_ws.add(1) as *mut u16);
            assert_eq!(wcsrchr(odd_ws, b'H' as u16), odd_ws as *mut u16);
        }
    }

    #[test]
    fn mbstrlen_and_mbscmp_honor_locale_and_dbcs() {
        unsafe extern "win64" fn noop_iph(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {}
        struct IphGuard(usize);
        impl Drop for IphGuard {
            fn drop(&mut self) {
                unsafe {
                    crate::ucrt::runtime::_set_invalid_parameter_handler(self.0);
                }
            }
        }

        unsafe {
            let _iph = IphGuard(crate::ucrt::runtime::_set_invalid_parameter_handler(
                noop_iph as *const () as usize,
            ));

            // UTF-8 locale: _mbstrlen_l counts scalar values and rejects invalid UTF-8 with EILSEQ.
            let loc_u8 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"en-US.utf8\0".as_ptr());
            assert!(!loc_u8.is_null());
            assert_eq!(_mbstrlen_l("aäあ😀\0".as_ptr(), loc_u8), 4);
            errno::set(0);
            assert_eq!(_mbstrlen_l(b"\xFF\0".as_ptr(), loc_u8), usize::MAX);
            assert_eq!(errno::get(), super::super::errno::EILSEQ);
            crate::ucrt::locale::_free_locale(loc_u8);

            // DBCS CP932 (ja-JP): 2-byte "あ" (0x82 0xA0) is 1 char and sorts > 1-byte 0xB1 ('ｱ').
            let loc_ja = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"ja-JP\0".as_ptr());
            assert!(!loc_ja.is_null());
            let ja_str: [u8; 4] = [0x82, 0xA0, b'x', 0];
            assert_eq!(_mbstrlen_l(ja_str.as_ptr(), loc_ja), 2);
            let dangling: [u8; 2] = [0x82, 0];
            errno::set(0);
            assert_eq!(_mbstrlen_l(dangling.as_ptr(), loc_ja), usize::MAX);
            assert_eq!(errno::get(), super::super::errno::EILSEQ);
            // Invalid CP932 lead+trail sequence [0x81, 0x20] must fail with EILSEQ (matching mbtowc).
            let invalid_dbcs: [u8; 3] = [0x81, 0x20, 0];
            errno::set(0);
            assert_eq!(_mbstrlen_l(invalid_dbcs.as_ptr(), loc_ja), usize::MAX);
            assert_eq!(errno::get(), super::super::errno::EILSEQ);

            let prev_mbcp = crate::ucrt::locale::_getmbcp();
            assert_eq!(crate::ucrt::locale::_setmbcp(932), 0);
            let dbcs_a: [u8; 3] = [0x82, 0xA0, 0];
            let sbcs_kana: [u8; 2] = [0xB1, 0];
            // 0x82A0 > 0x00B1 in DBCS _mbscmp (opposite of raw unsigned byte strcmp!).
            assert_eq!(_mbscmp(dbcs_a.as_ptr(), sbcs_kana.as_ptr()), 1);
            assert_eq!(_mbscmp(sbcs_kana.as_ptr(), dbcs_a.as_ptr()), -1);
            assert_eq!(_mbscmp(dbcs_a.as_ptr(), dbcs_a.as_ptr()), 0);
            // Dangling lead byte before NUL compares equal to NUL (matching MSVC mbscmp).
            assert_eq!(_mbscmp(dangling.as_ptr(), b"\0".as_ptr()), 0);
            assert_eq!(crate::ucrt::locale::_setmbcp(prev_mbcp), 0);
            crate::ucrt::locale::_free_locale(loc_ja);

            // NULL pointers return 0 / i32::MAX (_NLSCMPERROR) and set EINVAL.
            errno::set(0);
            assert_eq!(_mbstrlen(std::ptr::null()), 0);
            assert_eq!(errno::get(), EINVAL);
            errno::set(0);
            assert_eq!(_mbscmp(std::ptr::null(), b"a\0".as_ptr()), i32::MAX);
            assert_eq!(errno::get(), EINVAL);
        }
    }

    #[test]
    fn utf16_wcs_neon_handles_alignments_bounds_and_guard_pages() {
        unsafe {
            assert_eq!(wcslen(std::ptr::null()), 0);
            assert_eq!(wcsnlen(std::ptr::null(), 16), 0);

            // Exhaustive alignments (0..16 bytes, including odd unaligned offsets)
            // and lengths spanning 0..40 UTF-16 code units.
            let mut raw = vec![0xAAu8; 256];
            for align in 0..16usize {
                for len in 0..40usize {
                    let p = raw.as_mut_ptr().add(align).cast::<u16>();
                    for i in 0..len {
                        p.add(i).write_unaligned(0x0100 + (i as u16) * 3);
                    }
                    p.add(len).write_unaligned(0);
                    assert_eq!(wcslen(p), len, "wcslen align={align} len={len}");
                    for cap in [0, 1, len.saturating_sub(1), len, len + 1, 64] {
                        assert_eq!(wcsnlen(p, cap), len.min(cap), "wcsnlen align={align} len={len} cap={cap}");
                    }
                }
            }

            // wcscmp / wcsncmp across mismatched alignments, unsigned u16 > 0x7FFF, and NUL cutoffs.
            let mut ba = vec![0u8; 256];
            let mut bb = vec![0u8; 256];
            for al_a in [0usize, 1, 2, 6, 14] {
                for al_b in [0usize, 1, 4, 8, 12] {
                    for len in [0usize, 1, 7, 8, 9, 15, 16, 17, 33] {
                        let pa = ba.as_mut_ptr().add(al_a).cast::<u16>();
                        let pb = bb.as_mut_ptr().add(al_b).cast::<u16>();
                        for i in 0..len {
                            let c = (b'a' as u16) + (i % 26) as u16;
                            pa.add(i).write_unaligned(c);
                            pb.add(i).write_unaligned(c);
                        }
                        pa.add(len).write_unaligned(0);
                        pb.add(len).write_unaligned(0);
                        // Poison past NUL to ensure comparison stops at NUL.
                        pa.add(len + 1).write_unaligned(0x1111);
                        pb.add(len + 1).write_unaligned(0x9999);
                        assert_eq!(wcscmp(pa, pb), 0);
                        assert_eq!(wcsncmp(pa, pb, len + 10), 0);

                        if len > 0 {
                            let diff_pos = len - 1;
                            pa.add(diff_pos).write_unaligned(0x7FFF);
                            pb.add(diff_pos).write_unaligned(0x8000);
                            assert_eq!(wcscmp(pa, pb), -1);
                            assert_eq!(wcscmp(pb, pa), 1);
                            assert_eq!(wcsncmp(pa, pb, diff_pos), 0);
                            assert_eq!(wcsncmp(pa, pb, diff_pos + 1), -1);
                            assert_eq!(wcsncmp(pb, pa, diff_pos + 1), 1);
                        }
                    }
                }
            }

            // wcsncpy / wcsncat (including odd-aligned dst/src and zero padding).
            let src_u: Vec<u16> = "hi!".encode_utf16().chain(std::iter::once(0)).collect();
            let mut dst_bytes = vec![0xCCu8; 32];
            let dst = dst_bytes.as_mut_ptr().add(1).cast::<u16>();
            wcsncpy(dst, src_u.as_ptr(), 6);
            assert_eq!(dst.add(0).read_unaligned(), b'h' as u16);
            assert_eq!(dst.add(2).read_unaligned(), b'!' as u16);
            assert_eq!(dst.add(3).read_unaligned(), 0);
            assert_eq!(dst.add(4).read_unaligned(), 0);
            assert_eq!(dst.add(5).read_unaligned(), 0);
            wcsncat(dst, src_u.as_ptr(), 2);
            assert_eq!(wcslen(dst), 5);
            assert_eq!(dst.add(4).read_unaligned(), b'i' as u16);
            assert_eq!(dst.add(5).read_unaligned(), 0);

            // Guard-page test: place NUL / bounded slice flush against a PROT_NONE page.
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                std::ptr::null_mut(),
                page * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            assert_eq!(libc::mprotect(base.cast::<u8>().add(page).cast(), page, libc::PROT_NONE), 0);
            let page_end = base.cast::<u8>().add(page);
            for units in 1..=20usize {
                let p = page_end.sub(units * 2).cast::<u16>();
                for i in 0..units - 1 {
                    p.add(i).write(b'x' as u16);
                }
                p.add(units - 1).write(0);
                assert_eq!(wcslen(p), units - 1);
                assert_eq!(wcsnlen(p, 1024), units - 1);
                assert_eq!(wcscmp(p, p), 0);
                assert_eq!(wcsncmp(p, p, 1024), 0);
                // Bounded without NUL right at page edge.
                p.add(units - 1).write(b'z' as u16);
                assert_eq!(wcsnlen(p, units), units);
                assert_eq!(wcsncmp(p, p, units), 0);
            }
            // Cross-alignment compare with one pointer flush against guard page and one mid-page.
            let mid = base.cast::<u8>().add(2).cast::<u16>();
            for i in 0..19 {
                mid.add(i).write(b'x' as u16);
            }
            mid.add(19).write(0);
            let edge = page_end.sub(40).cast::<u16>();
            for i in 0..19 {
                edge.add(i).write(b'x' as u16);
            }
            edge.add(19).write(0);
            assert_eq!(wcscmp(edge, mid), 0);
            assert_eq!(wcscmp(mid, edge), 0);
            edge.add(18).write(b'y' as u16);
            assert_eq!(wcscmp(edge, mid), 1);
            assert_eq!(wcscmp(mid, edge), -1);
            assert_eq!(libc::munmap(base, page * 2), 0);
        }
    }
}
