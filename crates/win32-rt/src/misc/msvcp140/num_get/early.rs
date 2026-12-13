// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6, VC8, VC9 and VC10 num_get. Overload ordering matches the later
//! libraries, with two fewer virtual functions preceding the overloads.

use super::*;

const fn table<const V: u32, const K: u8>(addr: *const Table<12, 2>) -> Table<12, 2> {
    let desc: &[u8] = match K {
        b'D' => b".?AV?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@",
        b'G' => b".?AV?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@",
        _ => b".?AV?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@",
    };
    Table::new(
        addr,
        [desc, b".?AVfacet@locale@std@@"],
        [
            Ptr(numeric::delete_early as *const ()),
            Ptr(do_get::<V, K, PTR> as *const ()),
            Ptr(do_get::<V, K, LONG_DOUBLE> as *const ()),
            Ptr(do_get::<V, K, DOUBLE> as *const ()),
            Ptr(do_get::<V, K, FLOAT> as *const ()),
            Ptr(do_get::<V, K, UNSIGNED_64> as *const ()),
            Ptr(do_get::<V, K, SIGNED_64> as *const ()),
            Ptr(do_get::<V, K, ULONG> as *const ()),
            Ptr(do_get::<V, K, LONG> as *const ()),
            Ptr(do_get::<V, K, UINT> as *const ()),
            Ptr(do_get::<V, K, USHORT> as *const ()),
            Ptr(do_get::<V, K, BOOL> as *const ()),
        ],
    )
}

numeric::early_constructors!(12);

pub(in crate::misc) unsafe extern "win64" fn do_get<
    const V: u32,
    const K: u8,
    const SLOT: usize,
>(
    _this: *const Facet,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    parse_early(
        numeric::early_kind(K),
        V,
        SLOT,
        result,
        first,
        last,
        ios,
        state,
        target,
    )
}

pub(in crate::misc) unsafe extern "win64" fn getifld<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    flags: i32,
    loc: *const usize,
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let locale = numeric::EarlyLocale::new(V, loc);
    let Some(mut cursor) = Cursor::new_early(first, last, numeric::early_kind(K), locale) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.integer(flags);
    if value.grouped {
        ptr::copy_nonoverlapping(value.text.as_ptr(), dest, value.text.len());
    } else {
        dest.write(0);
    }
    first.write_unaligned(cursor.current);
    value.base
}

unsafe fn get_float(
    kind: Kind,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    loc: numeric::EarlyLocale,
    hex_exp: *mut i32,
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let Some(mut cursor) = Cursor::new_early(first, last, kind, loc) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.float();
    first.write_unaligned(cursor.current);
    store_float_field(value, dest, hex_exp)
}

// VC8/9 pass locale directly. VC9 also introduces _Getffldx, which
// accepts ios_base and a pointer to the hexadecimal exponent.
pub(in crate::misc) unsafe extern "win64" fn getffld<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    loc: *const usize,
) -> i32 {
    get_float(
        numeric::early_kind(K),
        dest,
        first,
        last,
        numeric::EarlyLocale::new(V, loc),
        ptr::null_mut(),
    )
}

pub(in crate::misc) unsafe extern "win64" fn getffldx<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    ios: *const BasicIos,
    exp: *mut i32,
) -> i32 {
    if ios.is_null() {
        return 0;
    }
    let held = numeric::HeldEarlyLocale::from_ios(V, ios);
    get_float(numeric::early_kind(K), dest, first, last, held.view(), exp)
}
