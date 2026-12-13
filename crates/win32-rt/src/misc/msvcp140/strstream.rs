// Adapted from Wine 12.0-rc2 dlls/msvcp60/{msvcp.h,ios.c},
// dlls/msvcp90/{msvcp90.h,ios.c} and dlls/msvcp{60,80,90}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Pre-VC10 strstreambuf and VC6's strstream and ostrstream constructors.
//! Guest streambuf cells may be unaligned. A dynamic allocation belongs to
//! the buffer until str() freezes it and transfers ownership to the caller.
//! The caller can give the allocation back by unfreezing before destruction.

use super::{
    istream::{
        self,
        legacy::{
            derived_offset, destroy_derived, finish_derived, initialize_derived, DerivedTables,
        },
    },
    locale::Kind,
    read_field,
    rtti::{self, Table},
    streambuf::legacy as sb,
    write_field, BasicIos, BasicStreambuf as Buf,
};
use crate::{ucrt::heap, Ptr};
use std::{ffi::CStr, mem::size_of, ptr};

const ALLOCATED: i32 = 1;
const CONSTANT: i32 = 2;
const DYNAMIC: i32 = 4;
const FROZEN: i32 = 8;

const IN: i32 = 1;
const OUT: i32 = 2;
const APP: i32 = 8;
const EOF: i32 = -1;
const MIN_SIZE: usize = 32;
// Counts are signed 32-bit integers in all three basic_streambuf layouts.
const LIMIT: usize = i32::MAX as usize;
type Fpos = [i64; 3];

const VC6_SIZE: usize = 152;
const VC8_SIZE: usize = 160;
const _: () = {
    assert!(size_of::<Buf>() == 104);
    assert!(size_of::<BasicIos>() == 96);
};

const fn slots<const V: u32, const N: usize>() -> [Ptr; N] {
    let mut slots = sb::slots::<V, N>(false);
    slots[0] = Ptr(delete::<V> as *const ());
    slots[1] = Ptr(overflow::<V> as *const ());
    slots[2] = Ptr(pbackfail::<V> as *const ());
    slots[4] = Ptr(underflow::<V> as *const ());
    // The VC8 and VC9 base tables include _Xsgetn_s before xsputn.
    slots[N - 5] = Ptr(seekoff::<V> as *const ());
    slots[N - 4] = Ptr(seekpos::<V> as *const ());
    slots
}

const BUFFER_NAMES: [&[u8]; 2] = [
    b".?AVstrstreambuf@std@@",
    b".?AV?$basic_streambuf@DU?$char_traits@D@std@@@std@@",
];
static TABLE60: Table<13, 2> = Table::new(&raw const TABLE60, BUFFER_NAMES, slots::<60, 13>());
pub(in crate::misc) static TABLE80: Table<14, 2> =
    Table::new(&raw const TABLE80, BUFFER_NAMES, slots::<80, 14>());
pub(in crate::misc) static TABLE90: Table<14, 2> =
    Table::new(&raw const TABLE90, BUFFER_NAMES, slots::<90, 14>());

pub(super) fn register_static_vtables() {
    rtti::register_slots(&TABLE60.slots);
    rtti::register_slots(&TABLE80.slots);
    rtti::register_slots(&TABLE90.slots);
    STREAMS.register();
}

fn vtable(version: u32) -> *const Ptr {
    match version {
        60 => TABLE60.slots.as_ptr(),
        80 => TABLE80.slots.as_ptr(),
        90 => TABLE90.slots.as_ptr(),
        _ => unreachable!("invalid strstreambuf ABI"),
    }
}

#[derive(Clone, Copy)]
struct Buffer<const V: u32>(*mut Buf);

impl<const V: u32> Buffer<V> {
    // VC6 embeds a 104-byte basic_streambuf followed by endsave, seekhigh,
    // minsize. VC8/9 insert a mutex and move minsize before both pointers.
    const MINIMUM: usize = if V == 60 { 120 } else { 112 };
    const SAVED: usize = if V == 60 { 104 } else { 120 };
    const HIGH: usize = Self::SAVED + 8;
    const MODE: usize = if V == 60 { 128 } else { 136 };
    const ALLOCATE: usize = Self::MODE + 8;
    const RELEASE: usize = Self::MODE + 16;

    unsafe fn state(self) -> i32 {
        read_field(self.0, Self::MODE)
    }

    unsafe fn set_state(self, mode: i32) {
        write_field(self.0, Self::MODE, mode);
    }

    unsafe fn set_high(self, high: *mut u8) {
        write_field(self.0, Self::HIGH, high);
    }

    unsafe fn update_high(self, put: *mut u8) -> *mut u8 {
        let high = read_field(self.0, Self::HIGH);
        if put > high {
            self.set_high(put);
            put
        } else {
            high
        }
    }

    unsafe fn initialize(self, len: i64, first: *mut u8, put: *mut u8, mode: i32) {
        sb::init_empty::<V>(self.0);
        let minimum = if first.is_null() {
            len.clamp(MIN_SIZE as i64, LIMIT as i64)
        } else {
            MIN_SIZE as i64
        };
        write_field(self.0, Self::MINIMUM, minimum);
        write_field(self.0, Self::SAVED, ptr::null_mut::<u8>());
        write_field(self.0, Self::ALLOCATE, 0usize);
        write_field(self.0, Self::RELEASE, 0usize);
        if first.is_null() {
            self.set_high(ptr::null_mut());
            self.set_state(mode | DYNAMIC);
            return;
        }
        let len = if len == 0 {
            CStr::from_ptr(first.cast()).to_bytes().len().min(LIMIT)
        } else if len < 0 {
            LIMIT
        } else {
            (len as usize).min(LIMIT)
        };
        // A negative count designates an unterminated external sequence.
        // The resulting end address need not be inside an allocated object.
        let end = first.wrapping_add(len);
        self.set_state(mode);
        self.set_high(end);
        if put.is_null() {
            sb::char_setg::<V>(self.0, first, first, end);
        } else if put >= first && put <= end {
            sb::char_setg::<V>(self.0, first, first, put);
            sb::char_setp::<V>(self.0, put, end);
        }
    }

    unsafe fn release(callback: usize, data: *mut u8) {
        if data.is_null() {
            return;
        }
        if callback == 0 {
            heap::free(data.cast());
        } else {
            crate::call_guest8(callback, data as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }

    unsafe fn allocate(self, len: usize) -> *mut u8 {
        let callback: usize = read_field(self.0, Self::ALLOCATE);
        if callback == 0 {
            heap::malloc(len).cast()
        } else {
            crate::call_guest8(callback, len as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
        }
    }

    // Compute and validate offsets before changing any state or calling into
    // the guest. In particular a failed allocator must leave both views live.
    unsafe fn grow(self) -> bool {
        let old = sb::char_eback::<V>(self.0);
        let end = sb::char_epptr::<V>(self.0);
        let Some(capacity) = distance(old, end) else {
            return false;
        };
        let get = sb::char_gptr::<V>(self.0);
        let base = sb::char_pbase::<V>(self.0);
        let put = sb::char_pptr::<V>(self.0);
        let Some(read) = distance(old, get) else {
            return false;
        };
        let Some(start) = distance(old, base) else {
            return false;
        };
        let Some(written) = distance(old, put) else {
            return false;
        };
        if written != capacity || start > written || read > written || capacity == LIMIT {
            return false;
        }
        let minimum: i64 = read_field(self.0, Self::MINIMUM);
        let next = (capacity + capacity / 2)
            .max(minimum.clamp(MIN_SIZE as i64, LIMIT as i64) as usize)
            .min(LIMIT);
        let state = self.state();
        let release = read_field(self.0, Self::RELEASE);
        let data = self.allocate(next);
        let current = sb::char_eback::<V>(self.0);
        if data.is_null() || data == current {
            return false;
        }
        // A guest allocator can call str(), which hands the existing
        // allocation to the guest, or otherwise change the active views.
        // Discard just the fresh block before accessing any saved pointer.
        if self.state() != state
            || current != old
            || sb::char_gptr::<V>(self.0) != get
            || sb::char_pbase::<V>(self.0) != base
            || sb::char_pptr::<V>(self.0) != put
            || sb::char_epptr::<V>(self.0) != end
        {
            Self::release(release, data);
            return false;
        }
        if capacity > 0 {
            ptr::copy_nonoverlapping(old, data, capacity);
        }
        self.set_state(state | ALLOCATED);
        self.set_high(data.add(written));
        sb::char_setg::<V>(self.0, data, data.add(read), data.add(written));
        sb::char_setp_next::<V>(self.0, data.add(start), data.add(written), data.add(next));
        if state & ALLOCATED != 0 {
            Self::release(release, old);
        }
        true
    }
}

fn distance(first: *mut u8, next: *mut u8) -> Option<usize> {
    let n = (next as usize).checked_sub(first as usize)?;
    (n <= LIMIT && (first.is_null() == next.is_null())).then_some(n)
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(
    this: *mut Buf,
    len: i64,
    first: *mut u8,
    put: *mut u8,
    mode: i32,
) {
    if !this.is_null() {
        Buffer::<V>(this).initialize(len, first, put, mode);
    }
}

// The VC6 export uses H (int) for the protected _Init parameter, although
// the public stream constructors and the minsize field use a 64-bit count.
pub(in crate::misc) unsafe extern "win64" fn init60(
    this: *mut Buf,
    len: i32,
    first: *mut u8,
    put: *mut u8,
    mode: i32,
) {
    init::<60>(this, len.into(), first, put, mode);
}

pub(in crate::misc) unsafe extern "win64" fn external_ctor<const V: u32>(
    this: *mut Buf,
    first: *mut u8,
    len: i64,
    put: *mut u8,
) -> *mut Buf {
    if sb::char_ctor::<V>(this).is_null() {
        return ptr::null_mut();
    }
    write_field(this, 0, vtable(V));
    init::<V>(this, len, first, put, 0);
    this
}

pub(in crate::misc) unsafe extern "win64" fn constant_ctor<const V: u32>(
    this: *mut Buf,
    first: *const u8,
    len: i64,
) -> *mut Buf {
    let out = external_ctor::<V>(this, first.cast_mut(), len, ptr::null_mut());
    if !out.is_null() {
        let buf = Buffer::<V>(out);
        buf.set_state(buf.state() | CONSTANT);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn length_ctor<const V: u32>(
    this: *mut Buf,
    len: i64,
) -> *mut Buf {
    external_ctor::<V>(this, ptr::null_mut(), len, ptr::null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor<const V: u32>(this: *mut Buf) {
    length_ctor::<V>(this, 0);
}

pub(in crate::misc) unsafe extern "win64" fn allocator_ctor<const V: u32>(
    this: *mut Buf,
    alloc: usize,
    free: usize,
) -> *mut Buf {
    let out = length_ctor::<V>(this, 0);
    if !out.is_null() {
        write_field(this, Buffer::<V>::ALLOCATE, alloc);
        write_field(this, Buffer::<V>::RELEASE, free);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn tidy<const V: u32>(this: *mut Buf) {
    if this.is_null() {
        return;
    }
    let buf = Buffer::<V>(this);
    let state = buf.state();
    let first = sb::char_eback::<V>(this);
    buf.set_state(state & !(ALLOCATED | FROZEN));
    buf.set_high(ptr::null_mut());
    write_field(this, Buffer::<V>::SAVED, ptr::null_mut::<u8>());
    sb::char_setg::<V>(this, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    sb::char_setp::<V>(this, ptr::null_mut(), ptr::null_mut());
    if state & (ALLOCATED | FROZEN) == ALLOCATED {
        Buffer::<V>::release(read_field(this, Buffer::<V>::RELEASE), first);
    }
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(this: *mut Buf) {
    tidy::<V>(this);
    sb::dtor::<V>(this);
}

unsafe extern "win64" fn delete<const V: u32>(this: *mut Buf, flags: u32) -> *mut Buf {
    if V == 60 {
        rtti::deleting_dtor(this.cast::<[u8; VC6_SIZE]>(), flags, |obj| {
            dtor::<V>(obj.cast())
        })
        .cast()
    } else {
        rtti::deleting_dtor(this.cast::<[u8; VC8_SIZE]>(), flags, |obj| {
            dtor::<V>(obj.cast())
        })
        .cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn freeze<const V: u32>(this: *mut Buf, on: u8) {
    if this.is_null() {
        return;
    }
    let buf = Buffer::<V>(this);
    let state = buf.state();
    if (on != 0) == (state & FROZEN != 0) {
        return;
    }
    let end = if on != 0 {
        buf.set_state(state | FROZEN);
        write_field(this, Buffer::<V>::SAVED, sb::char_epptr::<V>(this));
        // Force the inherited sputc/sputn fast paths through overflow.
        sb::char_eback::<V>(this)
    } else {
        buf.set_state(state & !FROZEN);
        read_field(this, Buffer::<V>::SAVED)
    };
    sb::char_setp_next::<V>(
        this,
        sb::char_pbase::<V>(this),
        sb::char_pptr::<V>(this),
        end,
    );
}

pub(in crate::misc) unsafe extern "win64" fn str_data<const V: u32>(this: *mut Buf) -> *mut u8 {
    freeze::<V>(this, 1);
    // str() hands out the beginning of the sequence, even after reads.
    // A dynamic buffer can then be freed by the caller through its allocator.
    sb::char_eback::<V>(this)
}

pub(in crate::misc) unsafe extern "win64" fn pcount<const V: u32>(this: *const Buf) -> i64 {
    distance(sb::char_pbase::<V>(this), sb::char_pptr::<V>(this)).unwrap_or(0) as i64
}

pub(in crate::misc) unsafe extern "win64" fn overflow<const V: u32>(
    this: *mut Buf,
    ch: i32,
) -> i32 {
    if this.is_null() {
        return EOF;
    }
    if ch == EOF {
        return 0;
    }
    let buf = Buffer::<V>(this);
    let state = buf.state();
    if state & (FROZEN | CONSTANT) != 0 {
        return EOF;
    }
    if sb::pnavail::<V>(this) <= 0 {
        if state & DYNAMIC == 0 || !buf.grow() {
            return EOF;
        }
        // Releasing the old sequence can itself run guest code. In
        // particular the replacement may already be frozen or full.
        if buf.state() & (FROZEN | CONSTANT) != 0 || sb::pnavail::<V>(this) <= 0 {
            return EOF;
        }
    }
    let dest = sb::char_pninc::<V>(this);
    if dest.is_null() {
        return EOF;
    }
    dest.write_unaligned(ch as u8);
    i32::from(ch as u8)
}

pub(in crate::misc) unsafe extern "win64" fn pbackfail<const V: u32>(
    this: *mut Buf,
    ch: i32,
) -> i32 {
    let first = sb::char_eback::<V>(this);
    let get = sb::char_gptr::<V>(this);
    if first.is_null() || get <= first {
        return EOF;
    }
    // The putback position is gptr() - 1. gptr() itself may be one past
    // the end, and an immutable sequence must never be written.
    let previous = get.sub(1);
    if ch != EOF && previous.read_unaligned() != ch as u8 {
        if Buffer::<V>(this).state() & CONSTANT != 0 {
            return EOF;
        }
        previous.write_unaligned(ch as u8);
    }
    sb::char_gbump::<V>(this, -1);
    if ch == EOF {
        0
    } else {
        i32::from(ch as u8)
    }
}

pub(in crate::misc) unsafe extern "win64" fn underflow<const V: u32>(this: *mut Buf) -> i32 {
    let get = sb::char_gptr::<V>(this);
    if get.is_null() {
        return EOF;
    }
    if sb::gnavail::<V>(this) <= 0 {
        // The output area may have advanced via an inherited fast path.
        // Expose bytes actually written, never the unused output capacity.
        let put = sb::char_pptr::<V>(this);
        if put <= get {
            return EOF;
        }
        Buffer::<V>(this).update_high(put);
        sb::char_setg::<V>(this, sb::char_eback::<V>(this), get, put);
    }
    i32::from(get.read_unaligned())
}

unsafe fn reposition<const V: u32>(this: *mut Buf, off: i64, way: i32, mode: i32) -> Option<i64> {
    let first = sb::char_eback::<V>(this);
    if first.is_null() {
        return None;
    }
    let get = sb::char_gptr::<V>(this);
    let put = sb::char_pptr::<V>(this);
    let read = mode & IN != 0 && !get.is_null();
    let write = mode & OUT != 0 && !put.is_null();
    if !read && !write {
        return None;
    }
    let high = Buffer::<V>(this).update_high(put);
    let end = distance(first, high)? as i64;
    let origin = match way {
        0 => 0,
        1 if read && mode & OUT == 0 => distance(first, get)? as i64,
        1 if write && !read => distance(first, put)? as i64,
        2 => end,
        _ => return None,
    };
    let position = origin.checked_add(off)?;
    if !(0..=end).contains(&position) {
        return None;
    }
    // A write seek can move pptr backwards. Keep all previously written
    // bytes readable before changing it. A dual seek moves both pointers
    // to the new position, not the old get position.
    let target = first.wrapping_add(position as usize);
    if !get.is_null() {
        let readable = sb::char_egptr::<V>(this).max(put);
        sb::char_setg::<V>(this, first, if read { target } else { get }, readable);
    }
    if write {
        let start = sb::char_pbase::<V>(this);
        let start = if read || target < start { first } else { start };
        sb::char_setp_next::<V>(this, start, target, sb::char_epptr::<V>(this));
    }
    Some(position)
}

// fpos<int> is 24 bytes. RCX carries this, RDX the result address, and a
// by-value fpos argument arrives indirectly in R8. Return the conventional
// failed position so the consuming istream and ostream set failbit.
unsafe fn result(out: *mut Fpos, position: Option<i64>) -> *mut Fpos {
    out.write_unaligned(position.map_or([-1, 0, 0], |at| [0, at, 0]));
    out
}

pub(in crate::misc) unsafe extern "win64" fn seekoff<const V: u32>(
    this: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    result(out, reposition::<V>(this, off, way, mode))
}

pub(in crate::misc) unsafe extern "win64" fn seekpos<const V: u32>(
    this: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    let at = if pos.is_null() {
        None
    } else {
        // Only these two fields participate in fpos-to-streamoff conversion.
        let offset = pos.cast::<i64>().read_unaligned();
        let base = pos.cast::<i64>().add(1).read_unaligned();
        offset
            .checked_add(base)
            .and_then(|n| reposition::<V>(this, n, 0, mode))
    };
    result(out, at)
}

const INPUT: u8 = 1;
const OUTPUT: u8 = 2;
const DUPLEX: u8 = 3;

const fn ios_offset(class: u8) -> usize {
    derived_offset(class) + VC6_SIZE
}

const fn stream_size(class: u8) -> usize {
    ios_offset(class) + size_of::<BasicIos>()
}

static STREAMS: DerivedTables = DerivedTables::new(
    &raw const STREAMS,
    VC6_SIZE,
    [
        b".?AVistrstream@std@@",
        b".?AVostrstream@std@@",
        b".?AVstrstream@std@@",
    ],
    istream::CHAR_NAMES,
    [
        Ptr(delete_stream::<INPUT, { stream_size(INPUT) }> as *const ()),
        Ptr(delete_stream::<OUTPUT, { stream_size(OUTPUT) }> as *const ()),
        Ptr(delete_stream::<DUPLEX, { stream_size(DUPLEX) }> as *const ()),
    ],
);

unsafe fn append_start(first: *mut u8, len: i64) -> *mut u8 {
    let limit = if len <= 0 {
        LIMIT
    } else {
        (len as usize).min(LIMIT)
    };
    let mut n = 0;
    while n < limit && first.add(n).read_unaligned() != 0 {
        n += 1;
    }
    first.add(n)
}

// VC6 exports only the external-buffer constructors for ostrstream and
// strstream. The fifth argument on the Win64 stack controls construction of
// the virtual base, which can be placed elsewhere by a further derived type.
pub(in crate::misc) unsafe extern "win64" fn stream_ctor<const CLASS: u8>(
    this: *mut u8,
    first: *mut u8,
    len: i64,
    mode: i32,
    most: i32,
) -> *mut u8 {
    let (vb1, vb2) = STREAMS.vbptrs(CLASS);
    let base = initialize_derived(60, this, Kind::Char, CLASS, most, vb1, vb2);
    if base.is_null() {
        return ptr::null_mut();
    }
    let put = if !first.is_null() && mode & APP != 0 {
        append_start(first, len)
    } else {
        first
    };
    let buf = external_ctor::<60>(this.add(derived_offset(CLASS)).cast(), first, len, put);
    if buf.is_null() {
        return ptr::null_mut();
    }
    finish_derived(
        60,
        this,
        base,
        Kind::Char,
        CLASS,
        buf,
        STREAMS.vtable(CLASS),
    );
    this
}

unsafe fn destroy_stream<const CLASS: u8>(this: *mut u8, owns_virtual_base: bool) {
    let base = this.add(ios_offset(CLASS)).cast();
    dtor::<60>(this.add(derived_offset(CLASS)).cast());
    destroy_derived(60, base, CLASS, owns_virtual_base);
}

// The nondeleting destructor is called at the basic_ios displacement, but
// lifetime of that virtual base belongs to the caller's complete object.
pub(in crate::misc) unsafe extern "win64" fn stream_dtor<const CLASS: u8>(base: *mut u8) {
    if !base.is_null() {
        destroy_stream::<CLASS>(base.wrapping_sub(ios_offset(CLASS)), false);
    }
}

unsafe extern "win64" fn delete_stream<const CLASS: u8, const SIZE: usize>(
    base: *mut u8,
    flags: u32,
) -> *mut u8 {
    if base.is_null() {
        return base;
    }
    let this = base.wrapping_sub(ios_offset(CLASS)).cast::<[u8; SIZE]>();
    rtti::deleting_dtor(this, flags, |object| {
        destroy_stream::<CLASS>(object.cast(), true);
    })
    .cast()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::{self as crt, ios::legacy as ios};
    use std::cell::RefCell;
    use std::mem::transmute;

    type Ordinary = unsafe extern "win64" fn(*mut Buf);
    type Character = unsafe extern "win64" fn(*mut Buf, i32) -> i32;
    type Peek = unsafe extern "win64" fn(*mut Buf) -> i32;
    type Freeze = unsafe extern "win64" fn(*mut Buf, u8);
    type Str = unsafe extern "win64" fn(*mut Buf) -> *mut u8;
    type Count = unsafe extern "win64" fn(*const Buf) -> i64;
    type Allocator = unsafe extern "win64" fn(*mut Buf, usize, usize) -> *mut Buf;
    type Delete = unsafe extern "win64" fn(*mut u8, u32) -> *mut u8;

    fn lookup(version: u32, name: &str) -> *const () {
        let dll = format!("msvcp{version}.dll");
        crate::lookup(&dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    unsafe fn check_aliases<const V: u32>() {
        type Constant = unsafe extern "win64" fn(*mut Buf, *const u8, i64) -> *mut Buf;
        type Mutable = unsafe extern "win64" fn(*mut Buf, *mut u8, i64, *mut u8) -> *mut Buf;
        let table = lookup(V, "??_7strstreambuf@std@@6B@");
        let destroy: Ordinary = transmute(lookup(V, "??1strstreambuf@std@@UEAA@XZ"));
        let putback: Character = transmute(lookup(V, "?pbackfail@strstreambuf@std@@MEAAHH@Z"));
        let append: Character = transmute(lookup(V, "?overflow@strstreambuf@std@@MEAAHH@Z"));
        let peek: Peek = transmute(lookup(V, "?underflow@strstreambuf@std@@MEAAHXZ"));
        let count: Count = transmute(lookup(V, "?pcount@strstreambuf@std@@QEBA_JXZ"));
        let data: Str = transmute(lookup(V, "?str@strstreambuf@std@@QEAAPEADXZ"));
        for tag in ["C", "D", "E"] {
            let constant: Constant = transmute(lookup(
                V,
                &format!("??0strstreambuf@std@@QEAA@PEB{tag}_J@Z"),
            ));
            let mutable: Mutable = transmute(lookup(
                V,
                &format!("??0strstreambuf@std@@QEAA@PEA{tag}_J0@Z"),
            ));
            let mut memory = [0xceu8; VC8_SIZE + 2];
            let buf = memory.as_mut_ptr().add(1).cast::<Buf>();
            let input = b"\xfeB\0z";
            assert_eq!(constant(buf, input.as_ptr(), 0), buf);
            assert_eq!(buf.cast::<*const ()>().read_unaligned(), table);
            assert_eq!(peek(buf), 254);
            assert_eq!(sb::char_sbumpc::<V>(buf), 254);
            assert_eq!(putback(buf, 1), EOF);
            assert_eq!(putback(buf, 254), 254);
            assert_eq!(sb::char_sbumpc::<V>(buf), 254);
            assert_eq!(sb::char_sbumpc::<V>(buf), 66);
            assert_eq!(peek(buf), EOF);
            assert_eq!(putback(buf, EOF), 0);
            assert_eq!(count(buf), 0);
            assert_eq!(append(buf, 90), EOF);
            assert_eq!(append(buf, EOF), 0);
            assert_eq!(data(buf).cast_const(), input.as_ptr());
            destroy(buf);
            let mut output = *b"!ab...!";
            let first = output.as_mut_ptr().add(1);
            assert_eq!(mutable(buf, first, 5, first.add(2)), buf);
            assert_eq!(buf.cast::<*const ()>().read_unaligned(), table);
            let mut prefix = [0; 3];
            assert_eq!(sb::sgetn(V, buf, prefix.as_mut_ptr(), 3, 3), 2);
            assert_eq!(&prefix, b"ab\0");
            assert_eq!(peek(buf), EOF);
            assert_eq!(sb::sputn(V, buf, b"cdeF".as_ptr(), 4), 3);
            assert_eq!(count(buf), 3);
            assert_eq!(append(buf, b'!' as i32), EOF);
            assert_eq!(peek(buf), b'c' as i32);
            assert_eq!(sb::sgetn(V, buf, prefix.as_mut_ptr(), 3, 3), 3);
            assert_eq!(&prefix, b"cde");
            // A replacement at EOF must write the last byte, not the guard.
            assert_eq!(putback(buf, 255), 255);
            assert_eq!(peek(buf), 255);
            assert_eq!(data(buf), first);
            destroy(buf);
            assert_eq!(&output, b"!abcd\xff!");
            assert_eq!((memory[0], memory[VC8_SIZE + 1]), (0xce, 0xce));
        }
    }

    #[test]
    fn signed_unsigned_and_plain_sequences_preserve_bounds_and_putback() {
        unsafe {
            check_aliases::<80>();
            check_aliases::<90>();
        }
    }

    #[derive(Default)]
    struct Allocations {
        requested: Vec<usize>,
        released: Vec<usize>,
        reject: bool,
        take_on_alloc: Option<(Str, *mut Buf)>,
        take_on_free: Option<(Str, *mut Buf)>,
        transferred: usize,
    }

    thread_local! {
        static ALLOCS: RefCell<Allocations> = RefCell::new(Allocations::default());
    }

    unsafe extern "win64" fn tracked_alloc(n: usize) -> *mut u8 {
        let (reject, take) = ALLOCS.with(|events| {
            let mut events = events.borrow_mut();
            events.requested.push(n);
            (events.reject, events.take_on_alloc.take())
        });
        if let Some((get, buf)) = take {
            let p = get(buf);
            ALLOCS.with(|events| events.borrow_mut().transferred = p as usize);
        }
        if reject {
            ptr::null_mut()
        } else {
            heap::malloc(n).cast()
        }
    }

    unsafe extern "win64" fn tracked_free(p: *mut u8) {
        let take = ALLOCS.with(|events| {
            let mut events = events.borrow_mut();
            events.released.push(p as usize);
            events.take_on_free.take()
        });
        if let Some((get, buf)) = take {
            let owned = get(buf);
            ALLOCS.with(|events| events.borrow_mut().transferred = owned as usize);
        }
        heap::free(p.cast());
    }

    unsafe fn with_allocator(ctor: Allocator, buf: *mut Buf) {
        let alloc = tracked_alloc as *const () as usize;
        let free = tracked_free as *const () as usize;
        crate::register_native_va(alloc as u64, alloc);
        crate::register_native_va(free as u64, free);
        assert_eq!(ctor(buf, alloc, free), buf);
    }

    const ALLOC_CTOR: &str = "??0strstreambuf@std@@QEAA@P6APEAX_K@ZP6AXPEAX@Z@Z";

    unsafe fn check_growth<const V: u32>() {
        ALLOCS.with(|e| *e.borrow_mut() = Allocations::default());
        let ctor: Allocator = transmute(lookup(V, ALLOC_CTOR));
        let freeze: Freeze = transmute(lookup(V, "?freeze@strstreambuf@std@@QEAAX_N@Z"));
        let count: Count = transmute(lookup(V, "?pcount@strstreambuf@std@@QEBA_JXZ"));
        let data: Str = transmute(lookup(V, "?str@strstreambuf@std@@QEAAPEADXZ"));
        let clean: Ordinary = transmute(lookup(V, "?_Tidy@strstreambuf@std@@IEAAXXZ"));
        let destroy: Ordinary = transmute(lookup(V, "??1strstreambuf@std@@UEAA@XZ"));
        let mut memory = [0xa7u8; VC8_SIZE + 2];
        let buf = memory.as_mut_ptr().add(1).cast();
        with_allocator(ctor, buf);
        assert_eq!(count(buf), 0);
        let input = [0xb5; 32];
        assert_eq!(sb::sputn(V, buf, input.as_ptr(), 32), 32);
        let first = sb::char_eback::<V>(buf);
        assert_eq!(sb::char_sbumpc::<V>(buf), 0xb5);
        ALLOCS.with(|e| e.borrow_mut().reject = true);
        assert_eq!(sb::sputc(V, buf, 61), EOF);
        assert_eq!(count(buf), 32);
        assert_eq!(sb::char_eback::<V>(buf), first);
        assert_eq!(sb::char_gptr::<V>(buf), first.add(1));
        ALLOCS.with(|e| {
            assert!(e.borrow().released.is_empty());
            e.borrow_mut().reject = false;
        });
        assert_eq!(sb::sputc(V, buf, 61), 61);
        let second = data(buf);
        assert_ne!(second, first);
        assert_eq!(sb::char_gptr::<V>(buf), second.add(1));
        assert_eq!(std::slice::from_raw_parts(second, 32), &input);
        assert_eq!(second.add(32).read_unaligned(), 61);
        freeze(buf, 1);
        assert_eq!(sb::sputn(V, buf, input.as_ptr(), 32), 0);
        freeze(buf, 0);
        freeze(buf, 0);
        assert_eq!(sb::pnavail::<V>(buf), 15);
        assert_eq!(sb::sputn(V, buf, input.as_ptr(), 16), 16);
        assert_eq!(count(buf), 49);
        let third = sb::char_eback::<V>(buf);
        clean(buf);
        clean(buf);
        assert_eq!(count(buf), 0);
        assert!(sb::char_eback::<V>(buf).is_null());
        destroy(buf);
        ALLOCS.with(|e| {
            assert_eq!(e.borrow().requested, [32, 48, 48, 72]);
            assert_eq!(
                e.borrow().released,
                [first as usize, second as usize, third as usize]
            );
        });
        // A frozen allocation outlives the stream and belongs to the caller.
        with_allocator(ctor, buf);
        assert_eq!(sb::sputc(V, buf, b'X'), b'X' as i32);
        let owned = data(buf);
        destroy(buf);
        ALLOCS.with(|e| assert_eq!(e.borrow().released.len(), 3));
        assert_eq!(owned.read_unaligned(), b'X');
        tracked_free(owned);
        assert_eq!((memory[0], memory[VC8_SIZE + 1]), (0xa7, 0xa7));
    }

    #[test]
    fn allocator_failure_keeps_positions_and_freeze_transfers_ownership() {
        unsafe {
            check_growth::<80>();
            check_growth::<90>();
        }
    }

    unsafe fn check_seek<const V: u32>() {
        type Init60 = unsafe extern "win64" fn(*mut Buf, i32, *mut u8, *mut u8, i32);
        type Init = unsafe extern "win64" fn(*mut Buf, i64, *mut u8, *mut u8, i32);
        type Length = unsafe extern "win64" fn(*mut Buf, i64) -> *mut Buf;
        type Seek = unsafe extern "win64" fn(*mut Buf, *mut Fpos, i64, i32, i32) -> *mut Fpos;
        type Position =
            unsafe extern "win64" fn(*mut Buf, *mut Fpos, *const Fpos, i32) -> *mut Fpos;
        let clean: Ordinary = transmute(lookup(V, "?_Tidy@strstreambuf@std@@IEAAXXZ"));
        let destroy: Ordinary = transmute(lookup(V, "??1strstreambuf@std@@UEAA@XZ"));
        let peek: Peek = transmute(lookup(V, "?underflow@strstreambuf@std@@MEAAHXZ"));
        let append: Character = transmute(lookup(V, "?overflow@strstreambuf@std@@MEAAHH@Z"));
        let putback: Character = transmute(lookup(V, "?pbackfail@strstreambuf@std@@MEAAHH@Z"));
        let freeze: Freeze = transmute(lookup(V, "?freeze@strstreambuf@std@@QEAAX_N@Z"));
        let dir = if V == 60 {
            "W4seekdir@ios_base@2@"
        } else {
            "H"
        };
        let seek: Seek = transmute(lookup(
            V,
            &format!("?seekoff@strstreambuf@std@@MEAA?AV?$fpos@H@2@_J{dir}H@Z"),
        ));
        let position: Position = transmute(lookup(
            V,
            "?seekpos@strstreambuf@std@@MEAA?AV?$fpos@H@2@V32@H@Z",
        ));
        let mut memory = [0x87u8; VC8_SIZE + 2];
        let buf = memory.as_mut_ptr().add(1).cast::<Buf>();
        let mut external = *b"abc___";
        let first = external.as_mut_ptr();
        if V == 60 {
            assert_eq!(sb::char_ctor::<60>(buf), buf);
            write_field(buf, 0, TABLE60.slots.as_ptr());
            let initialize: Init60 =
                transmute(lookup(V, "?_Init@strstreambuf@std@@IEAAXHPEAD0H@Z"));
            initialize(buf, -1, first, ptr::null_mut(), CONSTANT);
            assert_eq!(sb::gnavail::<60>(buf), i32::MAX as i64);
            clean(buf);
            initialize(buf, 6, first, first.add(3), 0);
            assert_eq!(read_field::<_, i64>(buf, 120), 32);
            assert_eq!(read_field::<_, *mut u8>(buf, 112), first.add(6));
        } else {
            let default: Ordinary = transmute(lookup(V, "??_Fstrstreambuf@std@@QEAAXXZ"));
            let length: Length = transmute(lookup(V, "??0strstreambuf@std@@QEAA@_J@Z"));
            let initialize: Init = transmute(lookup(V, "?_Init@strstreambuf@std@@IEAAX_JPEAD1H@Z"));
            default(buf);
            assert_eq!(read_field::<_, i64>(buf, 112), 32);
            assert_eq!(append(buf, 99), 99);
            assert_eq!(sb::pnavail::<V>(buf), 31);
            destroy(buf);
            assert_eq!(length(buf, 73), buf);
            assert_eq!(append(buf, 123), 123);
            assert_eq!(sb::pnavail::<V>(buf), 72);
            clean(buf);
            // Do not allocate. This distinguishes an i64 count from a
            // silently truncated i32 value in both entry points.
            initialize(buf, 0x1_0000_0001, ptr::null_mut(), ptr::null_mut(), 0);
            assert_eq!(read_field::<_, i64>(buf, 112), LIMIT as i64);
            clean(buf);
            initialize(buf, 6, first, first.add(3), 0);
            assert_eq!(read_field::<_, *mut u8>(buf, 128), first.add(6));
        }
        assert_eq!(peek(buf), 97);
        assert_eq!(putback(buf, 98), EOF);
        assert_eq!(append(buf, 100), 100);
        let mut bytes = [0xbdu8; 51];
        let out = bytes.as_mut_ptr().add(1).cast::<Fpos>();
        let arg = bytes.as_mut_ptr().add(26).cast::<Fpos>();
        assert_eq!(seek(buf, out, -1, 1, OUT), out);
        assert_eq!(out.read_unaligned(), [0, 3, 0]);
        assert_eq!(sb::char_pptr::<V>(buf), first.add(3));
        assert_eq!(sb::char_gptr::<V>(buf), first);
        for (n, way, mode) in [
            (-1, 0, IN),
            (1, 2, OUT),
            (i64::MAX, 1, OUT),
            (0x1_0000_0001, 0, OUT),
            (0, 1, IN | OUT),
            (0, 3, IN),
            (0, 0, 0),
        ] {
            assert_eq!(seek(buf, out, n, way, mode), out);
            assert_eq!(out.read_unaligned(), [-1, 0, 0]);
            assert_eq!(sb::char_pptr::<V>(buf), first.add(3));
            assert_eq!(sb::char_gptr::<V>(buf), first);
        }
        // Legacy fpos<int> has four bytes of tail padding.
        arg.write_unaligned([1, 1, 0x55aa_55aa_0000_0033]);
        assert_eq!(position(buf, out, arg, IN | OUT), out);
        assert_eq!(out.read_unaligned(), [0, 2, 0]);
        assert_eq!(sb::char_gptr::<V>(buf), first.add(2));
        assert_eq!(sb::char_pptr::<V>(buf), first.add(2));
        freeze(buf, 1);
        assert_eq!(sb::sputc(V, buf, b'X'), EOF);
        freeze(buf, 0);
        assert_eq!(sb::sputc(V, buf, b'X'), 88);
        assert_eq!(peek(buf), 88);
        assert_eq!(sb::pubseekoff(V, buf, out, -2, 2, OUT), out);
        assert_eq!(out.read_unaligned(), [0, 4, 0]);
        assert_eq!(sb::sputc(V, buf, b'Y'), 89);
        assert_eq!(&external, b"abXdY_");
        arg.write_unaligned([i64::MAX, 1, 0]);
        assert_eq!(sb::pubseekpos(V, buf, out, arg, IN), out);
        assert_eq!(out.read_unaligned(), [-1, 0, 0]);
        assert_eq!((bytes[0], bytes[25], bytes[50]), (0xbd, 0xbd, 0xbd));
        destroy(buf);
        assert_eq!(memory[0], 0x87);
        let end = if V == 60 { VC6_SIZE } else { VC8_SIZE };
        assert!(memory[end + 1..].iter().all(|&b| b == 0x87));
    }

    #[test]
    fn protected_init_and_position_calls_preserve_count_width_and_both_cursors() {
        unsafe {
            check_seek::<60>();
            check_seek::<80>();
            check_seek::<90>();
        }
    }

    #[test]
    fn vc6_constructors_and_adjusted_destructors_share_a_virtual_ios() {
        type Ctor = unsafe extern "win64" fn(*mut u8, *mut u8, i64, i32, i32) -> *mut u8;
        type Dtor = unsafe extern "win64" fn(*mut u8);
        unsafe {
            for (name, class, offset, buf_off) in [
                ("istrstream", INPUT, 168, 16),
                ("ostrstream", OUTPUT, 160, 8),
                ("strstream", DUPLEX, 176, 24),
            ] {
                let destructor: Dtor = transmute(lookup(60, &format!("??1{name}@std@@UEAA@XZ")));
                let mut memory = [0xaau8; 274];
                let this = memory.as_mut_ptr().add(1);
                let base = this.add(offset).cast::<BasicIos>();
                let buf = this.add(buf_off).cast::<Buf>();
                for deleting in [false, true] {
                    let mut sequence = *b"xyz\0...!";
                    let first = sequence.as_mut_ptr();
                    if class == INPUT {
                        // VC6 inlines the input constructor and imports its destructor.
                        let (vb1, vb2) = STREAMS.vbptrs(INPUT);
                        assert_eq!(
                            initialize_derived(60, this, Kind::Char, INPUT, 1, vb1, vb2),
                            base
                        );
                        assert_eq!(constant_ctor::<60>(buf, first, 3), buf);
                        finish_derived(
                            60,
                            this,
                            base,
                            Kind::Char,
                            INPUT,
                            buf,
                            STREAMS.vtable(INPUT),
                        );
                    } else {
                        let ctor: Ctor =
                            transmute(lookup(60, &format!("??0{name}@std@@QEAA@PEAD_JH@Z")));
                        assert_eq!(ctor(this, first, 7, APP, 1), this);
                        assert_eq!(sb::sputn(60, buf, b"12345".as_ptr(), 5), 4);
                        assert_eq!(&sequence, b"xyz1234!");
                    }
                    assert_eq!(crt::stream_ios(this), base);
                    if class == DUPLEX {
                        assert_eq!(crt::stream_ios(this.add(16)), base);
                    }
                    assert_eq!(crt::ios_rdbuf_get(base), buf);
                    assert_eq!(sb::char_sbumpc::<60>(buf), 120);
                    let table: *const Ptr = read_field(base, 0);
                    assert_eq!(table, STREAMS.vtable(class));
                    if deleting {
                        let f: Delete = transmute(table.read_unaligned().0);
                        assert_eq!(f(base.cast(), 0), this);
                    } else {
                        destructor(base.cast());
                        ios::base_dtor(60, base);
                    }
                    assert_eq!((memory[0], memory[offset + 97]), (0xaa, 0xaa));
                }
            }
        }
    }

    #[test]
    fn array_deleting_destructor_steps_by_complete_buffer_size() {
        unsafe {
            for v in [80, 90] {
                ALLOCS.with(|e| *e.borrow_mut() = Allocations::default());
                let ctor: Allocator = transmute(lookup(v, ALLOC_CTOR));
                let raw = heap::malloc(8 + 2 * VC8_SIZE).cast::<u8>();
                assert!(!raw.is_null());
                raw.cast::<usize>().write_unaligned(2);
                let array = raw.add(8);
                let mut allocations = Vec::new();
                for i in 0..2 {
                    let buf = array.add(i * VC8_SIZE).cast();
                    with_allocator(ctor, buf);
                    assert_eq!(sb::sputc(v, buf, b'Q'), 81);
                    let start = match v {
                        80 => sb::char_eback::<80>(buf),
                        90 => sb::char_eback::<90>(buf),
                        _ => unreachable!(),
                    };
                    allocations.push(start as usize);
                }
                let table: *const Ptr = read_field(array, 0);
                let delete: Delete = transmute(table.read_unaligned().0);
                assert_eq!(delete(array, 3), array);
                allocations.reverse();
                ALLOCS.with(|e| assert_eq!(e.borrow().released, allocations));
            }
        }
    }

    unsafe fn check_reentrant_transfer<const V: u32>() {
        ALLOCS.with(|e| *e.borrow_mut() = Allocations::default());
        let ctor: Allocator = transmute(lookup(V, ALLOC_CTOR));
        let take: Str = transmute(lookup(V, "?str@strstreambuf@std@@QEAAPEADXZ"));
        let thaw: Freeze = transmute(lookup(V, "?freeze@strstreambuf@std@@QEAAX_N@Z"));
        let destroy: Ordinary = transmute(lookup(V, "??1strstreambuf@std@@UEAA@XZ"));
        let mut memory = [0xabu8; VC8_SIZE + 2];
        let buf = memory.as_mut_ptr().add(1).cast();
        with_allocator(ctor, buf);
        let sequence = [0x75u8; 32];
        assert_eq!(sb::sputn(V, buf, sequence.as_ptr(), 32), 32);
        let original = sb::char_eback::<V>(buf);
        // The allocator requests ownership while overflow is obtaining
        // larger storage. Only the unused fresh block may be freed.
        ALLOCS.with(|e| e.borrow_mut().take_on_alloc = Some((take, buf)));
        assert_eq!(sb::sputc(V, buf, b'!'), EOF);
        ALLOCS.with(|e| {
            let e = e.borrow();
            assert_eq!(e.transferred, original as usize);
            assert_eq!(e.released.len(), 1);
            assert_ne!(e.released[0], original as usize);
        });
        assert_eq!(sb::char_eback::<V>(buf), original);
        assert_eq!(sb::char_pptr::<V>(buf), original.add(32));
        assert_eq!(std::slice::from_raw_parts(original, 32), sequence);
        // Retry, this time transferring the newly installed sequence
        // while the deallocation callback releases the old one.
        thaw(buf, 0);
        ALLOCS.with(|e| e.borrow_mut().take_on_free = Some((take, buf)));
        assert_eq!(sb::sputc(V, buf, b'?'), EOF);
        let replacement = sb::char_eback::<V>(buf);
        assert_ne!(replacement, original);
        assert_eq!(sb::char_pptr::<V>(buf), replacement.add(32));
        destroy(buf);
        ALLOCS.with(|e| {
            let e = e.borrow();
            assert_eq!(e.requested, [32, 48, 48]);
            assert_eq!(e.transferred, replacement as usize);
            assert_eq!(e.released.len(), 2);
            assert_eq!(e.released[1], original as usize);
        });
        assert_eq!(std::slice::from_raw_parts(replacement, 32), sequence);
        tracked_free(replacement);
        assert_eq!((memory[0], memory[VC8_SIZE + 1]), (0xab, 0xab));
    }

    #[test]
    fn reentrant_allocator_and_deallocator_can_transfer_ownership() {
        unsafe {
            check_reentrant_transfer::<80>();
            check_reentrant_transfer::<90>();
        }
    }
}
