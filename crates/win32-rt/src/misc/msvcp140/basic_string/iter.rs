// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp60/string.c and
// dlls/msvcp90/string.c, copyright 2010, 2012 Piotr Caban for CodeWeavers.

//! VC6 forward iterators are pointers. VC8/9 pass a 16-byte iterator
//! by implicit reference and return it via a hidden destination. Reverse
//! iterators differ in all three ABIs. VC8 prepends a null container slot.

use super::{abi, invalid, read_field, write_field, Abi, Piece, Span, Text};
use std::ptr::{null, null_mut};

#[derive(Clone, Copy)]
struct Iter {
    owner: *const u8,
    data: *const u8,
}

impl Abi {
    unsafe fn decode(self, p: *const u8) -> Iter {
        if self.cow() || p.is_null() {
            Iter {
                owner: null(),
                data: p,
            }
        } else {
            Iter {
                owner: read_field(p, 0),
                data: read_field(p, 8),
            }
        }
    }

    unsafe fn distance(self, left: Iter, right: Iter) -> usize {
        if !self.cow()
            && (left.owner != right.owner || (left.owner.is_null() && !left.data.is_null()))
        {
            invalid();
            return 0;
        }
        if left.data.is_null() {
            return 0;
        }
        ((left.data as isize).wrapping_sub(right.data as isize) / self.width as isize) as usize
    }

    unsafe fn iter_range(self, first: *const u8, last: *const u8) -> Span {
        let beg = self.decode(first);
        let end = self.decode(last);
        Span {
            data: beg.data,
            len: self.distance(end, beg),
        }
    }
}

impl Text {
    unsafe fn iter_position(self, arg: *const u8) -> usize {
        let start = Iter {
            owner: self.obj,
            data: self.storage(),
        };
        self.abi.distance(self.abi.decode(arg), start)
    }

    unsafe fn write_iter(self, ret: *mut u8, off: usize, reverse: bool) -> *mut u8 {
        let p = self.storage();
        let value = if p.is_null() {
            p
        } else {
            p.wrapping_add(off.wrapping_mul(self.abi.width))
        };
        if self.abi.cow() && !reverse {
            return value;
        }
        if ret.is_null() {
            return null_mut();
        }
        let mut offset = 0;
        if reverse && self.abi.old == super::Old::V80 {
            write_field(ret, 0, null::<u8>());
            offset = 8;
        }
        if !self.abi.cow() {
            write_field(ret, offset, self.obj);
            offset += 8;
        }
        write_field(ret, offset, value);
        ret
    }

    unsafe fn boundary(self, ret: *mut u8, end: bool, reverse: bool) -> *mut u8 {
        if self.abi.cow() {
            self.freeze();
        }
        self.write_iter(ret, if end { self.len() } else { 0 }, reverse)
    }

    unsafe fn erase_iters(
        self,
        ret: *mut u8,
        first: *const u8,
        last: Option<*const u8>,
    ) -> *mut u8 {
        let pos = self.iter_position(first);
        let count = last.map_or(1, |p| self.abi.iter_range(first, p).len);
        self.splice(pos, count, Piece::Repeat(0, 0));
        self.write_iter(ret, pos, false)
    }

    unsafe fn insert_one(self, ret: *mut u8, at: *const u8, ch: u16) -> *mut u8 {
        let pos = self.iter_position(at);
        self.splice(pos, 0, Piece::Repeat(ch, 1));
        self.write_iter(ret, pos, false)
    }

    unsafe fn replace_iters(self, first: *const u8, last: *const u8, piece: Piece) -> *mut u8 {
        let pos = self.iter_position(first);
        self.splice(pos, self.abi.iter_range(first, last).len, piece)
    }
}

pub(in crate::misc) unsafe extern "win64" fn ptr_add<const W: usize>(
    ptr: *mut u8,
    n: usize,
) -> *mut u8 {
    if ptr.is_null() {
        ptr
    } else {
        ptr.wrapping_add(n.wrapping_mul(W))
    }
}

pub(in crate::misc) unsafe extern "win64" fn distance<const V: u32, const W: usize>(
    left: *const u8,
    right: *const u8,
) -> usize {
    let a = abi::<V, W>();
    a.distance(a.decode(left), a.decode(right))
}

pub(in crate::misc) unsafe extern "win64" fn begin60<const W: usize>(this: *mut u8) -> *mut u8 {
    abi::<60, W>().text(this).boundary(null_mut(), false, false)
}

pub(in crate::misc) unsafe extern "win64" fn end60<const W: usize>(this: *mut u8) -> *mut u8 {
    abi::<60, W>().text(this).boundary(null_mut(), true, false)
}

pub(in crate::misc) unsafe extern "win64" fn begin<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
) -> *mut u8 {
    abi::<V, W>().text(this).boundary(ret, false, false)
}

pub(in crate::misc) unsafe extern "win64" fn end<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
) -> *mut u8 {
    abi::<V, W>().text(this).boundary(ret, true, false)
}

pub(in crate::misc) unsafe extern "win64" fn rbegin<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
) -> *mut u8 {
    abi::<V, W>().text(this).boundary(ret, true, true)
}

pub(in crate::misc) unsafe extern "win64" fn rend<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
) -> *mut u8 {
    abi::<V, W>().text(this).boundary(ret, false, true)
}

pub(in crate::misc) unsafe extern "win64" fn append<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this).append(Piece::Copy(a.iter_range(first, last)))
}

pub(in crate::misc) unsafe extern "win64" fn erase60<const W: usize>(
    this: *mut u8,
    at: *const u8,
) -> *mut u8 {
    abi::<60, W>().text(this).erase_iters(null_mut(), at, None)
}

pub(in crate::misc) unsafe extern "win64" fn erase_range60<const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
) -> *mut u8 {
    abi::<60, W>()
        .text(this)
        .erase_iters(null_mut(), first, Some(last))
}

pub(in crate::misc) unsafe extern "win64" fn erase<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
    at: *const u8,
) -> *mut u8 {
    abi::<V, W>().text(this).erase_iters(ret, at, None)
}

pub(in crate::misc) unsafe extern "win64" fn erase_range<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
    first: *const u8,
    last: *const u8,
) -> *mut u8 {
    abi::<V, W>().text(this).erase_iters(ret, first, Some(last))
}

pub(in crate::misc) unsafe extern "win64" fn insert_char60(
    this: *mut u8,
    at: *const u8,
    ch: u8,
) -> *mut u8 {
    abi::<60, 1>()
        .text(this)
        .insert_one(null_mut(), at, ch.into())
}

pub(in crate::misc) unsafe extern "win64" fn insert_wide60(
    this: *mut u8,
    at: *const u8,
    ch: u16,
) -> *mut u8 {
    abi::<60, 2>().text(this).insert_one(null_mut(), at, ch)
}

pub(in crate::misc) unsafe extern "win64" fn insert_char<const V: u32>(
    this: *mut u8,
    ret: *mut u8,
    at: *const u8,
    ch: u8,
) -> *mut u8 {
    abi::<V, 1>().text(this).insert_one(ret, at, ch.into())
}

pub(in crate::misc) unsafe extern "win64" fn insert_wide<const V: u32>(
    this: *mut u8,
    ret: *mut u8,
    at: *const u8,
    ch: u16,
) -> *mut u8 {
    abi::<V, 2>().text(this).insert_one(ret, at, ch)
}

pub(in crate::misc) unsafe extern "win64" fn insert_null<const V: u32, const W: usize>(
    this: *mut u8,
    ret: *mut u8,
    at: *const u8,
) -> *mut u8 {
    abi::<V, W>().text(this).insert_one(ret, at, 0)
}

pub(in crate::misc) unsafe extern "win64" fn insert_chars<const V: u32>(
    this: *mut u8,
    at: *const u8,
    count: usize,
    ch: u8,
) {
    let text = abi::<V, 1>().text(this);
    text.splice(text.iter_position(at), 0, Piece::Repeat(ch.into(), count));
}

pub(in crate::misc) unsafe extern "win64" fn insert_wides<const V: u32>(
    this: *mut u8,
    at: *const u8,
    count: usize,
    ch: u16,
) {
    let text = abi::<V, 2>().text(this);
    text.splice(text.iter_position(at), 0, Piece::Repeat(ch, count));
}

pub(in crate::misc) unsafe extern "win64" fn insert_range<const V: u32, const W: usize>(
    this: *mut u8,
    at: *const u8,
    first: *const u8,
    last: *const u8,
) {
    let a = abi::<V, W>();
    let text = a.text(this);
    text.splice(
        text.iter_position(at),
        0,
        Piece::Copy(a.iter_range(first, last)),
    );
}

pub(in crate::misc) unsafe extern "win64" fn insert_ptrs<const V: u32, const W: usize>(
    this: *mut u8,
    at: *const u8,
    first: *const u8,
    last: *const u8,
) {
    let a = abi::<V, W>();
    let text = a.text(this);
    text.splice(text.iter_position(at), 0, Piece::Copy(a.range(first, last)));
}

pub(in crate::misc) unsafe extern "win64" fn replace<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    src: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .replace_iters(first, last, Piece::Copy(a.text(src).view()))
}

pub(in crate::misc) unsafe extern "win64" fn replace_cstr<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    src: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .replace_iters(first, last, Piece::Copy(a.cstr(src)))
}

pub(in crate::misc) unsafe extern "win64" fn replace_units<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    data: *const u8,
    len: usize,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .replace_iters(first, last, Piece::Copy(Span { data, len }))
}

pub(in crate::misc) unsafe extern "win64" fn replace_chars<const V: u32>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    count: usize,
    ch: u8,
) -> *mut u8 {
    abi::<V, 1>()
        .text(this)
        .replace_iters(first, last, Piece::Repeat(ch.into(), count))
}

pub(in crate::misc) unsafe extern "win64" fn replace_wides<const V: u32>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    count: usize,
    ch: u16,
) -> *mut u8 {
    abi::<V, 2>()
        .text(this)
        .replace_iters(first, last, Piece::Repeat(ch, count))
}

pub(in crate::misc) unsafe extern "win64" fn replace_range<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    start: *const u8,
    end: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .replace_iters(first, last, Piece::Copy(a.iter_range(start, end)))
}

pub(in crate::misc) unsafe extern "win64" fn replace_ptrs<const V: u32, const W: usize>(
    this: *mut u8,
    first: *const u8,
    last: *const u8,
    start: *const u8,
    end: *const u8,
) -> *mut u8 {
    let a = abi::<V, W>();
    a.text(this)
        .replace_iters(first, last, Piece::Copy(a.range(start, end)))
}
