// Adapted from Wine 12.0-rc2 dlls/msvcp90/{ios.c,msvcp90.h}
// and dlls/msvcp60/ios.c, dlls/msvcp{60,80,90}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6, VC8 and VC9 basic_stringbuf. The output and input sequences share
//! one allocation. A write through an inherited sputc can advance pptr
//! without touching seekhigh, so consumers must account for both.

use super::{
    legacy::exceptions::throw_bad_alloc,
    locale::Kind,
    read_field,
    rtti::{self, Table},
    streambuf::legacy as sb,
    write_field, BasicStreambuf as Buf,
};
use crate::{ucrt::heap, Ptr};
use std::ptr;

const IN: i32 = 1;
const OUT: i32 = 2;
const ATE: i32 = 4;
const APP: i32 = 8;

const ALLOCATED: i32 = 1;
const NO_WRITE: i32 = 2;
const NO_READ: i32 = 4;
const APPEND: i32 = 8;
const AT_END: i32 = 16;
const EOF: i32 = -1;
const MAX_UNITS: usize = i32::MAX as usize;

type Fpos = [i64; 3];

pub(super) const fn size(version: u32) -> usize {
    // VC6 has two unused fields (pendsave, alsize) surrounding seekhigh.
    match version {
        60 => 136,
        80 | 90 => 128,
        _ => panic!("unknown basic_stringbuf layout"),
    }
}

const fn slots<const V: u32, const N: usize>(wide: bool) -> [Ptr; N] {
    let mut slots = sb::slots::<V, N>(wide);
    slots[0] = Ptr(delete::<V> as *const ());
    if wide {
        slots[1] = Ptr(wide_overflow::<V> as *const ());
        slots[2] = Ptr(wide_pbackfail::<V> as *const ());
        slots[4] = Ptr(wide_underflow::<V> as *const ());
        slots[N - 5] = Ptr(seekoff::<V, true> as *const ());
        slots[N - 4] = Ptr(seekpos::<V, true> as *const ());
    } else {
        slots[1] = Ptr(char_overflow::<V> as *const ());
        slots[2] = Ptr(char_pbackfail::<V> as *const ());
        slots[4] = Ptr(char_underflow::<V> as *const ());
        slots[N - 5] = Ptr(seekoff::<V, false> as *const ());
        slots[N - 4] = Ptr(seekpos::<V, false> as *const ());
    }
    slots
}

macro_rules! table {
    ($name:ident,$data:ident,$version:literal,$count:literal,$wide:expr,$ty:literal) => {
        static $name: Table<$count, 2> = Table::new(
            &raw const $name,
            [
                concat!(
                    ".?AV?$basic_stringbuf@",
                    $ty,
                    "U?$char_traits@",
                    $ty,
                    "@std@@V?$allocator@",
                    $ty,
                    "@2@@std@@"
                )
                .as_bytes(),
                concat!(
                    ".?AV?$basic_streambuf@",
                    $ty,
                    "U?$char_traits@",
                    $ty,
                    "@std@@@std@@"
                )
                .as_bytes(),
            ],
            slots::<$version, $count>($wide),
        );
        pub(in crate::misc) const $data: *const Ptr = $name.slots.as_ptr();
    };
}
table!(C60, CHAR60, 60, 13, false, "D");
table!(S60, SHORT60, 60, 13, true, "G");
table!(C80, CHAR80, 80, 14, false, "D");
table!(W80, WIDE80, 80, 14, true, "_W");
table!(S80, SHORT80, 80, 14, true, "G");
table!(C90, CHAR90, 90, 14, false, "D");
table!(W90, WIDE90, 90, 14, true, "_W");
table!(S90, SHORT90, 90, 14, true, "G");

pub(super) fn register_static_vtables() {
    for slots in [
        &C60.slots[..],
        &S60.slots,
        &C80.slots,
        &W80.slots,
        &S80.slots,
        &C90.slots,
        &W90.slots,
        &S90.slots,
    ] {
        rtti::register_slots(slots);
    }
}

fn vtable(version: u32, kind: Kind) -> *const Ptr {
    match (version, kind) {
        (60, Kind::Char) => CHAR60,
        (60, _) => SHORT60,
        (80, Kind::Char) => CHAR80,
        (80, Kind::Wide) => WIDE80,
        (80, Kind::Short) => SHORT80,
        (90, Kind::Char) => CHAR90,
        (90, Kind::Wide) => WIDE90,
        (90, Kind::Short) => SHORT90,
        _ => ptr::null(),
    }
}

pub(in crate::misc) unsafe extern "win64" fn mode(_this: *mut u8, mode: i32) -> i32 {
    let mut state = 0;
    if mode & IN == 0 {
        state |= NO_READ;
    }
    if mode & OUT == 0 {
        state |= NO_WRITE;
    }
    if mode & ATE != 0 {
        state |= AT_END;
    }
    if mode & APP != 0 {
        state |= APPEND;
    }
    state
}

#[derive(Clone, Copy)]
struct Buffer<const V: u32, const WIDE: bool>(*mut u8);
impl<const V: u32, const WIDE: bool> Buffer<V, WIDE> {
    const WIDTH: usize = if WIDE { 2 } else { 1 };
    const STATE: usize = if V == 60 { 124 } else { 120 };
    const HIGH: usize = 112;

    unsafe fn state(self) -> i32 {
        read_field(self.0, Self::STATE)
    }
    unsafe fn set_state(self, state: i32) {
        write_field(self.0, Self::STATE, state);
    }
    unsafe fn high(self) -> *mut u8 {
        read_field(self.0, Self::HIGH)
    }
    unsafe fn set_high(self, end: *mut u8) {
        write_field(self.0, Self::HIGH, end);
    }
    // Base and current cells hold plain pointers for both widths. The
    // end pointers additionally depend on the number of character units.
    unsafe fn base(self) -> *mut u8 {
        sb::char_eback::<V>(self.0.cast())
    }
    unsafe fn get(self) -> *mut u8 {
        sb::char_gptr::<V>(self.0.cast())
    }
    unsafe fn put(self) -> *mut u8 {
        sb::char_pptr::<V>(self.0.cast())
    }
    unsafe fn get_end(self) -> *mut u8 {
        if WIDE {
            sb::wide_egptr::<V>(self.0.cast()).cast()
        } else {
            sb::char_egptr::<V>(self.0.cast())
        }
    }
    unsafe fn put_end(self) -> *mut u8 {
        if WIDE {
            sb::wide_epptr::<V>(self.0.cast()).cast()
        } else {
            sb::char_epptr::<V>(self.0.cast())
        }
    }
    unsafe fn set_get(self, first: *mut u8, cur: *mut u8, end: *mut u8) {
        if WIDE {
            sb::wide_setg::<V>(self.0.cast(), first.cast(), cur.cast(), end.cast())
        } else {
            sb::char_setg::<V>(self.0.cast(), first, cur, end)
        }
    }
    unsafe fn set_put(self, first: *mut u8, cur: *mut u8, end: *mut u8) {
        if WIDE {
            sb::wide_setp_next::<V>(self.0.cast(), first.cast(), cur.cast(), end.cast())
        } else {
            sb::char_setp_next::<V>(self.0.cast(), first, cur, end)
        }
    }
    unsafe fn load(p: *const u8) -> i32 {
        if WIDE {
            p.cast::<u16>().read_unaligned() as i32
        } else {
            p.read_unaligned() as i32
        }
    }
    unsafe fn store(p: *mut u8, value: i32) -> i32 {
        if WIDE {
            p.cast::<u16>().write_unaligned(value as u16);
            value as u16 as i32
        } else {
            p.write_unaligned(value as u8);
            value as u8 as i32
        }
    }
    fn distance(first: *mut u8, end: *mut u8) -> Option<usize> {
        let bytes = (end as usize).checked_sub(first as usize)?;
        if bytes % Self::WIDTH != 0 || bytes / Self::WIDTH > MAX_UNITS {
            return None;
        }
        Some(bytes / Self::WIDTH)
    }
    unsafe fn allocate(n: usize) -> *mut u8 {
        // Counts in basic_streambuf use signed 32-bit cells even on Win64.
        if n > MAX_UNITS {
            return ptr::null_mut();
        }
        heap::malloc(n * Self::WIDTH).cast()
    }

    unsafe fn reset(self, src: *const u8, n: usize, state: i32, replace: bool) -> bool {
        // Make a copy before releasing the old sequence. This also supports
        // str(s) when an input view points into the current allocation.
        let first = if n != 0 && !src.is_null() {
            let p = Self::allocate(n);
            if p.is_null() {
                return false;
            }
            ptr::copy_nonoverlapping(src, p, n * Self::WIDTH);
            p
        } else {
            ptr::null_mut()
        };
        if replace {
            tidy::<V>(self.0);
        } else {
            sb::init_empty::<V>(self.0.cast());
        }
        self.set_state(state & !ALLOCATED);
        self.set_high(ptr::null_mut());
        if first.is_null() {
            return true;
        }
        let end = first.add(n * Self::WIDTH);
        self.set_state(state | ALLOCATED);
        self.set_high(end);
        if state & NO_READ == 0 {
            self.set_get(first, first, end);
        } else {
            self.set_get(first, ptr::null_mut(), first);
        }
        if state & NO_WRITE == 0 {
            self.set_put(first, if state & AT_END != 0 { end } else { first }, end);
        }
        true
    }

    unsafe fn from_string(self, src: *const u8, state: i32, replace: bool) -> bool {
        let Some(old) = sb::old(V) else {
            return false;
        };
        self.reset(
            old.unit_ptr(src, Self::WIDTH),
            old.string_len(src),
            state,
            replace,
        )
    }

    unsafe fn to_string(self, out: *mut u8) -> *mut u8 {
        let Some(old) = sb::old(V) else {
            return ptr::null_mut();
        };
        let state = self.state();
        let (first, end) = if state & NO_WRITE == 0 && !self.put().is_null() {
            let first = sb::char_pbase::<V>(self.0.cast());
            (first, self.put().max(self.high()))
        } else if state & NO_READ == 0 && !self.get().is_null() {
            (self.base(), self.get_end())
        } else {
            (ptr::null_mut(), ptr::null_mut())
        };
        let Some(len) = Self::distance(first, end) else {
            return ptr::null_mut();
        };
        let ret = if WIDE {
            old.write_units(out, first.cast::<u16>(), len)
        } else {
            old.string_write(out, first, len)
        };
        if ret.is_null() && !out.is_null() {
            throw_bad_alloc(V);
        }
        ret
    }

    unsafe fn grow(self) -> bool {
        let old = self.base();
        let get = self.get();
        let put = self.put();
        let initialized = self.high().max(put);
        let Some(old_size) = Self::distance(old, self.put_end()) else {
            return false;
        };
        let Some(saved) = Self::distance(old, initialized) else {
            return false;
        };
        let Some(write) = Self::distance(old, put) else {
            return false;
        };
        let read = if get.is_null() {
            0
        } else {
            let Some(pos) = Self::distance(old, get) else {
                return false;
            };
            pos
        };
        if saved > old_size || read > saved || write > saved || old_size == MAX_UNITS {
            return false;
        }
        let capacity = old_size | 15;
        let capacity = (capacity + capacity / 2).min(MAX_UNITS);
        let next = Self::allocate(capacity);
        if next.is_null() {
            throw_bad_alloc(V);
        }
        if saved != 0 {
            ptr::copy_nonoverlapping(old, next, saved * Self::WIDTH);
        }
        let state = self.state();
        self.set_high(next.add(saved * Self::WIDTH));
        self.set_put(
            next,
            next.add(write * Self::WIDTH),
            next.add(capacity * Self::WIDTH),
        );
        if state & NO_READ == 0 {
            self.set_get(
                next,
                next.add(read * Self::WIDTH),
                next.add((write + 1).max(saved) * Self::WIDTH),
            );
        } else {
            self.set_get(next, ptr::null_mut(), next);
        }
        if state & ALLOCATED != 0 && !old.is_null() {
            heap::free(old.cast());
        }
        self.set_state(state | ALLOCATED);
        true
    }

    unsafe fn overflow(self, value: i32) -> i32 {
        if value == EOF {
            return 0;
        }
        if self.0.is_null() || self.state() & NO_WRITE != 0 {
            return EOF;
        }
        if self.state() & APPEND != 0 && self.put() < self.high() {
            // Re-read pptr after seeking. A prior put position may have
            // been below the high-water mark while seekhigh equals epptr.
            self.set_put(self.base(), self.high(), self.put_end());
        }
        if (self.put().is_null() || self.put() >= self.put_end()) && !self.grow() {
            return EOF;
        }
        let p = if WIDE {
            sb::wide_pninc::<V>(self.0.cast()).cast()
        } else {
            sb::char_pninc::<V>(self.0.cast())
        };
        if p.is_null() {
            return EOF;
        }
        Self::store(p, value)
    }

    unsafe fn pbackfail(self, ch: i32) -> i32 {
        if self.0.is_null() {
            return EOF;
        }
        let cur = self.get();
        if cur.is_null() || self.base().is_null() || cur <= self.base() {
            return EOF;
        }
        let prev = cur.wrapping_sub(Self::WIDTH);
        if ch != EOF {
            if self.state() & NO_WRITE != 0 {
                if Self::load(prev) != ch {
                    return EOF;
                }
            } else {
                Self::store(prev, ch);
            }
        }
        if WIDE {
            sb::wide_gbump::<V>(self.0.cast(), -1);
        } else {
            sb::char_gbump::<V>(self.0.cast(), -1);
        }
        if ch == EOF {
            0
        } else {
            ch
        }
    }

    unsafe fn underflow(self) -> i32 {
        if self.0.is_null() || self.state() & NO_READ != 0 {
            return EOF;
        }
        let cur = self.get();
        if cur.is_null() {
            return EOF;
        }
        let high = self.high().max(self.put());
        self.set_high(high);
        if high > self.get_end() {
            self.set_get(self.base(), cur, high);
        }
        if cur < high {
            Self::load(cur)
        } else {
            EOF
        }
    }

    unsafe fn seek(self, off: i64, way: i32, mode: i32) -> Option<i64> {
        if self.0.is_null() {
            return None;
        }
        let first = self.base();
        let put = self.put();
        let get = self.get();
        let high = self.high().max(put);
        self.set_high(high);
        let end = Self::distance(first, high)? as i64;
        let read = mode & IN != 0 && !get.is_null();
        let write = mode & OUT != 0 && !put.is_null();
        if !read && !write {
            return None;
        }
        let origin = match way {
            0 => 0,
            1 if read && mode & OUT == 0 => Self::distance(first, get)? as i64,
            1 if !read && write => Self::distance(first, put)? as i64,
            2 => end,
            _ => return None,
        };
        let position = origin.checked_add(off)?;
        if position < 0 || position > end {
            return None;
        }
        let next = first.wrapping_add(position as usize * Self::WIDTH);
        if read {
            self.set_get(first, next, high);
        }
        if write {
            self.set_put(first, next, self.put_end());
        }
        Some(position)
    }

    unsafe fn copy_locale_from(self, src: Self) {
        if let Some(old) = sb::old(V) {
            let dst_loc = sb::locale_ptr(V, self.0.cast());
            let src_loc = sb::locale_ptr(V, src.0.cast());
            if !dst_loc.is_null() && !src_loc.is_null() {
                old.locale_assign(dst_loc, src_loc);
            }
        }
    }

    // Deep-copy owned heap storage and relocate get/put/seekhigh pointers so
    // the copy never aliases or double-frees src's buffer. Allocates before
    // tidying self so assignment leaves self intact on OOM.
    unsafe fn copy_from(self, src: Self, replace: bool) -> bool {
        let state = src.state();
        if state & ALLOCATED == 0 {
            if replace {
                tidy::<V>(self.0);
            } else {
                sb::init_empty::<V>(self.0.cast());
            }
            sb::assign::<V>(self.0.cast(), src.0.cast());
            self.set_high(src.high());
            self.set_state(state & !ALLOCATED);
            return true;
        }
        let gbase = src.base();
        let pbase = sb::char_pbase::<V>(src.0.cast());
        let first = if !gbase.is_null() { gbase } else { pbase };
        if first.is_null() {
            if replace {
                tidy::<V>(self.0);
            } else {
                sb::init_empty::<V>(self.0.cast());
            }
            self.copy_locale_from(src);
            self.set_high(ptr::null_mut());
            self.set_state(state & !ALLOCATED);
            return true;
        }
        let gcur = src.get();
        let gend = src.get_end();
        let pcur = src.put();
        let pend = src.put_end();
        let shigh = src.high().max(pcur);
        let rel = |p: *mut u8| -> Option<Option<usize>> {
            if p.is_null() {
                Some(None)
            } else {
                Self::distance(first, p).map(Some)
            }
        };
        let valid_bases =
            (gbase.is_null() || gbase == first) && (pbase.is_null() || pbase == first);
        let offsets = if valid_bases {
            (|| {
                Some((
                    rel(gcur)?,
                    rel(gend)?,
                    rel(pcur)?,
                    rel(pend)?,
                    rel(shigh)?,
                ))
            })()
        } else {
            None
        };
        let Some((g_cur_off, g_end_off, p_cur_off, p_end_off, high_off)) = offsets else {
            if replace {
                tidy::<V>(self.0);
            } else {
                sb::init_empty::<V>(self.0.cast());
            }
            self.copy_locale_from(src);
            self.set_high(ptr::null_mut());
            self.set_state(state & !ALLOCATED);
            return true;
        };
        let cap = [g_end_off, p_end_off, high_off, g_cur_off, p_cur_off]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(0);
        if cap == 0 {
            if replace {
                tidy::<V>(self.0);
            } else {
                sb::init_empty::<V>(self.0.cast());
            }
            self.copy_locale_from(src);
            self.set_high(ptr::null_mut());
            self.set_state(state & !ALLOCATED);
            return true;
        }
        let copy_units = [g_end_off, high_off, g_cur_off, p_cur_off]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(0)
            .min(cap);
        let next = Self::allocate(cap);
        if next.is_null() {
            return false;
        }
        if copy_units != 0 {
            ptr::copy_nonoverlapping(first, next, copy_units * Self::WIDTH);
        }
        if cap > copy_units {
            ptr::write_bytes(
                next.add(copy_units * Self::WIDTH),
                0,
                (cap - copy_units) * Self::WIDTH,
            );
        }
        if replace {
            tidy::<V>(self.0);
        } else {
            sb::init_empty::<V>(self.0.cast());
        }
        self.copy_locale_from(src);
        let map = |o: Option<usize>| o.map_or(ptr::null_mut(), |n| next.add(n * Self::WIDTH));
        self.set_high(map(high_off));
        if !gbase.is_null() {
            let end = g_end_off.map_or(next, |n| next.add(n * Self::WIDTH));
            self.set_get(next, map(g_cur_off), end);
        }
        if !pbase.is_null() {
            let end = p_end_off.map_or(next, |n| next.add(n * Self::WIDTH));
            self.set_put(next, map(p_cur_off), end);
        }
        self.set_state(state | ALLOCATED);
        true
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_overflow<const V: u32>(
    this: *mut u8,
    value: i32,
) -> i32 {
    Buffer::<V, false>(this).overflow(value)
}
pub(in crate::misc) unsafe extern "win64" fn wide_overflow<const V: u32>(
    this: *mut u8,
    value: u16,
) -> u16 {
    Buffer::<V, true>(this).overflow(if value == u16::MAX { EOF } else { value as i32 }) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_pbackfail<const V: u32>(
    this: *mut u8,
    ch: i32,
) -> i32 {
    Buffer::<V, false>(this).pbackfail(ch)
}
pub(in crate::misc) unsafe extern "win64" fn wide_pbackfail<const V: u32>(
    this: *mut u8,
    ch: u16,
) -> u16 {
    Buffer::<V, true>(this).pbackfail(if ch == u16::MAX { EOF } else { ch as i32 }) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_underflow<const V: u32>(this: *mut u8) -> i32 {
    Buffer::<V, false>(this).underflow()
}
pub(in crate::misc) unsafe extern "win64" fn wide_underflow<const V: u32>(this: *mut u8) -> u16 {
    Buffer::<V, true>(this).underflow() as u16
}

// Win64 has a hidden return pointer in RDX. The by-value position in R8
// has four trailing bytes of padding with the old 32-bit mbstate_t.
pub(in crate::misc) unsafe extern "win64" fn seekoff<const V: u32, const WIDE: bool>(
    this: *mut u8,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    if !out.is_null() {
        let pos = Buffer::<V, WIDE>(this).seek(off, way, mode).unwrap_or(-1);
        out.write_unaligned([pos, 0, 0]);
    }
    out
}
pub(in crate::misc) unsafe extern "win64" fn seekpos<const V: u32, const WIDE: bool>(
    this: *mut u8,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    let mut result = -1;
    if !pos.is_null() {
        let off = pos.cast::<i64>().read_unaligned();
        let base = pos.cast::<i64>().add(1).read_unaligned();
        // The canonical failed fpos is returned without seeking or
        // synchronizing the high-water mark. The last four bytes are padding.
        let state = pos.cast::<i32>().add(4).read_unaligned();
        if (off, base, state) != (-1, 0, 0) {
            if let Some(at) = off.checked_add(base) {
                result = Buffer::<V, WIDE>(this).seek(at, 0, mode).unwrap_or(-1);
            }
        }
    }
    out.write_unaligned([result, 0, 0]);
    out
}

pub(in crate::misc) unsafe extern "win64" fn tidy<const V: u32>(this: *mut u8) {
    if this.is_null() {
        return;
    }
    // Width does not affect the base pointer or the tail fields.
    let buf = Buffer::<V, false>(this);
    let state = buf.state();
    if state & ALLOCATED != 0 {
        let first = buf.base();
        buf.set_high(ptr::null_mut());
        buf.set_state(state & !ALLOCATED);
        if !first.is_null() {
            heap::free(first.cast());
        }
    }
    sb::init_empty::<V>(this.cast());
}

pub(in crate::misc) unsafe extern "win64" fn char_dtor<const V: u32>(this: *mut u8) {
    if !this.is_null() {
        tidy::<V>(this);
        sb::dtor::<V>(this.cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn wide_dtor<const V: u32>(this: *mut u8) {
    char_dtor::<V>(this)
}

unsafe extern "win64" fn delete<const V: u32>(this: *mut u8, flags: u32) -> *mut u8 {
    if V == 60 {
        rtti::deleting_dtor(this.cast::<[u8; size(60)]>(), flags, |obj| {
            char_dtor::<V>(obj.cast())
        })
        .cast()
    } else {
        rtti::deleting_dtor(this.cast::<[u8; size(80)]>(), flags, |obj| {
            char_dtor::<V>(obj.cast())
        })
        .cast()
    }
}

pub(super) unsafe fn construct<const V: u32>(
    this: *mut u8,
    kind: Kind,
    src: *const u8,
    openmode: i32,
) -> *mut u8 {
    let base: *mut Buf = match kind {
        Kind::Char => sb::char_ctor::<V>(this.cast()),
        Kind::Wide => sb::wide_ctor::<V>(this.cast()).cast(),
        Kind::Short => sb::short_ctor::<V>(this.cast()).cast(),
    };
    if base.is_null() {
        return ptr::null_mut();
    }
    write_field(this, 0, vtable(V, kind));
    let state = mode(this, openmode);
    let ok = if kind == Kind::Char {
        Buffer::<V, false>(this).from_string(src, state, false)
    } else {
        Buffer::<V, true>(this).from_string(src, state, false)
    };
    if !ok {
        sb::dtor::<V>(base);
        throw_bad_alloc(V);
    }
    this
}
macro_rules! constructors {
    ($kind:ident,$mode:ident,$str:ident,$default:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $mode<const V: u32>(
            this: *mut u8,
            openmode: i32,
        ) -> *mut u8 {
            construct::<V>(this, Kind::$kind, ptr::null(), openmode)
        }
        pub(in crate::misc) unsafe extern "win64" fn $str<const V: u32>(
            this: *mut u8,
            src: *const u8,
            openmode: i32,
        ) -> *mut u8 {
            construct::<V>(this, Kind::$kind, src, openmode)
        }
        pub(in crate::misc) unsafe extern "win64" fn $default<const V: u32>(
            this: *mut u8,
        ) -> *mut u8 {
            $mode::<V>(this, IN | OUT)
        }
    };
}
constructors!(Char, char_ctor, char_ctor_str, char_default);
constructors!(Wide, wide_ctor, wide_ctor_str, wide_default);
constructors!(Short, short_ctor, short_ctor_str, short_default);

pub(super) unsafe fn copy60_inner<const WIDE: bool>(this: *mut u8, rhs: *const u8) -> bool {
    if this.is_null() || rhs.is_null() {
        return false;
    }
    let kind = if WIDE { Kind::Short } else { Kind::Char };
    let base: *mut Buf = if WIDE {
        sb::short_ctor::<60>(this.cast()).cast()
    } else {
        sb::char_ctor::<60>(this.cast())
    };
    if base.is_null() {
        return false;
    }
    write_field(this, 0, vtable(60, kind));
    write_field(this, 104, ptr::null_mut::<u8>());
    write_field(this, 120, read_field::<_, i32>(rhs, 120));
    if !Buffer::<60, WIDE>(this).copy_from(Buffer::<60, WIDE>(rhs.cast_mut()), false) {
        sb::dtor::<60>(base);
        return false;
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn copy60<const WIDE: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    if this.is_null() || rhs.is_null() {
        return ptr::null_mut();
    }
    if ptr::eq(this, rhs) {
        return this;
    }
    if !copy60_inner::<WIDE>(this, rhs) {
        throw_bad_alloc(60);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const WIDE: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    if this.is_null() {
        return ptr::null_mut();
    }
    if rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    if !Buffer::<60, WIDE>(this).copy_from(Buffer::<60, WIDE>(rhs.cast_mut()), true) {
        throw_bad_alloc(60);
    }
    write_field(this, 104, ptr::null_mut::<u8>());
    write_field(this, 120, read_field::<_, i32>(rhs, 120));
    this
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32, const WIDE: bool>(
    this: *mut u8,
    first: *const u8,
    count: usize,
    state: i32,
) {
    if !this.is_null() && !Buffer::<V, WIDE>(this).reset(first, count, state, false) {
        throw_bad_alloc(V);
    }
}

pub(in crate::misc) unsafe extern "win64" fn str_set<const V: u32, const WIDE: bool>(
    this: *mut u8,
    src: *const u8,
) {
    if this.is_null() || src.is_null() {
        return;
    }
    let buf = Buffer::<V, WIDE>(this);
    if !buf.from_string(src, buf.state(), true) {
        throw_bad_alloc(V);
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_str_get<const V: u32>(
    this: *const u8,
    out: *mut u8,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return ptr::null_mut();
    }
    Buffer::<V, false>(this.cast_mut()).to_string(out)
}
pub(in crate::misc) unsafe extern "win64" fn wide_str_get<const V: u32>(
    this: *const u8,
    out: *mut u8,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return ptr::null_mut();
    }
    Buffer::<V, true>(this.cast_mut()).to_string(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::transmute;

    #[derive(Clone, Copy)]
    struct Class(u32, &'static str);
    impl Class {
        fn resolve(self, method: &str, tail: &str) -> *const () {
            let Self(v, ty) = self;
            let dll = format!("msvcp{v}.dll");
            let name=format!("{method}?$basic_stringbuf@{ty}U?$char_traits@{ty}@std@@V?$allocator@{ty}@2@@std@@{tail}");
            crate::lookup(&dll, &name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
        }
        fn string(self) -> String {
            let ty = self.1;
            format!("?$basic_string@{ty}U?$char_traits@{ty}@std@@V?$allocator@{ty}@2@@")
        }
    }
    fn classes() -> impl Iterator<Item = Class> {
        [60, 80, 90].into_iter().flat_map(|v| {
            ["D", "G", "_W"]
                .into_iter()
                .filter(move |ty| v != 60 || *ty != "_W")
                .map(move |ty| Class(v, ty))
        })
    }

    #[test]
    fn reallocations_preserve_both_cursors_and_the_high_water_mark() {
        unsafe {
            for class @ Class(v, ty) in classes() {
                let ctor: unsafe extern "win64" fn(*mut u8, i32) -> *mut u8 =
                    transmute(class.resolve("??0", "QEAA@H@Z"));
                let get: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 =
                    transmute(class.resolve("?str@", &format!("QEBA?AV{}2@XZ", class.string())));
                let state: unsafe extern "win64" fn(*mut u8, i32) -> i32 = transmute(
                    class.resolve(if v == 60 { "?_Mode@" } else { "?_Getstate@" }, "AEAAHH@Z"),
                );
                let mut memory = [0xa5u8; 138];
                let this = memory.as_mut_ptr().add(1);
                assert_eq!(ctor(this, IN | OUT), this);
                assert_eq!(state(this, OUT | ATE | APP), NO_READ | AT_END | APPEND);
                let table: *const Ptr = read_field(this, 0);
                assert_eq!(table.cast::<()>(), class.resolve("??_7", "6B@"));
                let wide = ty != "D";
                let width = if wide { 2 } else { 1 };
                let mut bytes = [0u8; 165];
                for i in 0..80 {
                    bytes[1 + i * width] = (i * 13) as u8;
                    if wide {
                        bytes[2 + i * width] = 0x83;
                    }
                }
                let first = bytes.as_ptr().add(1);
                let buf = this.cast();
                assert_eq!(sb::sputn(v, buf, first, 8), 8);
                assert_eq!(sb::input(v, buf, wide, true), if wide { 0x8300 } else { 0 });
                assert_eq!(sb::sputn(v, buf, first.add(8 * width), 72), 72);
                assert_eq!(
                    sb::input(v, buf, wide, false),
                    if wide { 0x830d } else { 13 }
                );
                let mut saved = [0xa5u8; 26];
                let pos = saved.as_mut_ptr().add(1).cast::<Fpos>();
                let high: *mut u8 = read_field(this, 112);
                let failed = [-1i64, 0, 0];
                pos.write_unaligned(failed);
                assert_eq!(sb::pubseekpos(v, buf, pos, pos, IN | OUT), pos);
                assert_eq!(pos.read_unaligned(), failed);
                assert_eq!(read_field::<_, *mut u8>(this, 112), high);
                assert_eq!(sb::pubseekpos(v, buf, pos, &[i64::MAX, 1, 0], IN), pos);
                assert_eq!(pos.read_unaligned(), failed);
                assert_eq!(
                    sb::input(v, buf, wide, false),
                    if wide { 0x830d } else { 13 }
                );
                assert_eq!(sb::pubseekoff(v, buf, pos, -3, 2, OUT), pos);
                assert_eq!(pos.read_unaligned(), [77, 0, 0]);
                assert!(sb::write_unit(v, buf.cast(), wide, b'X' as u16));
                let mut dest = [0xa5u8; 42];
                let object = dest.as_mut_ptr().add(1);
                assert_eq!(get(this, object), object);
                let old = sb::old(v).unwrap();
                assert_eq!(old.string_len(object), 80);
                let data = old.unit_ptr(object, width);
                assert_eq!(data.add(77 * width).read_unaligned(), b'X');
                assert_eq!(data.add(79 * width).read_unaligned(), (79 * 13) as u8);
                assert_eq!(data.add(80 * width).read_unaligned(), 0);
                assert_eq!(dest[1 + old.string_size()], 0xa5);
                assert_eq!(sb::pubseekoff(v, buf, pos, 0, 1, IN | OUT), pos);
                assert_eq!(pos.read_unaligned(), [-1, 0, 0]);
                sb::pubseekpos(v, buf, pos, &[2, 75, 0], IN | OUT);
                assert_eq!(pos.read_unaligned(), [77, 0, 0]);
                assert_eq!(sb::input(v, buf, wide, true), b'X' as i32);
                assert_eq!(sb::putback(v, buf, wide, Some(b'Y' as u16)), b'Y' as i32);
                assert_eq!(sb::input(v, buf, wide, true), b'Y' as i32);
                assert_eq!(data.add(77 * width).read_unaligned(), b'X');
                sb::pubseekoff(v, buf, pos, i64::MAX, 2, IN);
                assert_eq!(pos.read_unaligned(), [-1, 0, 0]);
                assert_eq!((saved[0], saved[25]), (0xa5, 0xa5));
                old.destroy_units(object, width);
                let delete: unsafe extern "win64" fn(*mut u8, u32) -> *mut u8 =
                    transmute(table.read_unaligned().0);
                assert_eq!(delete(this, 0), this);
                assert_eq!((memory[0], memory[1 + size(v)]), (0xa5, 0xa5));
                if v == 60 {
                    assert_eq!(memory[105..113], [0xa5; 8]);
                    assert_eq!(memory[121..125], [0xa5; 4]);
                }
            }
        }
    }

    #[test]
    fn input_only_strings_are_copied_and_reject_replacement_putback() {
        unsafe {
            for class @ Class(v, ty) in classes() {
                let ctor: unsafe extern "win64" fn(*mut u8, *const u8, i32) -> *mut u8 =
                    transmute(class.resolve("??0", &format!("QEAA@AEBV{}1@H@Z", class.string())));
                let set: unsafe extern "win64" fn(*mut u8, *const u8) =
                    transmute(class.resolve("?str@", &format!("QEAAXAEBV{}2@@Z", class.string())));
                let dtor: unsafe extern "win64" fn(*mut u8) =
                    transmute(class.resolve("??1", "UEAA@XZ"));
                let mut memory = [0xccu8; 138];
                let mut source = [0xaau8; 42];
                let string = source.as_mut_ptr().add(1);
                let this = memory.as_mut_ptr().add(1);
                let wide = ty != "D";
                let width = if wide { 2 } else { 1 };
                let old = sb::old(v).unwrap();
                let write = |text: &[u8]| {
                    if wide {
                        let units = text.iter().map(|c| u16::from(*c)).collect::<Vec<_>>();
                        old.write_units(string, units.as_ptr(), units.len())
                    } else {
                        old.string_write(string, text.as_ptr(), text.len())
                    }
                };
                assert_eq!(write(b"abc"), string);
                assert_eq!(ctor(this, string, IN), this);
                old.destroy_units(string, width);
                let buf = this.cast();
                assert_eq!(sb::input(v, buf, wide, true), b'a' as i32);
                assert_eq!(sb::putback(v, buf, wide, Some(b'X' as u16)), EOF);
                assert_eq!(sb::input(v, buf, wide, false), b'b' as i32);
                assert!(!sb::write_unit(v, buf.cast(), wide, b'Z' as u16));
                assert_eq!(write(b"$\0"), string);
                set(this, string);
                old.destroy_units(string, width);
                assert_eq!(sb::input(v, buf, wide, true), b'$' as i32);
                assert_eq!(sb::input(v, buf, wide, true), 0);
                assert_eq!(sb::input(v, buf, wide, true), EOF);
                dtor(this);
                assert_eq!(memory[1 + size(v)], 0xcc);
            }
        }
    }

    #[test]
    fn vc6_stringbuf_copy_ctor_and_assign_deep_copy_without_aliasing() {
        unsafe {
            type CopyFn = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
            for (ty, wide) in [("D", false), ("G", true)] {
                let class = Class(60, ty);
                let ctor: unsafe extern "win64" fn(*mut u8, i32) -> *mut u8 =
                    transmute(class.resolve("??0", "QEAA@H@Z"));
                let copy_ctor: CopyFn = transmute(class.resolve("??0", "QEAA@AEBV01@@Z"));
                let copy_assign: CopyFn = transmute(class.resolve("??4", "QEAAAEAV01@AEBV01@@Z"));
                let get: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 =
                    transmute(class.resolve("?str@", &format!("QEBA?AV{}2@XZ", class.string())));
                let dtor: unsafe extern "win64" fn(*mut u8) =
                    transmute(class.resolve("??1", "UEAA@XZ"));
                assert!(copy_ctor(ptr::null_mut(), ptr::null()).is_null());
                assert!(copy_assign(ptr::null_mut(), ptr::null()).is_null());

                let mut raw_a = [0xaau8; 138];
                let mut raw_b = [0xbbu8; 138];
                let mut raw_c = [0xccu8; 138];
                let a = raw_a.as_mut_ptr().add(1);
                let b = raw_b.as_mut_ptr().add(1);
                let c = raw_c.as_mut_ptr().add(1);
                let width = if wide { 2 } else { 1 };
                assert_eq!(ctor(a, IN | OUT), a);
                for &ch in b"hello" {
                    assert!(sb::write_unit(60, a.cast(), wide, u16::from(ch)));
                }
                assert_eq!(sb::input(60, a.cast(), wide, true), b'h' as i32);
                assert_eq!(sb::input(60, a.cast(), wide, true), b'e' as i32);

                assert_eq!(copy_ctor(b, a), b);
                assert_ne!(sb::char_eback::<60>(a.cast()), sb::char_eback::<60>(b.cast()));
                assert_eq!(sb::input(60, b.cast(), wide, true), b'l' as i32);
                assert!(sb::write_unit(60, b.cast(), wide, b'!' as u16));
                // Source read cursor and contents remain unaffected.
                assert_eq!(sb::input(60, a.cast(), wide, false), b'l' as i32);

                assert_eq!(ctor(c, IN | OUT), c);
                assert!(sb::write_unit(60, c.cast(), wide, b'Z' as u16));
                assert_eq!(copy_assign(c, ptr::null()), c);
                assert_eq!(copy_assign(c, c), c);
                assert_eq!(copy_assign(c, b), c);
                assert_ne!(sb::char_eback::<60>(b.cast()), sb::char_eback::<60>(c.cast()));

                // Destroy a and b before reading c to prove zero aliasing/double-free.
                dtor(a);
                dtor(b);
                assert_eq!(sb::input(60, c.cast(), wide, true), b'l' as i32);
                let old = sb::old(60).unwrap();
                let mut out_mem = [0u8; 40];
                let out = out_mem.as_mut_ptr().add(1);
                assert_eq!(get(c, out), out);
                assert_eq!(old.string_len(out), 6);
                let data = old.unit_ptr(out, width);
                assert_eq!(data.read_unaligned(), b'h');
                assert_eq!(data.add(5 * width).read_unaligned(), b'!');
                old.destroy_units(out, width);
                dtor(c);
                assert_eq!((raw_a[0], raw_a[1 + size(60)]), (0xaa, 0xaa));
                assert_eq!((raw_b[0], raw_b[1 + size(60)]), (0xbb, 0xbb));
                assert_eq!((raw_c[0], raw_c[1 + size(60)]), (0xcc, 0xcc));
            }
        }
    }
}
