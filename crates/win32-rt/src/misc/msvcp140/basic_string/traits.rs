// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{memory.c,string.c} and
// dlls/msvcp{60,80,90}/*.spec. Copyright 2010 Piotr Caban for CodeWeavers.

//! The stateless default allocator, _String_val base, and character
//! operations used by the exported string and stream specializations.

use super::{abi, heap, invalid, throw_bad_alloc, Span};
use crate::ucrt::string::{memcpy_s, memmove_s};
use std::ptr::{self, null, null_mut};

// allocator<T>, char_traits<T>, and the allocator base in these ABIs
// have no non-static member state. Their constructors and assignment
// operators must leave adjacent derived-class storage untouched.
pub(in crate::misc) unsafe extern "win64" fn empty_ctor(this: *mut u8) -> *mut u8 {
    this
}

pub(in crate::misc) unsafe extern "win64" fn empty_copy(
    this: *mut u8,
    _other: *const u8,
) -> *mut u8 {
    this
}

pub(in crate::misc) unsafe extern "win64" fn empty_allocator_base(
    this: *mut u8,
    // The by-value allocator has a user-provided copy constructor.
    // Win64 supplies a pointer to the temporary even for an empty type.
    _allocator: *const u8,
) -> *mut u8 {
    this
}

pub(in crate::misc) unsafe extern "win64" fn address(_this: *const u8, p: *mut u8) -> *mut u8 {
    p
}

pub(in crate::misc) unsafe extern "win64" fn max_size<const W: usize>(_this: *const u8) -> usize {
    u32::MAX as usize / W
}

pub(in crate::misc) unsafe extern "win64" fn allocate<const V: u32, const W: usize>(
    this: *const u8,
    count: usize,
) -> *mut u8 {
    if count > max_size::<W>(this) {
        throw_bad_alloc(V)
    }
    // Calling operator new preserves _callnewh even if malloc's
    // _newmode is disabled, and allocates distinct storage for zero.
    let p = crate::msvcrt::alloc::operator_new(count * W);
    if p.is_null() {
        throw_bad_alloc(V)
    }
    p.cast()
}

pub(in crate::misc) unsafe extern "win64" fn allocate_hint<const V: u32, const W: usize>(
    this: *const u8,
    count: usize,
    _hint: *const u8,
) -> *mut u8 {
    // This stateless allocator does not use the locality hint.
    allocate::<V, W>(this, count)
}

pub(in crate::misc) unsafe extern "win64" fn deallocate(
    _this: *const u8,
    p: *mut u8,
    _count: usize,
) {
    heap::free(p.cast());
}

pub(in crate::misc) unsafe extern "win64" fn construct<const W: usize>(
    _this: *const u8,
    p: *mut u8,
    value: *const u8,
) {
    assign::<W>(p, value);
}

pub(in crate::misc) unsafe extern "win64" fn destroy(_this: *const u8, _p: *mut u8) {
    // char, unsigned short, and wchar_t have trivial destructors.
}

pub(in crate::misc) unsafe extern "win64" fn assign<const W: usize>(p: *mut u8, value: *const u8) {
    if p.is_null() || value.is_null() {
        invalid();
        return;
    }
    ptr::copy(value, p, W);
}

unsafe fn fill<const W: usize>(dst: *mut u8, n: usize, unit: u16) -> *mut u8 {
    if n != 0 && (dst.is_null() || n > isize::MAX as usize / W) {
        invalid();
        return null_mut();
    }
    abi::<90, W>().repeat(dst, n, unit);
    dst
}

pub(in crate::misc) unsafe extern "win64" fn fill_char(dst: *mut u8, n: usize, ch: u8) -> *mut u8 {
    fill::<1>(dst, n, ch.into())
}

pub(in crate::misc) unsafe extern "win64" fn fill_wide(dst: *mut u8, n: usize, ch: u16) -> *mut u8 {
    fill::<2>(dst, n, ch)
}

// VC6 takes the fill character by reference, while VC8/9 take its value.
pub(in crate::misc) unsafe extern "win64" fn fill_ref<const W: usize>(
    dst: *mut u8,
    n: usize,
    ch: *const u8,
) -> *mut u8 {
    if n == 0 {
        return dst;
    }
    if ch.is_null() {
        invalid();
        return null_mut();
    }
    fill::<W>(dst, n, abi::<60, W>().load(ch, 0))
}

pub(in crate::misc) unsafe extern "win64" fn eq<const W: usize>(a: *const u8, b: *const u8) -> u8 {
    let unit = abi::<90, W>();
    (unit.load(a, 0) == unit.load(b, 0)) as u8
}

pub(in crate::misc) unsafe extern "win64" fn eq_int(a: *const i32, b: *const i32) -> u8 {
    (a.read_unaligned() == b.read_unaligned()) as u8
}

pub(in crate::misc) unsafe extern "win64" fn lt_char(a: *const i8, b: *const i8) -> u8 {
    (a.read_unaligned() < b.read_unaligned()) as u8
}

pub(in crate::misc) unsafe extern "win64" fn lt_wide(a: *const u16, b: *const u16) -> u8 {
    (a.read_unaligned() < b.read_unaligned()) as u8
}

pub(in crate::misc) unsafe extern "win64" fn compare<const W: usize, const SHORT: bool>(
    a: *const u8,
    b: *const u8,
    n: usize,
) -> i32 {
    if n != 0 && (a.is_null() || b.is_null() || n > isize::MAX as usize / W) {
        invalid();
        return 0;
    }
    // In Wine the unsigned-short specialization uses a code-unit loop,
    // while wchar_t comparison delegates to memcmp.
    abi::<90, W>().compare_ordered(Span { data: a, len: n }, Span { data: b, len: n }, SHORT)
}

pub(in crate::misc) unsafe extern "win64" fn length<const W: usize>(s: *const u8) -> usize {
    if s.is_null() {
        invalid();
        return 0;
    }
    let a = abi::<90, W>();
    let mut n = 0;
    while a.load(s, n) != 0 {
        n += 1;
    }
    n
}

pub(in crate::misc) unsafe extern "win64" fn find<const W: usize>(
    p: *const u8,
    count: usize,
    ch: *const u8,
) -> *const u8 {
    if count == 0 {
        return null();
    }
    if p.is_null() || ch.is_null() || count > isize::MAX as usize / W {
        invalid();
        return null();
    }
    let a = abi::<90, W>();
    let target = a.load(ch, 0);
    for i in 0..count {
        if a.load(p, i) == target {
            return p.add(i * W);
        }
    }
    null()
}

pub(in crate::misc) unsafe extern "win64" fn transfer_s<const W: usize, const MOVE: bool>(
    dst: *mut u8,
    capacity: usize,
    src: *const u8,
    n: usize,
) -> *mut u8 {
    if n > isize::MAX as usize / W {
        invalid();
        return null_mut();
    }
    let cap = capacity.saturating_mul(W);
    if MOVE {
        memmove_s(dst.cast(), cap, src.cast(), n * W);
    } else {
        memcpy_s(dst.cast(), cap, src.cast(), n * W);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn transfer<const W: usize, const MOVE: bool>(
    dst: *mut u8,
    src: *const u8,
    n: usize,
) -> *mut u8 {
    transfer_s::<W, MOVE>(dst, n, src, n)
}

pub(in crate::misc) unsafe extern "win64" fn to_char(i: *const i32) -> u8 {
    i.read_unaligned() as u8
}

pub(in crate::misc) unsafe extern "win64" fn to_int(ch: *const u8) -> i32 {
    i32::from(ch.read_unaligned())
}

pub(in crate::misc) unsafe extern "win64" fn wide_value(ch: *const u16) -> u16 {
    ch.read_unaligned()
}

pub(in crate::misc) unsafe extern "win64" fn eof() -> i32 {
    -1
}

pub(in crate::misc) unsafe extern "win64" fn wide_eof() -> u16 {
    u16::MAX
}

pub(in crate::misc) unsafe extern "win64" fn not_eof(value: *const i32) -> i32 {
    match value.read_unaligned() {
        -1 => 0,
        other => other,
    }
}

pub(in crate::misc) unsafe extern "win64" fn wide_not_eof(value: *const u16) -> u16 {
    match value.read_unaligned() {
        u16::MAX => 0,
        other => other,
    }
}
