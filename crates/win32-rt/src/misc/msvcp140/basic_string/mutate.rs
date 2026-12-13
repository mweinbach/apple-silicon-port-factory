// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp60/string.c and
// dlls/msvcp90/string.c, copyright 2010, 2012 Piotr Caban for CodeWeavers.

//! Non-iterator basic_string overloads. A returning member receives
//! "this" then the destination, while operator+ receives the destination
//! first and never takes ownership of either argument.

use super::{abi, throw_bad_alloc, Abi, Piece, Span, Text};
use std::ptr::{self, null_mut};

unsafe fn construct(a: Abi, dst: *mut u8, left: Span, right: Span) -> *mut u8 {
    if dst.is_null() {
        return null_mut();
    }
    let n = a.total(left.len, right.len);
    // Match the capacity reached by a copy construction followed by
    // append, without publishing a prefix if allocation fails.
    let mut tmp = [0u8; 40];
    let result = a.text(tmp.as_mut_ptr());
    result.tidy(false, 0);
    if n > result.cap() {
        let initial = if a.cow() {
            left.len
        } else if left.len <= result.cap() {
            result.cap()
        } else {
            a.grown_capacity(result.cap(), left.len)
        };
        let cap = if n <= initial {
            initial
        } else if a.cow() && initial == 0 {
            n
        } else {
            a.grown_capacity(initial, n)
        };
        if !result.try_reallocate_with_capacity(n, cap) {
            throw_bad_alloc(a.old as u32);
        }
    }
    let p = result.storage();
    if left.len != 0 {
        ptr::copy_nonoverlapping(left.data, p, left.len * a.width);
    }
    if right.len != 0 {
        ptr::copy_nonoverlapping(right.data, p.add(left.len * a.width), right.len * a.width);
    }
    result.eos(n);
    ptr::copy_nonoverlapping(tmp.as_ptr(), dst, a.old.string_size());
    dst
}

pub(in crate::misc) unsafe extern "win64" fn ctor_substr<const V: u32, const W: usize>(
    dst: *mut u8,
    src: *const u8,
    pos: usize,
    n: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    construct(
        a,
        dst,
        a.text(src).sub(pos, n),
        Span {
            data: ptr::null(),
            len: 0,
        },
    )
}

pub(in crate::misc) unsafe extern "win64" fn ctor_substr_alloc<const V: u32, const W: usize>(
    dst: *mut u8,
    src: *const u8,
    pos: usize,
    n: usize,
    _allocator: *const u8,
) -> *mut u8 {
    ctor_substr::<V, W>(dst, src, pos, n)
}

pub(in crate::misc) unsafe extern "win64" fn substr<const V: u32, const W: usize>(
    this: *const u8,
    dst: *mut u8,
    pos: usize,
    n: usize,
) -> *mut u8 {
    ctor_substr::<V, W>(dst, this, pos, n)
}

pub(in crate::misc) unsafe extern "win64" fn concat<const V: u32, const W: usize>(
    dst: *mut u8,
    left: *const u8,
    right: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    construct(a, dst, a.text(left).view(), a.text(right).view())
}

pub(in crate::misc) unsafe extern "win64" fn concat_cstr<const V: u32, const W: usize>(
    dst: *mut u8,
    left: *const u8,
    right: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    construct(a, dst, a.text(left).view(), a.cstr(right))
}

pub(in crate::misc) unsafe extern "win64" fn cstr_concat<const V: u32, const W: usize>(
    dst: *mut u8,
    left: *const u8,
    right: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    construct(a, dst, a.cstr(left), a.text(right).view())
}

pub(in crate::misc) unsafe extern "win64" fn concat_char<const V: u32>(
    dst: *mut u8,
    left: *const u8,
    right: u8,
) -> *mut u8 {
    let a = abi::<V, 1>();
    construct(
        a,
        dst,
        a.text(left).view(),
        Span {
            data: &right,
            len: 1,
        },
    )
}

pub(in crate::misc) unsafe extern "win64" fn concat_wide<const V: u32>(
    dst: *mut u8,
    left: *const u8,
    right: u16,
) -> *mut u8 {
    let a = abi::<V, 2>();
    construct(
        a,
        dst,
        a.text(left).view(),
        Span {
            data: (&raw const right).cast(),
            len: 1,
        },
    )
}

pub(in crate::misc) unsafe extern "win64" fn char_concat<const V: u32>(
    dst: *mut u8,
    left: u8,
    right: *const u8,
) -> *mut u8 {
    let a = abi::<V, 1>();
    construct(
        a,
        dst,
        Span {
            data: &left,
            len: 1,
        },
        a.text(right).view(),
    )
}

pub(in crate::misc) unsafe extern "win64" fn wide_concat<const V: u32>(
    dst: *mut u8,
    left: u16,
    right: *const u8,
) -> *mut u8 {
    let a = abi::<V, 2>();
    construct(
        a,
        dst,
        Span {
            data: (&raw const left).cast(),
            len: 1,
        },
        a.text(right).view(),
    )
}

impl Text {
    pub(super) unsafe fn append(self, piece: Piece) -> *mut u8 {
        self.splice(self.len(), 0, piece)
    }

    unsafe fn resize(self, n: usize, unit: u16) {
        let current = self.len();
        if current < n {
            self.append(Piece::Repeat(unit, n - current));
        } else if current != n {
            self.splice(n, usize::MAX, Piece::Repeat(0, 0));
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn erase<const V: u32, const W: usize>(
    this: *mut u8,
    off: usize,
    n: usize,
) -> *mut u8 {
    abi::<V, W>().text(this).splice(off, n, Piece::Repeat(0, 0))
}

pub(in crate::misc) unsafe extern "win64" fn resize<const V: u32, const W: usize>(
    this: *mut u8,
    n: usize,
) {
    abi::<V, W>().text(this).resize(n, 0);
}

pub(in crate::misc) unsafe extern "win64" fn resize_char<const V: u32>(
    this: *mut u8,
    n: usize,
    ch: u8,
) {
    abi::<V, 1>().text(this).resize(n, ch.into());
}

pub(in crate::misc) unsafe extern "win64" fn resize_wide<const V: u32>(
    this: *mut u8,
    n: usize,
    ch: u16,
) {
    abi::<V, 2>().text(this).resize(n, ch);
}

pub(in crate::misc) unsafe extern "win64" fn assign_substr<const V: u32, const W: usize>(
    this: *mut u8,
    src: *const u8,
    off: usize,
    n: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .splice(0, usize::MAX, Piece::Copy(a.text(src).sub(off, n)))
}

pub(in crate::misc) unsafe extern "win64" fn append_substr<const V: u32, const W: usize>(
    this: *mut u8,
    src: *const u8,
    off: usize,
    n: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).append(Piece::Copy(a.text(src).sub(off, n)))
}

pub(in crate::misc) unsafe extern "win64" fn append<const V: u32, const W: usize>(
    this: *mut u8,
    src: *const u8,
) -> *mut u8 {
    append_substr::<V, W>(this, src, 0, usize::MAX)
}

pub(in crate::misc) unsafe extern "win64" fn append_range<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).append(Piece::Copy(a.range(first, last)))
}

pub(in crate::misc) unsafe extern "win64" fn append_cstr<const V: u32, const W: usize>(
    this: *mut u8,
    src: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).append(Piece::Copy(a.cstr(src)))
}

pub(in crate::misc) unsafe extern "win64" fn append_units<const V: u32, const W: usize>(
    this: *mut u8,
    data: *const u8,
    len: usize,
) -> *mut u8 {
    abi::<V, W>()
        .text(this)
        .append(Piece::Copy(Span { data, len }))
}

pub(in crate::misc) unsafe extern "win64" fn append_chars<const V: u32>(
    this: *mut u8,
    n: usize,
    ch: u8,
) -> *mut u8 {
    abi::<V, 1>().text(this).append(Piece::Repeat(ch.into(), n))
}

pub(in crate::misc) unsafe extern "win64" fn append_wides<const V: u32>(
    this: *mut u8,
    n: usize,
    ch: u16,
) -> *mut u8 {
    abi::<V, 2>().text(this).append(Piece::Repeat(ch, n))
}

pub(in crate::misc) unsafe extern "win64" fn append_char<const V: u32>(
    this: *mut u8,
    ch: u8,
) -> *mut u8 {
    append_chars::<V>(this, 1, ch)
}

pub(in crate::misc) unsafe extern "win64" fn append_wide<const V: u32>(
    this: *mut u8,
    ch: u16,
) -> *mut u8 {
    append_wides::<V>(this, 1, ch)
}

pub(in crate::misc) unsafe extern "win64" fn push_char<const V: u32>(this: *mut u8, ch: u8) {
    append_char::<V>(this, ch);
}

pub(in crate::misc) unsafe extern "win64" fn push_wide<const V: u32>(this: *mut u8, ch: u16) {
    append_wide::<V>(this, ch);
}

pub(in crate::misc) unsafe extern "win64" fn insert_substr<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    src: *const u8,
    off: usize,
    n: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .splice(pos, 0, Piece::Copy(a.text(src).sub(off, n)))
}

pub(in crate::misc) unsafe extern "win64" fn insert<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    src: *const u8,
) -> *mut u8 {
    insert_substr::<V, W>(this, pos, src, 0, usize::MAX)
}

pub(in crate::misc) unsafe extern "win64" fn insert_units<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    data: *const u8,
    len: usize,
) -> *mut u8 {
    abi::<V, W>()
        .text(this)
        .splice(pos, 0, Piece::Copy(Span { data, len }))
}

pub(in crate::misc) unsafe extern "win64" fn insert_cstr<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    src: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).splice(pos, 0, Piece::Copy(a.cstr(src)))
}

pub(in crate::misc) unsafe extern "win64" fn insert_chars<const V: u32>(
    this: *mut u8,
    pos: usize,
    n: usize,
    ch: u8,
) -> *mut u8 {
    abi::<V, 1>()
        .text(this)
        .splice(pos, 0, Piece::Repeat(ch.into(), n))
}

pub(in crate::misc) unsafe extern "win64" fn insert_wides<const V: u32>(
    this: *mut u8,
    pos: usize,
    n: usize,
    ch: u16,
) -> *mut u8 {
    abi::<V, 2>()
        .text(this)
        .splice(pos, 0, Piece::Repeat(ch, n))
}

pub(in crate::misc) unsafe extern "win64" fn replace_substr<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    src: *const u8,
    off: usize,
    n: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .splice(pos, erase, Piece::Copy(a.text(src).sub(off, n)))
}

pub(in crate::misc) unsafe extern "win64" fn replace<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    src: *const u8,
) -> *mut u8 {
    replace_substr::<V, W>(this, pos, erase, src, 0, usize::MAX)
}

pub(in crate::misc) unsafe extern "win64" fn replace_units<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    data: *const u8,
    len: usize,
) -> *mut u8 {
    abi::<V, W>()
        .text(this)
        .splice(pos, erase, Piece::Copy(Span { data, len }))
}

pub(in crate::misc) unsafe extern "win64" fn replace_cstr<const V: u32, const W: usize>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    src: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).splice(pos, erase, Piece::Copy(a.cstr(src)))
}

pub(in crate::misc) unsafe extern "win64" fn replace_chars<const V: u32>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    n: usize,
    ch: u8,
) -> *mut u8 {
    abi::<V, 1>()
        .text(this)
        .splice(pos, erase, Piece::Repeat(ch.into(), n))
}

pub(in crate::misc) unsafe extern "win64" fn replace_wides<const V: u32>(
    this: *mut u8,
    pos: usize,
    erase: usize,
    n: usize,
    ch: u16,
) -> *mut u8 {
    abi::<V, 2>()
        .text(this)
        .splice(pos, erase, Piece::Repeat(ch, n))
}
