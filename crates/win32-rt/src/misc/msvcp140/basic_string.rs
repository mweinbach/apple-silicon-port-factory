// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp60/string.c and
// dlls/msvcp90/{string.c,memory.c}, copyright 2010, 2012 Piotr Caban
// for CodeWeavers.

//! Pre-VC10 basic_string operations. VC6 stores an extra reference count
//! one element before the data. VC8/9 store 16 inline bytes after the
//! allocator and use the capacity to select the representation.
//! All offsets, positions and counts here are in code units.

use super::{
    legacy::exceptions::{throw_bad_alloc, throw_length_error, throw_out_of_range},
    locale::legacy::Old,
    read_field, write_field,
};
use crate::ucrt::heap;
use std::ptr::{self, null, null_mut};

pub(in crate::misc) mod iter;
pub(in crate::misc) mod mutate;
pub(in crate::misc) mod search;
pub(in crate::misc) mod traits;

pub(in crate::misc) static NPOS: usize = usize::MAX;

#[derive(Clone, Copy)]
struct Abi {
    old: Old,
    width: usize,
}

const fn abi<const V: u32, const W: usize>() -> Abi {
    Abi {
        old: match V {
            60 => Old::V60,
            80 => Old::V80,
            90 => Old::V90,
            _ => unreachable!(),
        },
        width: W,
    }
}

unsafe fn invalid() {
    crate::msvcrt::_invalid_parameter(null(), null(), null(), 0, 0);
}

#[derive(Clone, Copy)]
struct Text {
    abi: Abi,
    obj: *mut u8,
}

#[derive(Clone, Copy)]
struct Span {
    data: *const u8,
    len: usize,
}

#[derive(Clone, Copy)]
enum Piece {
    Copy(Span),
    Repeat(u16, usize),
}

impl Piece {
    fn len(self) -> usize {
        match self {
            Self::Copy(s) => s.len,
            Self::Repeat(_, n) => n,
        }
    }
}

impl Abi {
    fn text(self, obj: *const u8) -> Text {
        Text {
            abi: self,
            obj: obj.cast_mut(),
        }
    }

    fn cow(self) -> bool {
        self.old == Old::V60
    }

    fn size_offset(self) -> usize {
        if self.cow() {
            16
        } else {
            24
        }
    }

    fn inline(self) -> usize {
        16 / self.width
    }

    fn max(self) -> usize {
        // allocator<T>::max_size in Wine uses UINT_MAX even for the
        // 64-bit ABI. The trailing zero occupies one additional element.
        u32::MAX as usize / self.width - 1
    }

    // _Grow rounds the request first, then optionally picks 1.5 times
    // the old capacity. The latter result is not rounded a second time.
    fn grown_capacity(self, current: usize, requested: usize) -> usize {
        let rounded = requested | 15;
        let cap = if rounded / 3 < current / 2 {
            current.saturating_add(current / 2)
        } else {
            rounded
        };
        if cap > self.max() {
            requested
        } else {
            cap
        }
    }

    #[cold]
    unsafe fn too_long(self) -> ! {
        throw_length_error(self.old as u32, c"string too long".as_ptr())
    }

    #[cold]
    unsafe fn bad_pos(self) -> ! {
        throw_out_of_range(self.old as u32, c"invalid string position".as_ptr())
    }

    unsafe fn total(self, retained: usize, count: usize) -> usize {
        if retained > self.max() || count > self.max() - retained {
            self.too_long();
        }
        retained + count
    }

    unsafe fn load(self, p: *const u8, index: usize) -> u16 {
        if self.width == 1 {
            p.add(index).read_unaligned().into()
        } else {
            p.cast::<u16>().add(index).read_unaligned()
        }
    }

    unsafe fn store(self, p: *mut u8, index: usize, unit: u16) {
        if self.width == 1 {
            p.add(index).write_unaligned(unit as u8);
        } else {
            p.cast::<u16>().add(index).write_unaligned(unit);
        }
    }

    unsafe fn repeat(self, p: *mut u8, n: usize, unit: u16) {
        if n == 0 {
            return;
        }
        if self.width == 1 || unit == 0 {
            ptr::write_bytes(p, unit as u8, n * self.width);
        } else {
            for i in 0..n {
                self.store(p, i, unit);
            }
        }
    }

    unsafe fn cstr(self, p: *const u8) -> Span {
        if p.is_null() {
            invalid();
            return Span { data: p, len: 0 };
        }
        let mut len = 0;
        while self.load(p, len) != 0 {
            len = self.total(len, 1);
        }
        Span { data: p, len }
    }

    unsafe fn range(self, first: *const u8, last: *const u8) -> Span {
        if first == last {
            return Span {
                data: first,
                len: 0,
            };
        }
        let bytes = (last as usize).wrapping_sub(first as usize);
        if first.is_null() || bytes % self.width != 0 || bytes / self.width > self.max() {
            self.too_long();
        }
        Span {
            data: first,
            len: bytes / self.width,
        }
    }
}

impl Text {
    unsafe fn len(self) -> usize {
        self.abi.old.string_len(self.obj)
    }

    unsafe fn cap(self) -> usize {
        read_field(self.obj, self.abi.size_offset() + 8)
    }

    // Mutable storage is null for an empty VC6 string with no allocation.
    // Read-only access to that string must return the shared sentinel.
    unsafe fn storage(self) -> *mut u8 {
        if self.abi.cow() || self.cap() >= self.abi.inline() {
            read_field(self.obj, 8)
        } else {
            self.obj.add(8)
        }
    }

    unsafe fn view(self) -> Span {
        Span {
            data: self.abi.old.unit_ptr(self.obj, self.abi.width),
            len: self.len(),
        }
    }

    unsafe fn sub(self, off: usize, count: usize) -> Span {
        let s = self.view();
        if off > s.len {
            self.abi.bad_pos();
        }
        Span {
            data: s.data.wrapping_add(off.wrapping_mul(self.abi.width)),
            len: count.min(s.len - off),
        }
    }

    unsafe fn refs(self) -> u16 {
        if self.abi.cow() {
            let p = self.storage();
            if !p.is_null() {
                return self.abi.load(p.sub(self.abi.width), 0);
            }
        }
        0
    }

    unsafe fn shared(self) -> bool {
        !matches!(self.refs(), 0 | 0xff)
    }

    unsafe fn release(self) {
        self.abi.old.destroy_units(self.obj, self.abi.width);
    }

    unsafe fn eos(self, n: usize) {
        if n > self.cap() || n > self.abi.max() {
            self.abi.too_long();
        }
        let p = self.storage();
        if !p.is_null() {
            self.abi.store(p, n, 0);
        }
        write_field(self.obj, self.abi.size_offset(), n);
    }

    unsafe fn tidy(self, built: bool, n: usize) {
        let a = self.abi;
        if a.cow() {
            if built {
                self.release();
            } else {
                ptr::write_bytes(self.obj, 0, a.old.string_size());
            }
            return;
        }
        if n >= a.inline() {
            a.too_long();
        }
        if built && self.cap() >= a.inline() {
            // Save the pointer before overwriting its union with inline data.
            let p = self.storage();
            if n > 0 {
                ptr::copy_nonoverlapping(p, self.obj.add(8), n * a.width);
            }
            heap::free(p.cast());
        }
        write_field(self.obj, 32, a.inline() - 1);
        self.eos(n);
    }

    unsafe fn try_reallocate(self, requested: usize, exact: bool) -> bool {
        let a = self.abi;
        let cap = if !exact && (!a.cow() || (!self.storage().is_null() && self.refs() == 0)) {
            a.grown_capacity(self.cap(), requested)
        } else {
            requested
        };
        self.try_reallocate_with_capacity(requested, cap)
    }

    // Allocate and fully populate replacement storage before releasing
    // the original. A bad_alloc leaves the caller's object untouched.
    unsafe fn try_reallocate_with_capacity(self, requested: usize, mut cap: usize) -> bool {
        let a = self.abi;
        let old = self.storage();
        let overhead = if a.cow() { 2 } else { 1 };
        let alloc = |n| heap::malloc((n + overhead) * a.width).cast::<u8>();
        let mut raw = alloc(cap);
        if raw.is_null() && cap != requested {
            cap = requested;
            raw = alloc(cap);
        }
        if raw.is_null() {
            return false;
        }
        let p = if a.cow() {
            a.store(raw, 0, 0);
            raw.add(a.width)
        } else {
            raw
        };
        let retained = self.len().min(cap);
        if retained != 0 {
            ptr::copy_nonoverlapping(old, p, retained * a.width);
        }
        self.release();
        write_field(self.obj, 8, p);
        write_field(self.obj, a.size_offset() + 8, cap);
        self.eos(retained);
        true
    }

    unsafe fn grow(self, n: usize, trim: bool) -> bool {
        let a = self.abi;
        if n > a.max() {
            a.too_long();
        }
        if n == 0 {
            if trim || self.shared() {
                self.tidy(true, 0);
            } else {
                self.eos(0);
            }
            return false;
        }
        if n > self.cap() || (a.cow() && (trim || self.shared())) {
            if !self.try_reallocate(n, a.cow() && trim) {
                throw_bad_alloc(a.old as u32);
            }
        } else if trim && !a.cow() && n < a.inline() {
            self.tidy(true, n.min(self.len()));
        }
        true
    }

    unsafe fn split(self) {
        if self.shared() {
            self.grow(self.len(), true);
        }
    }

    unsafe fn freeze(self) {
        self.split();
        let p = self.storage();
        if !p.is_null() {
            self.abi.store(p.sub(self.abi.width), 0, 0xff);
        }
    }

    // Replace a range without keeping pointers into a released allocation.
    // For growing self-inserts, move the suffix first, then take the two
    // parts of the source on opposite sides of the old suffix boundary.
    unsafe fn splice(self, pos: usize, erase: usize, piece: Piece) -> *mut u8 {
        if self.obj.is_null() {
            return null_mut();
        }
        let a = self.abi;
        let w = a.width;
        let len = self.len();
        if pos > len {
            a.bad_pos();
        }
        let erase = erase.min(len - pos);
        let n = piece.len();
        let total = a.total(len - erase, n);
        if total == 0 {
            self.grow(0, false);
            return self.obj;
        }
        let mut alias = None;
        if let Piece::Copy(Span { data, len: count }) = piece {
            if count != 0 {
                if data.is_null() {
                    invalid();
                    return null_mut();
                }
                let begin = self.storage();
                let delta = (data as usize).wrapping_sub(begin as usize);
                if !begin.is_null() && delta <= len * w {
                    if delta % w != 0 || count > len + 1 - delta / w {
                        a.bad_pos();
                    }
                    alias = Some(delta / w);
                }
            }
        }
        self.grow(total.max(len), false);
        let p = self.storage();
        let dst = p.add(pos * w);
        let suffix = pos + erase;
        let shift = || {
            ptr::copy(p.add(suffix * w), dst.add(n * w), (len - suffix + 1) * w);
        };
        if n > erase {
            shift();
        }
        match piece {
            Piece::Repeat(unit, _) => a.repeat(dst, n, unit),
            Piece::Copy(s) if n > 0 => {
                if let Some(start) = alias {
                    let head = if n > erase {
                        suffix.saturating_sub(start).min(n)
                    } else {
                        n
                    };
                    ptr::copy(p.add(start * w), dst, head * w);
                    if head < n {
                        let tail = start + head + n - erase;
                        ptr::copy(p.add(tail * w), dst.add(head * w), (n - head) * w);
                    }
                } else {
                    ptr::copy(s.data, dst, n * w);
                }
            }
            Piece::Copy(_) => {}
        }
        if n < erase {
            shift();
        }
        self.eos(total);
        self.obj
    }
}

// A formatted extraction appends one code unit at a time. Keep its
// visible length and capacity current across underflow callbacks. Return
// allocation failure to the sentry for reporting after the buffer unlock.
pub(super) unsafe fn push_input<const V: u32>(dst: *mut u8, wide: bool, unit: u16) -> bool {
    let a = if wide { abi::<V, 2>() } else { abi::<V, 1>() };
    let text = a.text(dst);
    let n = text.len();
    if n >= a.max() {
        return false;
    }
    if (n >= text.cap() || text.shared()) && !text.try_reallocate(n + 1, false) {
        return false;
    }
    a.store(text.storage(), n, unit);
    text.eos(n + 1);
    true
}

pub(in crate::misc) unsafe fn overwrite(
    old: Old,
    dst: *mut u8,
    width: usize,
    p: *const u8,
    n: usize,
) -> *mut u8 {
    Abi { old, width }
        .text(dst)
        .splice(0, usize::MAX, Piece::Copy(Span { data: p, len: n }))
}

pub(in crate::misc) unsafe fn overwrite_fill(
    old: Old,
    dst: *mut u8,
    width: usize,
    unit: u16,
    n: usize,
) -> *mut u8 {
    Abi { old, width }
        .text(dst)
        .splice(0, usize::MAX, Piece::Repeat(unit, n))
}

pub(in crate::misc) unsafe extern "win64" fn nullstr<const W: usize>() -> *const u8 {
    use super::locale::legacy::old::{NULL_CHAR, NULL_WIDE};
    if W == 1 {
        &raw const NULL_CHAR
    } else {
        (&raw const NULL_WIDE).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn refcount<const W: usize>(
    _this: *const u8,
    data: *mut u8,
) -> *mut u8 {
    data.wrapping_sub(W)
}

pub(in crate::misc) unsafe extern "win64" fn split<const W: usize>(this: *mut u8) {
    abi::<60, W>().text(this).split();
}

pub(in crate::misc) unsafe extern "win64" fn freeze<const W: usize>(this: *mut u8) {
    abi::<60, W>().text(this).freeze();
}

pub(in crate::misc) unsafe extern "win64" fn tidy60<const W: usize>(this: *mut u8, built: u8) {
    abi::<60, W>().text(this).tidy(built != 0, 0);
}

pub(in crate::misc) unsafe extern "win64" fn tidy<const V: u32, const W: usize>(
    this: *mut u8,
    built: u8,
    size: usize,
) {
    abi::<V, W>().text(this).tidy(built != 0, size);
}

pub(in crate::misc) unsafe extern "win64" fn grow<const V: u32, const W: usize>(
    this: *mut u8,
    size: usize,
    trim: u8,
) -> u8 {
    abi::<V, W>().text(this).grow(size, trim != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn eos<const V: u32, const W: usize>(
    this: *mut u8,
    n: usize,
) {
    abi::<V, W>().text(this).eos(n);
}

pub(in crate::misc) unsafe extern "win64" fn inside<const V: u32, const W: usize>(
    this: *const u8,
    p: *const u8,
) -> u8 {
    let s = abi::<V, W>().text(this).view();
    ((p as usize).wrapping_sub(s.data as usize) < s.len.saturating_mul(W)) as u8
}

pub(in crate::misc) unsafe extern "win64" fn myptr<const V: u32, const W: usize>(
    this: *const u8,
) -> *const u8 {
    abi::<V, W>().text(this).storage()
}

pub(in crate::misc) unsafe extern "win64" fn max_size<const W: usize>(_: *const u8) -> usize {
    abi::<90, W>().max()
}

pub(in crate::misc) unsafe extern "win64" fn get_allocator(_: *const u8, ret: *mut u8) -> *mut u8 {
    // The default allocator is an empty class with no initialized fields.
    ret
}

pub(in crate::misc) unsafe extern "win64" fn copy60<const W: usize>(this: *mut u8, count: usize) {
    abi::<60, W>().text(this).grow(count, true);
}

pub(in crate::misc) unsafe extern "win64" fn copy_storage<const V: u32, const W: usize>(
    this: *mut u8,
    capacity: usize,
    count: usize,
) {
    let s = abi::<V, W>().text(this);
    if s.grow(capacity, false) {
        s.eos(count);
    }
}

pub(in crate::misc) unsafe extern "win64" fn copy_s<const V: u32, const W: usize>(
    this: *const u8,
    dst: *mut u8,
    capacity: usize,
    n: usize,
    off: usize,
) -> usize {
    let s = abi::<V, W>().text(this).sub(off, n);
    // Wine uses memcpy_s in char_traits::_Copy_s and reports the
    // selected substring length after the invalid-parameter callback.
    crate::ucrt::string::memcpy_s(
        dst.cast(),
        capacity.saturating_mul(W),
        s.data.cast(),
        s.len * W,
    );
    s.len
}

pub(in crate::misc) unsafe extern "win64" fn copy<const V: u32, const W: usize>(
    this: *const u8,
    dst: *mut u8,
    n: usize,
    off: usize,
) -> usize {
    copy_s::<V, W>(this, dst, n, n, off)
}

pub(in crate::misc) unsafe extern "win64" fn at<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
) -> *const u8 {
    let t = abi::<V, W>().text(this);
    if pos >= t.len() {
        t.abi.bad_pos();
    }
    t.storage().wrapping_add(pos.wrapping_mul(W))
}

// VC8/9 pass the single size_t in _Size_type_nosscl by value in RDX.
pub(in crate::misc) unsafe extern "win64" fn unchecked<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
) -> *const u8 {
    abi::<V, W>()
        .text(this)
        .storage()
        .wrapping_add(pos.wrapping_mul(W))
}

pub(in crate::misc) unsafe extern "win64" fn index<const V: u32, const W: usize>(
    this: *const u8,
    pos: usize,
) -> *const u8 {
    let t = abi::<V, W>().text(this);
    if V == 60 {
        if t.storage().is_null() || pos > t.len() {
            return nullstr::<W>();
        }
        t.freeze();
    } else if pos > t.len() {
        invalid();
    }
    unchecked::<V, W>(this, pos)
}

pub(in crate::misc) unsafe extern "win64" fn const_index60<const W: usize>(
    this: *const u8,
    pos: usize,
) -> *const u8 {
    let p = abi::<60, W>().text(this).storage();
    if p.is_null() {
        nullstr::<W>()
    } else {
        p.wrapping_add(pos.wrapping_mul(W))
    }
}

pub(in crate::misc) unsafe extern "win64" fn clear<const V: u32, const W: usize>(this: *mut u8) {
    abi::<V, W>().text(this).grow(0, false);
}

pub(in crate::misc) unsafe extern "win64" fn reserve<const V: u32, const W: usize>(
    this: *mut u8,
    size: usize,
) {
    let s = abi::<V, W>().text(this);
    let n = s.len();
    if n <= size && s.grow(size, V != 60) {
        s.eos(n);
    }
}

pub(in crate::misc) unsafe extern "win64" fn swap<const V: u32>(this: *mut u8, other: *mut u8) {
    if this == other || this.is_null() || other.is_null() {
        return;
    }
    // The VC6 exchange includes its allocator. VC8/9 retain each
    // allocator and exchange only the data union, size and capacity.
    let offset = if V == 60 { 0 } else { 8 };
    let mut temp = std::mem::MaybeUninit::<[u8; 32]>::uninit();
    let p = temp.as_mut_ptr().cast();
    ptr::copy_nonoverlapping(this.add(offset), p, 32);
    ptr::copy(other.add(offset), this.add(offset), 32);
    ptr::copy_nonoverlapping(p, other.add(offset), 32);
}

unsafe fn chassign(a: Abi, this: *mut u8, off: usize, n: usize, unit: u16) {
    let s = a.text(this);
    if off > s.cap() || n > s.cap() - off {
        a.bad_pos();
    }
    a.repeat(s.storage().add(off * a.width), n, unit);
}

pub(in crate::misc) unsafe extern "win64" fn char_assign<const V: u32>(
    this: *mut u8,
    off: usize,
    n: usize,
    ch: u8,
) {
    chassign(abi::<V, 1>(), this, off, n, ch.into());
}

pub(in crate::misc) unsafe extern "win64" fn wide_assign<const V: u32>(
    this: *mut u8,
    off: usize,
    n: usize,
    ch: u16,
) {
    chassign(abi::<V, 2>(), this, off, n, ch);
}

#[cfg(test)]
mod tests;
