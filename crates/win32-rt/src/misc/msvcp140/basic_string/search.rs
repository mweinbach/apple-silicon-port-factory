// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp60/string.c and
// dlls/msvcp90/string.c, copyright 2010, 2012 Piotr Caban for CodeWeavers.

//! Comparisons, substring and character-set searches. A counted pattern
//! may include embedded zeroes. npos is a valid reverse starting position.

use super::{abi, invalid, Abi, Span, Text, NPOS};
use std::cmp::Ordering;

impl Abi {
    pub(super) unsafe fn compare(self, left: Span, right: Span) -> i32 {
        self.compare_ordered(left, right, self.width == 2 && self.cow())
    }

    pub(super) unsafe fn compare_ordered(self, left: Span, right: Span, by_unit: bool) -> i32 {
        let common = left.len.min(right.len);
        if by_unit {
            // VC6 compares wchar_t values. Wine's VC8/9 char_traits
            // normalize the result of memcmp across the input bytes.
            for i in 0..common {
                let order = self.load(left.data, i).cmp(&self.load(right.data, i));
                if order != Ordering::Equal {
                    return order as i32;
                }
            }
        } else {
            for i in 0..common * self.width {
                let x = left.data.add(i).read_unaligned();
                let y = right.data.add(i).read_unaligned();
                if x != y {
                    return x.cmp(&y) as i32;
                }
            }
        }
        left.len.cmp(&right.len) as i32
    }
}

impl Text {
    unsafe fn find(
        self,
        needle: Span,
        pos: usize,
        backwards: bool,
        set: bool,
        exclude: bool,
    ) -> usize {
        let a = self.abi;
        let hay = self.view();
        if needle.len > 0 && needle.data.is_null() {
            invalid();
            return NPOS;
        }
        let needed = if set { 1 } else { needle.len };
        if needed > hay.len || needle.len > a.max() {
            return NPOS;
        }
        let last = hay.len - needed;
        let mut index = if backwards { pos.min(last) } else { pos };
        while index <= last {
            let found = if set {
                let unit = a.load(hay.data, index);
                let member = (0..needle.len).any(|i| a.load(needle.data, i) == unit);
                member != exclude
            } else {
                let candidate = Span {
                    data: hay.data.add(index * a.width),
                    len: needle.len,
                };
                a.compare(candidate, needle) == 0
            };
            if found {
                return index;
            }
            if backwards {
                if index == 0 {
                    break;
                }
                index -= 1;
            } else {
                index += 1;
            }
        }
        NPOS
    }
}

pub(in crate::misc) unsafe extern "win64" fn compare<const V: u32, const W: usize>(
    this: *const u8,
    other: *const u8,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).view(), a.text(other).view())
}

pub(in crate::misc) unsafe extern "win64" fn compare_cstr<const V: u32, const W: usize>(
    this: *const u8,
    other: *const u8,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).view(), a.cstr(other))
}

pub(in crate::misc) unsafe extern "win64" fn compare_substr<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
    n: usize,
    other: *const u8,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).sub(pos, n), a.text(other).view())
}

pub(in crate::misc) unsafe extern "win64" fn compare_parts<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
    n: usize,
    other: *const u8,
    off: usize,
    count: usize,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).sub(pos, n), a.text(other).sub(off, count))
}

pub(in crate::misc) unsafe extern "win64" fn compare_substr_cstr<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
    n: usize,
    other: *const u8,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).sub(pos, n), a.cstr(other))
}

pub(in crate::misc) unsafe extern "win64" fn compare_units<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
    n: usize,
    data: *const u8,
    len: usize,
) -> i32 {
    let a = abi::<V, W>();
    a.compare(a.text(this).sub(pos, n), Span { data, len })
}

macro_rules! relation {
    ($name:ident, $op:tt) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<
            const V:u32, const W:usize, const LEFT_CSTR:bool, const RIGHT_CSTR:bool
        >(left:*const u8, right:*const u8) -> u8 {
            let a = abi::<V,W>();
            let lhs = if LEFT_CSTR { a.cstr(left) } else { a.text(left).view() };
            let rhs = if RIGHT_CSTR { a.cstr(right) } else { a.text(right).view() };
            (a.compare(lhs,rhs) $op 0) as u8
        }
    };
}
relation!(equal, ==);
relation!(not_equal, !=);
relation!(less, <);
relation!(greater, >);
relation!(less_equal, <=);
relation!(greater_equal, >=);

pub(in crate::misc) unsafe extern "win64" fn find<
    const V: u32,
    const W: usize,
    const REV: bool,
    const SET: bool,
    const EXCLUDE: bool,
>(
    this: *const u8,
    src: *const u8,
    pos: usize,
) -> usize {
    let a = abi::<V, W>();
    a.text(this)
        .find(a.text(src).view(), pos, REV, SET, EXCLUDE)
}

pub(in crate::misc) unsafe extern "win64" fn find_cstr<
    const V: u32,
    const W: usize,
    const REV: bool,
    const SET: bool,
    const EXCLUDE: bool,
>(
    this: *const u8,
    src: *const u8,
    pos: usize,
) -> usize {
    let a = abi::<V, W>();
    a.text(this).find(a.cstr(src), pos, REV, SET, EXCLUDE)
}

pub(in crate::misc) unsafe extern "win64" fn find_units<
    const V: u32,
    const W: usize,
    const REV: bool,
    const SET: bool,
    const EXCLUDE: bool,
>(
    this: *const u8,
    data: *const u8,
    pos: usize,
    len: usize,
) -> usize {
    abi::<V, W>()
        .text(this)
        .find(Span { data, len }, pos, REV, SET, EXCLUDE)
}

pub(in crate::misc) unsafe extern "win64" fn find_char<
    const V: u32,
    const REV: bool,
    const SET: bool,
    const EXCLUDE: bool,
>(
    this: *const u8,
    ch: u8,
    pos: usize,
) -> usize {
    abi::<V, 1>()
        .text(this)
        .find(Span { data: &ch, len: 1 }, pos, REV, SET, EXCLUDE)
}

pub(in crate::misc) unsafe extern "win64" fn find_wide<
    const V: u32,
    const REV: bool,
    const SET: bool,
    const EXCLUDE: bool,
>(
    this: *const u8,
    ch: u16,
    pos: usize,
) -> usize {
    abi::<V, 2>().text(this).find(
        Span {
            data: (&raw const ch).cast(),
            len: 1,
        },
        pos,
        REV,
        SET,
        EXCLUDE,
    )
}
