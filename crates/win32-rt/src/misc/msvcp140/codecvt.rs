//! MSVC 14.x codecvt facets. Public members dispatch through the object's
//! vptr, while protected do_* members perform the conversions directly.

// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h},
// dlls/msvcp140/{msvcp140.spec,tests/msvcp140.c} and dlls/msvcp_win/msvcp_win.spec.
// Copyright 2010 Piotr Caban for CodeWeavers, 2016 Daniel Lehman.
// LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

pub(in crate::misc) mod legacy;
mod unicode;
mod wide;

pub(in crate::misc) use unicode::*;
pub(in crate::misc) use wide::*;

use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, locale, rtti, CodecvtU32, CodecvtW, Cvtvec,
    Facet, LocaleId, Locinfo,
};
use crate::Ptr;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

pub(super) const OK: i32 = 0;
pub(super) const PARTIAL: i32 = 1;
const ERROR: i32 = 2;
pub(super) const NOCONV: i32 = 3;
const CTYPE: usize = 2;
// Both UTF specializations carry two 32-bit fields after locale::facet.
// _Mbstatet is 8 bytes. Each facet owns only its own state prefix.
const _: () = {
    assert!(size_of::<Facet>() == 0x10);
    assert!(size_of::<Cvtvec>() == 0x2c);
    assert!(size_of::<CodecvtW>() == 0x40 && offset_of!(CodecvtW, cvt) == 0x10);
    assert!(size_of::<CodecvtU32>() == 0x18);
    assert!(offset_of!(CodecvtU32, maxcode) == 0x10 && offset_of!(CodecvtU32, mode) == 0x14);
};

pub(in crate::misc) static ID_SHORT: LocaleId = LocaleId(UnsafeCell::new([0, 0]));

const BASE_NAME: &[u8] = b".?AVcodecvt_base@std@@";
const FACET_NAME: &[u8] = b".?AVfacet@locale@std@@";

pub(in crate::misc) static BASE: rtti::Table<6, 2> = rtti::Table::new(
    &raw const BASE,
    [BASE_NAME, FACET_NAME],
    [
        Ptr(delete_plain as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
        Ptr(do_false as *const ()),
        Ptr(do_one as *const ()),
        Ptr(do_one as *const ()),
    ],
);

macro_rules! facet_table {
    ($table:ident, $name:literal, $dtor:ident, $noconv:ident, $maxlen:ident, $encoding:ident,
     $input:expr, $output:expr, $unshift:expr, $length:expr) => {
        pub(in crate::misc) static $table: rtti::Table<10, 3> = rtti::Table::new(
            &raw const $table,
            [$name, BASE_NAME, FACET_NAME],
            [
                Ptr($dtor as *const ()),
                Ptr(facet_incref as *const ()),
                Ptr(facet_decref as *const ()),
                Ptr($noconv as *const ()),
                Ptr($maxlen as *const ()),
                Ptr($encoding as *const ()),
                Ptr($input as *const ()),
                Ptr($output as *const ()),
                Ptr($unshift as *const ()),
                Ptr($length as *const ()),
            ],
        );
    };
}

facet_table!(
    CHAR,
    b".?AV?$codecvt@DDU_Mbstatet@@@std@@",
    delete_plain,
    do_true,
    do_one,
    do_one,
    char_copy,
    char_copy,
    do_noconv,
    char_length
);
facet_table!(
    SHORT,
    b".?AV?$codecvt@GDU_Mbstatet@@@std@@",
    codecvt_deleting_dtor,
    do_false,
    wide_max,
    wide_encoding,
    wide_in,
    wide_out,
    wide_unshift,
    wide_length
);
facet_table!(
    WIDE,
    b".?AV?$codecvt@_WDU_Mbstatet@@@std@@",
    codecvt_deleting_dtor,
    do_false,
    wide_max,
    wide_encoding,
    wide_in,
    wide_out,
    wide_unshift,
    wide_length
);
facet_table!(
    UTF16,
    b".?AV?$codecvt@_SDU_Mbstatet@@@std@@",
    delete_utf,
    do_false,
    utf_max,
    do_variable,
    utf16_in,
    utf16_out,
    utf16_unshift,
    utf16_length
);
facet_table!(
    UTF32,
    b".?AV?$codecvt@_UDU_Mbstatet@@@std@@",
    delete_utf,
    do_false,
    utf32_max,
    utf32_encoding,
    utf32_in,
    utf32_out,
    do_noconv,
    utf32_length
);

pub(super) fn register_static_vtables() {
    for slots in [
        BASE.slots.as_slice(),
        CHAR.slots.as_slice(),
        SHORT.slots.as_slice(),
        WIDE.slots.as_slice(),
        UTF16.slots.as_slice(),
        UTF32.slots.as_slice(),
    ] {
        rtti::register_slots(slots);
    }
    legacy_facets::register_static_vtables();
}

unsafe extern "win64" fn delete_plain(this: *mut Facet, flags: u32) -> *mut Facet {
    rtti::deleting_dtor(this, flags, |p| facet_dtor(p))
}

pub(super) unsafe extern "win64" fn codecvt_deleting_dtor(
    this: *mut Facet,
    flags: u32,
) -> *mut Facet {
    rtti::deleting_dtor(this.cast::<CodecvtW>(), flags, |p| facet_dtor(p.cast())).cast()
}

unsafe extern "win64" fn delete_utf(this: *mut Facet, flags: u32) -> *mut Facet {
    rtti::deleting_dtor(this.cast::<CodecvtU32>(), flags, |p| facet_dtor(p.cast())).cast()
}

pub(in crate::misc) unsafe extern "win64" fn destroy(this: *mut Facet) {
    facet_dtor(this);
}

unsafe fn initialize<T>(this: *mut T, refs: usize, slots: &[Ptr]) -> *mut T {
    if !this.is_null() {
        facet_ctor(this.cast(), refs);
        this.cast::<*const Ptr>().write_unaligned(slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    initialize(this, refs, &BASE.slots)
}

pub(in crate::misc) unsafe extern "win64" fn base_default(this: *mut Facet) -> *mut Facet {
    base_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn char_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    initialize(this, refs, &CHAR.slots)
}

pub(in crate::misc) unsafe extern "win64" fn char_loc(
    this: *mut Facet,
    _loc: *const Locinfo,
    refs: usize,
) -> *mut Facet {
    char_refs(this, refs)
}

pub(in crate::misc) unsafe extern "win64" fn char_default(this: *mut Facet) -> *mut Facet {
    char_refs(this, 0)
}

unsafe fn allocate<T>(slot: *mut *const Facet, ctor: impl FnOnce(*mut T) -> *mut T) -> usize {
    if !slot.is_null() && slot.read_unaligned().is_null() {
        let p = crate::ucrt::heap::calloc(1, size_of::<T>()).cast::<T>();
        if !p.is_null() {
            if ctor(p).is_null() {
                crate::ucrt::heap::free(p.cast());
            } else {
                slot.write_unaligned(p.cast());
            }
        }
    }
    CTYPE
}

pub(in crate::misc) unsafe extern "win64" fn codecvt_d_getcat(
    slot: *mut *const Facet,
    _loc: *const c_void,
) -> usize {
    allocate(slot, |p| char_default(p))
}

// Slot numbers from __ASM_VTABLE(codecvt_*) for _MSVCP_VER >= 140. Guest
// subclasses can override every do_* method, including all eight arguments
// of in/out. Do not assume an object has one of our own vptrs.
pub(super) unsafe fn invoke(this: *const c_void, index: usize, args: [usize; 7]) -> Option<i32> {
    if this.is_null() {
        return None;
    }
    let vptr = this.cast::<*const Ptr>().read_unaligned();
    if vptr.is_null() {
        return None;
    }
    let addr = vptr.add(index).read_unaligned().0 as usize;
    if addr == 0 {
        return None;
    }
    let [b, c, d, e, f, g, h] = args;
    Some(crate::call_guest8(
        addr,
        this as u64,
        b as u64,
        c as u64,
        d as u64,
        e as u64,
        f as u64,
        g as u64,
        h as u64,
    ) as i32)
}

pub(in crate::misc) unsafe extern "win64" fn codecvt_always_noconv(this: *const c_void) -> u8 {
    invoke(this, 3, [0; 7]).unwrap_or(0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn max_length(this: *const c_void) -> i32 {
    invoke(this, 4, [0; 7]).unwrap_or(0)
}

pub(in crate::misc) unsafe extern "win64" fn encoding(this: *const c_void) -> i32 {
    invoke(this, 5, [0; 7]).unwrap_or(-1)
}

macro_rules! conversion {
    ($name:ident, $class:ty, $src:ty, $dst:ty, $slot:literal) => {
        conversion!($name, $class, $src, $dst, $slot, u64);
    };
    ($name:ident, $class:ty, $src:ty, $dst:ty, $slot:literal, $state:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            this: *const $class,
            state: *mut $state,
            from: *const $src,
            from_end: *const $src,
            from_next: *mut *const $src,
            to: *mut $dst,
            to_end: *mut $dst,
            to_next: *mut *mut $dst,
        ) -> i32 {
            invoke(
                this.cast(),
                $slot,
                [
                    state as usize,
                    from as usize,
                    from_end as usize,
                    from_next as usize,
                    to as usize,
                    to_end as usize,
                    to_next as usize,
                ],
            )
            .unwrap_or(ERROR)
        }
    };
}
pub(in crate::misc) mod legacy_facets;
conversion!(codecvt_d_in, Facet, u8, u8, 6);
conversion!(codecvt_d_out, Facet, u8, u8, 7);
conversion!(codecvt_w_in, CodecvtW, u8, u16, 6);
conversion!(codecvt_w_out, CodecvtW, u16, u8, 7);
conversion!(utf16_input, CodecvtU32, u8, u16, 6);
conversion!(utf16_output, CodecvtU32, u16, u8, 7);
conversion!(codecvt_u32_in, CodecvtU32, u8, u32, 6);
conversion!(codecvt_u32_out, CodecvtU32, u32, u8, 7);

pub(in crate::misc) unsafe extern "win64" fn codecvt_unshift(
    this: *const c_void,
    state: *mut u64,
    to: *mut u8,
    to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    invoke(
        this,
        8,
        [
            state as usize,
            to as usize,
            to_end as usize,
            to_next as usize,
            0,
            0,
            0,
        ],
    )
    .unwrap_or(ERROR)
}

pub(in crate::misc) unsafe extern "win64" fn length(
    this: *const c_void,
    state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    max: usize,
) -> i32 {
    invoke(
        this,
        9,
        [
            state as usize,
            from as usize,
            from_end as usize,
            max,
            0,
            0,
            0,
        ],
    )
    .unwrap_or(0)
}

pub(in crate::misc) unsafe extern "win64" fn do_false(_this: *const c_void) -> u8 {
    0
}
pub(in crate::misc) unsafe extern "win64" fn do_true(_this: *const c_void) -> u8 {
    1
}
pub(in crate::misc) unsafe extern "win64" fn do_one(_this: *const c_void) -> i32 {
    1
}
pub(in crate::misc) unsafe extern "win64" fn do_variable(_this: *const c_void) -> i32 {
    0
}

unsafe fn finish_shift(to: *mut u8, next: *mut *mut u8, result: i32) -> i32 {
    if next.is_null() {
        return ERROR;
    }
    next.write_unaligned(to);
    result
}

pub(in crate::misc) unsafe extern "win64" fn do_noconv(
    _this: *const c_void,
    _state: *mut u64,
    to: *mut u8,
    _end: *mut u8,
    next: *mut *mut u8,
) -> i32 {
    finish_shift(to, next, NOCONV)
}

// Validate ranges in bytes before any typed pointer arithmetic. An empty
// range may use two null pointers. Neither endpoint must be aligned.
fn count<T>(first: *const T, last: *const T) -> Option<usize> {
    let bytes = (last as usize).checked_sub(first as usize)?;
    if (bytes != 0 && first.is_null()) || bytes > isize::MAX as usize || bytes % size_of::<T>() != 0
    {
        None
    } else {
        Some(bytes / size_of::<T>())
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_length(
    _this: *const c_void,
    _state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    max: usize,
) -> i32 {
    count(from, from_end)
        .unwrap_or(0)
        .min(max)
        .min(i32::MAX as usize) as i32
}

pub(in crate::misc) unsafe extern "win64" fn char_copy(
    _this: *const Facet,
    _state: *mut u64,
    from: *const u8,
    _from_end: *const u8,
    from_next: *mut *const u8,
    to: *mut u8,
    _to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    if from_next.is_null() || to_next.is_null() {
        return ERROR;
    }
    from_next.write_unaligned(from);
    to_next.write_unaligned(to);
    NOCONV
}

struct Buffer<S, D> {
    src: *const S,
    dst: *mut D,
    remaining: usize,
    available: usize,
}

impl<S, D> Buffer<S, D> {
    fn advance(&mut self, read: usize, wrote: usize) {
        self.remaining -= read;
        self.available -= wrote;
        self.src = self.src.wrapping_add(read);
        self.dst = self.dst.wrapping_add(wrote);
    }
}

unsafe fn convert<S, D>(
    from: *const S,
    from_end: *const S,
    from_next: *mut *const S,
    to: *mut D,
    to_end: *mut D,
    to_next: *mut *mut D,
    op: impl FnOnce(&mut Buffer<S, D>) -> i32,
) -> i32 {
    if from_next.is_null() || to_next.is_null() {
        return ERROR;
    }
    from_next.write_unaligned(from);
    to_next.write_unaligned(to);
    let (Some(remaining), Some(available)) = (count(from, from_end), count(to, to_end)) else {
        return ERROR;
    };
    let mut buf = Buffer {
        src: from,
        dst: to,
        remaining,
        available,
    };
    let result = op(&mut buf);
    from_next.write_unaligned(buf.src);
    to_next.write_unaligned(buf.dst);
    result
}

// Microsoft STL stl/inc/xlocale defines _Init as an empty member for
// char, char16_t and char32_t. These three facets have no locale data.
// In particular _Init must preserve custom mode and maxcode on an
// already-constructed UTF facet. The wide specializations use wide_init.
pub(in crate::misc) unsafe extern "win64" fn invariant_init(
    _this: *mut Facet,
    _loc: *const Locinfo,
) {
}

// _Makeloc constructs under an already-active _Locinfo. A missing source
// therefore means the ambient locale, unlike a default facet constructor.
pub(in crate::misc) unsafe fn make_facet<const V: u32>(
    kind: locale::Kind,
    slot: *mut *const Facet,
    src: *const c_void,
) -> usize {
    use locale::Kind;
    if V < 140 {
        return legacy_facets::make::<V>(kind, slot, src);
    }
    match kind {
        Kind::Char => codecvt_d_getcat(slot, src),
        Kind::Wide => wide::wide_getcat(slot, src, &WIDE.slots, true),
        Kind::Short => wide::wide_getcat(slot, src, &SHORT.slots, true),
    }
}

pub(in crate::misc) const fn facet_id<const V: u32>(kind: locale::Kind) -> *mut usize {
    use locale::Kind;
    if V < 140 {
        return legacy_facets::id::<V>(kind);
    }
    match kind {
        Kind::Char => super::ID_CODECVT_D.0.get().cast(),
        Kind::Wide => super::ID_CODECVT_W.0.get().cast(),
        Kind::Short => ID_SHORT.0.get().cast(),
    }
}

#[cfg(test)]
mod tests;
