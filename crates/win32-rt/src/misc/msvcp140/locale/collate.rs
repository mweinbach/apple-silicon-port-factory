// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h},
// copyright 2010 Piotr Caban for CodeWeavers.

//! _Strcoll and _Strxfrm accept bounded, potentially unterminated guest
//! byte ranges. Decode the requested code page before generating a Windows
//! sort key. Sort-key capacity is measured in bytes, even for LCMapStringEx.

use super::super::Collvec;
use crate::kernel32::string::{decode_cp_to_utf16_strict, CompareStringEx, LCMapStringEx};
use crate::misc::msvcp_win::mpw_getcoll;
use std::mem::size_of;
use std::ptr::{self, null_mut, read_unaligned};

const ERROR: usize = i32::MAX as usize;
const LCMAP_SORTKEY: u32 = 0x400;
const CSTR_EQUAL: i32 = 2;

fn range_len<T>(begin: *const T, end: *const T) -> Option<usize> {
    if begin == end {
        return Some(0);
    }
    let bytes = (end as usize).checked_sub(begin as usize)?;
    if begin.is_null() || bytes > isize::MAX as usize || bytes % size_of::<T>() != 0 {
        return None;
    }
    Some(bytes / size_of::<T>())
}

unsafe fn bytes<'a>(begin: *const u8, end: *const u8) -> Option<&'a [u8]> {
    let n = range_len(begin, end)?;
    if n > i32::MAX as usize {
        return None;
    }
    if n == 0 {
        return Some(&[]);
    }
    Some(std::slice::from_raw_parts(begin, n))
}

unsafe fn snapshot(coll: *const Collvec) -> Collvec {
    if !coll.is_null() {
        return read_unaligned(coll);
    }
    let mut result = Collvec {
        page: 0,
        _pad: 0,
        locale_name: null_mut(),
    };
    mpw_getcoll(&mut result);
    result
}

pub(in crate::misc::msvcp140) unsafe fn compare_bytes(
    first: *const u8,
    last: *const u8,
    other: *const u8,
    other_end: *const u8,
    coll: *const Collvec,
) -> i32 {
    let (Some(left), Some(right)) = (bytes(first, last), bytes(other, other_end)) else {
        return -2;
    };
    let cv = snapshot(coll);
    if cv.locale_name.is_null() && cv.page == 0 {
        return match left.cmp(right) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
    }
    // CompareStringA permits replacement for malformed input. Strict
    // conversion is reserved for _Strxfrm's MB_ERR_INVALID_CHARS contract.
    let (Ok(a), Ok(b)) = (
        decode_cp_to_utf16_strict(cv.page, left, false),
        decode_cp_to_utf16_strict(cv.page, right, false),
    ) else {
        return -2;
    };
    let (Ok(na), Ok(nb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return -2;
    };
    CompareStringEx(
        cv.locale_name,
        0,
        a.as_ptr(),
        na,
        b.as_ptr(),
        nb,
        null_mut(),
        null_mut(),
        0,
    ) - CSTR_EQUAL
}

pub(in crate::misc::msvcp140) unsafe fn transform_bytes(
    dst: *mut u8,
    dst_end: *mut u8,
    first: *const u8,
    last: *const u8,
    coll: *const Collvec,
) -> usize {
    let (Some(capacity), Some(src)) = (range_len(dst, dst_end), bytes(first, last)) else {
        return ERROR;
    };
    let cv = snapshot(coll);
    if cv.locale_name.is_null() && cv.page == 0 {
        let n = src.len();
        if n != 0 && n <= capacity {
            ptr::copy(first, dst, n);
        }
        return n;
    }
    if src.is_empty() {
        return ERROR;
    }
    let Ok(wide) = decode_cp_to_utf16_strict(cv.page, src, true) else {
        return ERROR;
    };
    let Ok(n) = i32::try_from(wide.len()) else {
        return ERROR;
    };
    let key = |buffer, cap| {
        LCMapStringEx(
            cv.locale_name,
            LCMAP_SORTKEY,
            wide.as_ptr(),
            n,
            buffer,
            cap,
            null_mut(),
            null_mut(),
            0,
        )
    };
    let needed = key(null_mut(), 0);
    if needed <= 0 {
        return ERROR;
    }
    if needed as usize <= capacity && key(dst.cast(), needed) != needed {
        return ERROR;
    }
    needed as usize
}

// The Wine collate layout has one facet header followed by the version's
// _Collvec. Before VC11 that vector is just {LCID, code page}. The later
// CRT locale-name pointers are interned and survive setlocale restoration.
use super::super::{
    legacy as old_crt,
    rtti::{deleting_dtor, Table},
};
use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, facet_slot, field_ptr,
    legacy::{as_140, facet100_ctor, facet100_dtor, getcoll100, old::abi},
    locale_name, with_locinfo, write_field, BasicString, Facet, Kind,
};
use crate::misc::msvcp_win::{mpw_wcscoll, mpw_wcsxfrm};
use crate::ucrt::heap;
use crate::Ptr;
use std::ffi::{c_char, c_void};
use std::ptr::{null, write_unaligned};

const VECTOR: usize = 16;
const FACET: &[u8] = b".?AVfacet@locale@std@@";
const CHAR: &[u8] = b".?AV?$collate@D@std@@";
const WIDE: &[u8] = b".?AV?$collate@_W@std@@";
const SHORT: &[u8] = b".?AV?$collate@G@std@@";

macro_rules! old_tables {
    ($v:literal,$char:ident,$wide:ident,$short:ident) => {
        pub(in crate::misc) static $char: Table<4, 2> =
            Table::new(&raw const $char, [CHAR, FACET], old_slots::<$v, u8>());
        pub(in crate::misc) static $wide: Table<4, 2> =
            Table::new(&raw const $wide, [WIDE, FACET], old_slots::<$v, u16>());
        pub(in crate::misc) static $short: Table<4, 2> =
            Table::new(&raw const $short, [SHORT, FACET], old_slots::<$v, u16>());
    };
}
macro_rules! modern_tables {
    ($v:literal,$char:ident,$wide:ident,$short:ident) => {
        static $char: Table<6, 2> =
            Table::new(&raw const $char, [CHAR, FACET], new_slots::<$v, u8>());
        static $wide: Table<6, 2> =
            Table::new(&raw const $wide, [WIDE, FACET], new_slots::<$v, u16>());
        static $short: Table<6, 2> =
            Table::new(&raw const $short, [SHORT, FACET], new_slots::<$v, u16>());
    };
}

old_tables!(60, CHAR60, WIDE60, SHORT60);
old_tables!(80, CHAR80, WIDE80, SHORT80);
old_tables!(90, CHAR90, WIDE90, SHORT90);
old_tables!(100, CHAR100, WIDE100, SHORT100);
modern_tables!(110, CHAR110, WIDE110, SHORT110);
modern_tables!(140, CHAR140, WIDE140, SHORT140);

const fn old_slots<const V: u32, T: Copy + Default>() -> [Ptr; 4] {
    [
        Ptr(delete::<24> as *const ()),
        Ptr(do_compare::<V, T> as *const ()),
        Ptr(do_transform::<V, T> as *const ()),
        Ptr(do_hash::<T> as *const ()),
    ]
}

const fn new_slots<const V: u32, T: Copy + Default>() -> [Ptr; 6] {
    [
        Ptr(delete::<32> as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
        Ptr(do_compare::<V, T> as *const ()),
        Ptr(do_transform::<V, T> as *const ()),
        Ptr(do_hash::<T> as *const ()),
    ]
}

fn slots(version: u32, kind: Kind) -> &'static [Ptr] {
    let index = match kind {
        Kind::Char => 0,
        Kind::Wide => 1,
        Kind::Short => 2,
    };
    match version {
        60 => &[&CHAR60, &WIDE60, &SHORT60][index].slots,
        80 => &[&CHAR80, &WIDE80, &SHORT80][index].slots,
        90 => &[&CHAR90, &WIDE90, &SHORT90][index].slots,
        100 => &[&CHAR100, &WIDE100, &SHORT100][index].slots,
        110 | 120 => &[&CHAR110, &WIDE110, &SHORT110][index].slots,
        140 => &[&CHAR140, &WIDE140, &SHORT140][index].slots,
        _ => unreachable!(),
    }
}

pub(super) fn register_vtables() {
    for version in [60, 80, 90, 100, 110, 140] {
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            super::register_slots(slots(version, kind));
        }
    }
}

unsafe extern "win64" fn delete<const SIZE: usize>(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this.cast::<[u8; SIZE]>(), flags, |p| {
        if SIZE == 24 {
            facet100_dtor(p.cast());
        } else {
            facet_dtor(p.cast());
        }
    })
    .cast()
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(
    this: *mut Facet,
    _info: *const u8,
) {
    if !this.is_null() {
        if V <= 100 {
            write_field(this, VECTOR, getcoll100());
        } else {
            mpw_getcoll(field_ptr(this, VECTOR));
        }
    }
}

unsafe fn construct<const V: u32>(this: *mut Facet, kind: Kind, refs: usize) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    if V <= 100 {
        facet100_ctor(this, refs);
    } else {
        facet_ctor(this, refs);
    }
    write_field(this, 0, slots(V, kind).as_ptr());
    init::<V>(this, null());
    this
}

pub(in crate::misc) unsafe extern "win64" fn from_info<const V: u32, const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
) -> *mut Facet {
    construct::<V>(this, Kind::code::<K>(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn from_name<const V: u32, const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    if name.is_null() {
        super::legacy::bad_name(V);
    }
    with_locinfo(name, |info| from_info::<V, K>(this, info, refs)).unwrap_or_else(null_mut)
}

pub(in crate::misc) unsafe extern "win64" fn ctor_refs<const V: u32, const K: u8>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    from_name::<V, K>(this, c"C".as_ptr(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(
    this: *mut Facet,
) -> *mut Facet {
    ctor_refs::<V, K>(this, 0)
}

pub(super) unsafe fn make_facet<const V: u32>(
    kind: Kind,
    out: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    if !out.is_null() && read_unaligned(out).is_null() {
        let dst = heap::malloc(if V <= 100 { 24 } else { 32 }).cast::<Facet>();
        if dst.is_null() {
            return usize::MAX;
        }
        let p = if loc.is_null() {
            construct::<V>(dst, kind, 0)
        } else {
            let name = if V <= 100 {
                abi::<V>().locale_name(loc.cast())
            } else if V < 140 {
                locale_name(&as_140(loc.cast()))
            } else {
                locale_name(loc.cast())
            };
            with_locinfo(name, |_| construct::<V>(dst, kind, 0)).unwrap_or_else(null_mut)
        };
        if p.is_null() {
            heap::free(dst.cast());
            return usize::MAX;
        }
        write_unaligned(out, p.cast_const());
    }
    1
}

pub(in crate::misc) unsafe extern "win64" fn getcat<const V: u32, const K: u8>(
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    make_facet::<V>(Kind::code::<K>(), out, loc.cast())
}

pub(in crate::misc) unsafe extern "win64" fn getcat60() -> usize {
    make_facet::<60>(Kind::Char, null_mut(), null())
}

pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8>(
    out: *mut *const Facet,
) -> usize {
    getcat::<80, K>(out, super::legacy::old::classic::<80>())
}

pub(in crate::misc) unsafe extern "win64" fn do_compare<const V: u32, T>(
    this: *const Facet,
    a: *const T,
    a_end: *const T,
    b: *const T,
    b_end: *const T,
) -> i32 {
    if this.is_null() || range_len(a, a_end).is_none() || range_len(b, b_end).is_none() {
        return -2;
    }
    let vector = this.cast::<u8>().add(VECTOR);
    match (V <= 100, size_of::<T>()) {
        (true, 1) => old_crt::strcoll(
            a.cast(),
            a_end.cast(),
            b.cast(),
            b_end.cast(),
            vector.cast(),
        ),
        (true, 2) => old_crt::wcscoll(
            a.cast(),
            a_end.cast(),
            b.cast(),
            b_end.cast(),
            vector.cast(),
        ),
        (false, 1) => compare_bytes(
            a.cast(),
            a_end.cast(),
            b.cast(),
            b_end.cast(),
            vector.cast(),
        ),
        (false, 2) => mpw_wcscoll(
            a.cast(),
            a_end.cast(),
            b.cast(),
            b_end.cast(),
            vector.cast(),
        ),
        _ => -2,
    }
}

pub(in crate::misc) unsafe extern "win64" fn do_hash<T>(
    _this: *const Facet,
    first: *const T,
    last: *const T,
) -> i32 {
    let Some(len) = range_len(first, last) else {
        return 0;
    };
    let mut value = 0u32;
    for i in 0..len {
        // MSVC 'char' is signed by default. The arithmetic in Wine's
        // collate::do_hash is a wrapping LONG rotation followed by addition.
        let ch = if size_of::<T>() == 1 {
            read_unaligned(first.cast::<i8>().add(i)) as u32
        } else {
            u32::from(read_unaligned(first.cast::<u16>().add(i)))
        };
        value = value.rotate_left(8).wrapping_add(ch);
    }
    value as i32
}

unsafe fn key<const V: u32, T: Copy + Default>(
    this: *const Facet,
    first: *const T,
    last: *const T,
) -> Option<Vec<T>> {
    let count = range_len(first, last)?;
    if count == 0 {
        return Some(Vec::new());
    }
    let vector = this.cast::<u8>().add(VECTOR);
    let transform = |dst: *mut T, end: *mut T| match (V <= 100, size_of::<T>()) {
        (true, 1) => old_crt::strxfrm(
            dst.cast(),
            end.cast(),
            first.cast(),
            last.cast(),
            vector.cast(),
        ),
        (true, 2) => old_crt::wcsxfrm(
            dst.cast(),
            end.cast(),
            first.cast(),
            last.cast(),
            vector.cast(),
        ),
        (false, 1) => transform_bytes(
            dst.cast(),
            end.cast(),
            first.cast(),
            last.cast(),
            vector.cast(),
        ),
        (false, 2) => mpw_wcsxfrm(
            dst.cast(),
            end.cast(),
            first.cast(),
            last.cast(),
            vector.cast(),
        ),
        _ => ERROR,
    };
    let n = transform(null_mut(), null_mut());
    if n >= ERROR {
        return None;
    }
    let mut buf = Vec::<T>::new();
    buf.try_reserve_exact(n).ok()?;
    buf.resize(n, T::default());
    let dst = buf.as_mut_ptr();
    if transform(dst, dst.add(n)) != n {
        return None;
    }
    Some(buf)
}

// Wine's collate::transform is a stub. Match the MSVC STL (stl/inc/locale)
// contract by returning the complete _Strxfrm/_Wcsxfrm key, or an empty
// string on conversion failure. The hidden result is owned by the caller.
pub(in crate::misc) unsafe extern "win64" fn do_transform<const V: u32, T: Copy + Default>(
    this: *const Facet,
    out: *mut u8,
    first: *const T,
    last: *const T,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return null_mut();
    }
    let data = key::<V, T>(this, first, last).unwrap_or_default();
    if V <= 100 {
        abi::<V>().write_units(out, data.as_ptr(), data.len())
    } else {
        BasicString::construct(out.cast(), data.as_ptr(), data.len(), V >= 140).cast()
    }
}

// The three public nonvirtual wrappers are exported only in VC6-9.
pub(in crate::misc) unsafe extern "win64" fn compare<T>(
    this: *mut Facet,
    a: *const T,
    a_end: *const T,
    b: *const T,
    b_end: *const T,
) -> i32 {
    if this.is_null() {
        return -2;
    }
    let method = facet_slot(this, 1);
    if method == 0 {
        return -2;
    }
    crate::call_guest8(
        method,
        this as u64,
        a as u64,
        a_end as u64,
        b as u64,
        b_end as u64,
        0,
        0,
        0,
    ) as i32
}

// VC6 exports locale::operator()(const string&, const string&).
// Microsoft Learn, C++ Standard Library, locale::operator(): compare
// complete ranges using the locale's collate<char>, including any
// user-installed virtual override and embedded zero bytes.
pub(in crate::misc) unsafe extern "win64" fn less60(
    loc: *const usize,
    a: *const u8,
    b: *const u8,
) -> u8 {
    use super::super::ID_COLLATE_D;
    use super::legacy::{facet100_incref, release100};
    if loc.is_null() || a.is_null() || b.is_null() || read_unaligned(loc) == 0 {
        return 0;
    }
    let old = abi::<60>();
    let (a_start, a_len) = (old.string_cstr(a), old.string_len(a));
    let (b_start, b_len) = (old.string_cstr(b), old.string_len(b));
    if a_len > isize::MAX as usize || b_len > isize::MAX as usize {
        return 0;
    }
    let id = super::id_value(ID_COLLATE_D.0.get().cast());
    let mut facet = old.locale_getfacet(loc, id);
    let temporary = facet.is_null();
    if temporary {
        let mut created = null();
        make_facet::<60>(Kind::Char, &mut created, loc.cast());
        if created.is_null() {
            return 0;
        }
        facet = created.cast_mut();
        facet100_incref(facet);
    }
    let order = compare(
        facet,
        a_start,
        a_start.add(a_len),
        b_start,
        b_start.add(b_len),
    );
    if temporary {
        release100(facet);
    }
    (order < 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn transform<T>(
    this: *mut Facet,
    out: *mut u8,
    first: *const T,
    last: *const T,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return null_mut();
    }
    let method = facet_slot(this, 2);
    if method == 0 {
        return null_mut();
    }
    crate::call_guest8(
        method,
        this as u64,
        out as u64,
        first as u64,
        last as u64,
        0,
        0,
        0,
        0,
    ) as *mut u8
}

pub(in crate::misc) unsafe extern "win64" fn hash<T>(
    this: *mut Facet,
    first: *const T,
    last: *const T,
) -> i32 {
    if this.is_null() {
        return 0;
    }
    let method = facet_slot(this, 3);
    if method == 0 {
        return 0;
    }
    crate::call_guest8(
        method,
        this as u64,
        first as u64,
        last as u64,
        0,
        0,
        0,
        0,
        0,
    ) as i32
}

#[cfg(test)]
mod tests {
    use super::super::tests::{resolve, Storage, RUNTIMES};
    use super::*;
    use std::mem::transmute;
    use std::ptr::{null, write_unaligned};

    type Compare =
        unsafe extern "win64" fn(*const u8, *const u8, *const u8, *const u8, *const Collvec) -> i32;
    type Transform =
        unsafe extern "win64" fn(*mut u8, *mut u8, *const u8, *const u8, *const Collvec) -> usize;

    #[test]
    fn bounded_c_collation_preserves_zeroes_and_allows_overlapping_copy() {
        unsafe {
            for dll in RUNTIMES {
                let compare: Compare = transmute(resolve(dll, "_Strcoll"));
                let transform: Transform = transmute(resolve(dll, "_Strxfrm"));
                let cv = Collvec {
                    page: 0,
                    _pad: 0,
                    locale_name: null_mut(),
                };
                let mut buf = *b"!a\0z___!";
                let src = buf.as_mut_ptr().add(1);
                let right = b"a\0x".as_ptr();
                assert_eq!(compare(src, src.add(3), right, right.add(3), &cv), 1);
                assert_eq!(compare(src, src.add(2), right, right.add(2), &cv), 0);
                assert_eq!(compare(src.add(1), src, right, right.add(1), &cv), -2);
                assert_eq!(transform(null_mut(), null_mut(), src, src.add(3), &cv), 3);
                assert_eq!(transform(src.add(1), src.add(3), src, src.add(3), &cv), 3);
                assert_eq!(&buf, b"!a\0z___!");
                assert_eq!(transform(src.add(1), src.add(4), src, src.add(3), &cv), 3);
                assert_eq!(&buf, b"!aa\0z__!");
                assert_eq!(transform(src.add(1), src, src, src.add(3), &cv), ERROR);
                assert_eq!(transform(null_mut(), null_mut(), null(), null(), &cv), 0);
            }
        }
    }

    #[test]
    fn named_byte_collation_and_sort_keys_agree_and_reject_invalid_utf8() {
        unsafe {
            for dll in RUNTIMES {
                let compare: Compare = transmute(resolve(dll, "_Strcoll"));
                let transform: Transform = transmute(resolve(dll, "_Strxfrm"));
                for (tag, expected) in [("de-DE", -1), ("sv-SE", 1)] {
                    let mut storage = Storage::<18>::new();
                    let cv = storage.guest::<Collvec>();
                    let mut name = crate::strings::to_wide_z(tag);
                    write_unaligned(
                        cv,
                        Collvec {
                            page: 1252,
                            _pad: 0,
                            locale_name: name.as_mut_ptr(),
                        },
                    );
                    let umlaut = b"\xe4!".as_ptr();
                    let zed = b"z!".as_ptr();
                    assert_eq!(
                        compare(umlaut, umlaut.add(1), zed, zed.add(1), cv),
                        expected
                    );
                    let key = |src: *const u8| {
                        let n = transform(null_mut(), null_mut(), src, src.add(1), cv);
                        assert!((1..128).contains(&n));
                        let mut dst = vec![0xa5u8; n + 2];
                        let start = dst.as_mut_ptr().add(1);
                        assert_eq!(transform(start, start.add(n - 1), src, src.add(1), cv), n);
                        assert!(dst.iter().all(|&b| b == 0xa5));
                        assert_eq!(transform(start, start.add(n), src, src.add(1), cv), n);
                        assert_eq!((dst[0], dst[n + 1]), (0xa5, 0xa5));
                        dst[1..=n].to_vec()
                    };
                    assert_eq!(key(umlaut) < key(zed), expected < 0);
                    write_unaligned(
                        cv,
                        Collvec {
                            page: 65001,
                            _pad: 0,
                            locale_name: name.as_mut_ptr(),
                        },
                    );
                    let invalid = b"\xc3".as_ptr();
                    let mut output = [0xa5u8; 16];
                    let dest = output.as_mut_ptr();
                    assert_eq!(
                        transform(dest, dest.add(16), invalid, invalid.add(1), cv),
                        ERROR
                    );
                    assert_eq!(output, [0xa5; 16]);
                    storage.check();
                }
            }
        }
    }

    unsafe fn check_old<const V: u32, const N: usize>() {
        let lookup = |n: &str| {
            crate::lookup(&format!("msvcp{V}.dll"), n).unwrap_or_else(|| panic!("{V}: {n}"))
        };
        let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
            transmute(lookup("??0?$collate@G@std@@QEAA@_K@Z"));
        let dtor: unsafe extern "win64" fn(*mut Facet) = transmute(lookup(if V == 60 {
            "??1?$collate@G@std@@UEAA@XZ"
        } else {
            "??1?$collate@G@std@@MEAA@XZ"
        }));
        let compare: unsafe extern "win64" fn(
            *mut Facet,
            *const u16,
            *const u16,
            *const u16,
            *const u16,
        ) -> i32 = transmute(lookup("?compare@?$collate@G@std@@QEBAHPEBG000@Z"));
        let hash: unsafe extern "win64" fn(*mut Facet, *const u16, *const u16) -> i32 =
            transmute(lookup("?hash@?$collate@G@std@@QEBAJPEBG0@Z"));
        let transform: unsafe extern "win64" fn(
            *mut Facet,
            *mut u8,
            *const u16,
            *const u16,
        ) -> *mut u8 = transmute(lookup(concat!(
            "?transform@?$collate@G@std@@QEBA?AV?$basic_string@",
            "GU?$char_traits@G@std@@V?$allocator@G@2@@2@PEBG0@Z"
        )));
        let mut storage = Storage::<26>::new();
        let mut text = Storage::<22>::new();
        let mut key = Storage::<N>::new();
        let this = storage.guest();
        let first = text.guest::<u16>();
        let out = key.guest();
        let input = [65u16, 0, 66, 0x03b1, 0x04ff, 0, 0x10a7, 88, 89, 90];
        for (i, &ch) in input.iter().enumerate() {
            write_unaligned(first.add(i), ch);
        }
        let end = first.add(input.len());
        assert_eq!(ctor(this, 1), this);
        assert_eq!(
            super::super::read_field::<_, *const ()>(this, 0),
            lookup("??_7?$collate@G@std@@6B@")
        );
        assert_eq!(compare(this, first, end, first, end), 0);
        assert_eq!(compare(this, first, first.add(2), first, end), -1);
        assert_eq!(compare(this, end, first, first, end), -2);
        assert_eq!(hash(this, first, first.add(3)), 0x00410042);
        assert!(transform(this, null_mut(), first, end).is_null());
        assert_eq!(transform(this, out, first, end), out);
        assert_eq!(abi::<V>().take_units::<u16>(out).unwrap(), input);
        dtor(this);
        storage.check();
        text.check();
        key.check();
    }

    #[test]
    fn collate_compare_hash_and_transform_dispatch_to_versioned_legacy_vtables() {
        unsafe {
            check_old::<60, 34>();
            check_old::<80, 42>();
            check_old::<90, 42>();
        }
    }

    #[test]
    fn named_collate_snapshot_outlives_locinfo_and_populates_the_hidden_key() {
        unsafe {
            let lookup = |n: &str| crate::lookup("msvcp90.dll", n).unwrap_or_else(|| panic!("{n}"));
            let ctor: unsafe extern "win64" fn(*mut Facet, *const c_char, usize) -> *mut Facet =
                transmute(lookup("??0?$collate@D@std@@IEAA@PEBD_K@Z"));
            let cmp: unsafe extern "win64" fn(
                *mut Facet,
                *const u8,
                *const u8,
                *const u8,
                *const u8,
            ) -> i32 = transmute(lookup("?compare@?$collate@D@std@@QEBAHPEBD000@Z"));
            let key: unsafe extern "win64" fn(
                *mut Facet,
                *mut u8,
                *const u8,
                *const u8,
            ) -> *mut u8 = transmute(lookup(concat!(
                "?transform@?$collate@D@std@@QEBA?AV?$basic_string@",
                "DU?$char_traits@D@std@@V?$allocator@D@2@@2@PEBD0@Z"
            )));
            let mut raw = Storage::<26>::new();
            let this = raw.guest();
            assert_eq!(ctor(this, c"de-DE".as_ptr(), 0), this);
            let a = b"\xe4".as_ptr();
            let z = b"z".as_ptr();
            assert_eq!(cmp(this, a, a.add(1), z, z.add(1)), -1);
            let mut result = Storage::<42>::new();
            let out = result.guest();
            assert_eq!(key(this, out, a, a.add(1)), out);
            let left = abi::<90>().take_units::<u8>(out).unwrap();
            assert_eq!(key(this, out, z, z.add(1)), out);
            let right = abi::<90>().take_units::<u8>(out).unwrap();
            assert!(!left.is_empty() && left < right);
            facet100_dtor(this);
            raw.check();
            result.check();
        }
    }
}
