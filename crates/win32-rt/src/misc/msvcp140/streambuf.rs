// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c and msvcp90.h for
// _MSVCP_VER=140, dlls/msvcp140/msvcp140.spec and dlls/msvcp_win/msvcp_win.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Remaining MSVC x64 basic_streambuf operations. wchar_t and unsigned
//! short use the same 16-bit operations but have distinct RTTI and vptrs.

pub(in crate::misc) mod legacy;

use super::rtti::Table;
use super::{
    ensure_vtables_registered, locale, read_field, write_field, BasicStreambuf as Buf,
    BasicStreambufW as Wide, BASIC_STREAMBUF_VTABLE, BASIC_STREAMBUF_W_VTABLE, WEOF_U16,
};
use crate::Ptr;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;

type Locale = [usize; 2];
type Fpos = [i64; 3]; // streamoff, fpos_t, _Mbstatet

// The six indirect cells are pointers to guest pointers or int counts.
// Operations that move only those cells and the locale can share code.
const _: () = {
    assert!(size_of::<Buf>() == size_of::<Wide>());
    assert!(offset_of!(Buf, vtable) == 0 && offset_of!(Wide, vtable) == 0);
    assert!(offset_of!(Buf, igfirst) == offset_of!(Wide, igfirst));
    assert!(offset_of!(Buf, ipfirst) == offset_of!(Wide, ipfirst));
    assert!(offset_of!(Buf, ignext) == offset_of!(Wide, ignext));
    assert!(offset_of!(Buf, ipnext) == offset_of!(Wide, ipnext));
    assert!(offset_of!(Buf, igcount) == offset_of!(Wide, igcount));
    assert!(offset_of!(Buf, ipcount) == offset_of!(Wide, ipcount));
    assert!(offset_of!(Buf, plocale) == offset_of!(Wide, plocale));
};

static CHAR_TABLE: Table<15, 1> = Table::new(
    &raw const CHAR_TABLE,
    [b".?AV?$basic_streambuf@DU?$char_traits@D@std@@@std@@"],
    BASIC_STREAMBUF_VTABLE,
);
static WCHAR_TABLE: Table<15, 1> = Table::new(
    &raw const WCHAR_TABLE,
    [b".?AV?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@"],
    BASIC_STREAMBUF_W_VTABLE,
);
static SHORT_TABLE: Table<15, 1> = Table::new(
    &raw const SHORT_TABLE,
    [b".?AV?$basic_streambuf@GU?$char_traits@G@std@@@std@@"],
    BASIC_STREAMBUF_W_VTABLE,
);

// Register addresses from the actual published tables. Separate constants
// containing the same function items may materialize in another codegen unit.
pub(super) fn register_static_vtables() {
    legacy::register_static_vtables();
    for table in [&CHAR_TABLE, &WCHAR_TABLE, &SHORT_TABLE] {
        super::rtti::register_slots(&table.slots);
    }
}

pub(in crate::misc) const CHAR_VTABLE: *const Ptr = CHAR_TABLE.slots.as_ptr();
pub(in crate::misc) const WCHAR_VTABLE: *const Ptr = WCHAR_TABLE.slots.as_ptr();
pub(in crate::misc) const SHORT_VTABLE: *const Ptr = SHORT_TABLE.slots.as_ptr();

// Typed aliases for existing base operations, including the _MSVCP_VER
// 140 empty base lock, unlock and imbue hooks. Derived overrides are
// reached through the virtual calls further below.
pub(in crate::misc) const OVERFLOW: unsafe extern "win64" fn(*mut Buf, i32) -> i32 =
    super::streambuf_overflow;
pub(in crate::misc) const COPY_CTOR: unsafe extern "win64" fn(*mut Buf, *const Buf) -> *mut Buf =
    super::streambuf_copy_ctor;
pub(in crate::misc) const COPY_ASSIGN: unsafe extern "win64" fn(*mut Buf, *const Buf) -> *mut Buf =
    super::streambuf_copy_assign;
pub(in crate::misc) const W_DTOR: unsafe extern "win64" fn(*mut Wide) = super::streambuf_w_dtor;
pub(in crate::misc) const W_LOCK: unsafe extern "win64" fn(*mut Wide) = super::streambuf_w_lock;
pub(in crate::misc) const W_UNLOCK: unsafe extern "win64" fn(*mut Wide) = super::streambuf_w_unlock;
pub(in crate::misc) const W_IMBUE: unsafe extern "win64" fn(*mut Wide, *const c_void) =
    super::streambuf_w_imbue;
pub(in crate::misc) const W_OVERFLOW: unsafe extern "win64" fn(*mut Wide, u16) -> u16 =
    super::streambuf_w_overflow;
pub(in crate::misc) const W_PBACKFAIL: unsafe extern "win64" fn(*mut Wide, u16) -> u16 =
    super::streambuf_w_pbackfail;
pub(in crate::misc) const W_UNDERFLOW: unsafe extern "win64" fn(*mut Wide) -> u16 =
    super::streambuf_w_underflow;
pub(in crate::misc) const W_UFLOW: unsafe extern "win64" fn(*mut Wide) -> u16 =
    super::streambuf_w_uflow;
pub(in crate::misc) const W_SHOWMANYC: unsafe extern "win64" fn(*mut Wide) -> i64 =
    super::streambuf_w_showmanyc;
pub(in crate::misc) const W_SYNC: unsafe extern "win64" fn(*mut Wide) -> i32 =
    super::streambuf_w_sync;
pub(in crate::misc) const W_SEEKOFF: unsafe extern "win64" fn(
    *mut Wide,
    *mut Fpos,
    i64,
    i32,
    i32,
) -> *mut Fpos = super::streambuf_w_seekoff;
pub(in crate::misc) const W_SEEKPOS: unsafe extern "win64" fn(
    *mut Wide,
    *mut Fpos,
    *const Fpos,
    i32,
) -> *mut Fpos = super::streambuf_w_seekpos;
pub(in crate::misc) const W_SETBUF: unsafe extern "win64" fn(
    *mut Wide,
    *mut u16,
    i64,
) -> *mut Wide = super::streambuf_w_setbuf;
pub(in crate::misc) const W_SETG: unsafe extern "win64" fn(
    *mut Wide,
    *mut u16,
    *mut u16,
    *mut u16,
) = super::streambuf_w_setg;
pub(in crate::misc) const W_SETP2: unsafe extern "win64" fn(*mut Wide, *mut u16, *mut u16) =
    super::streambuf_w_setp2;
pub(in crate::misc) const W_SETP3: unsafe extern "win64" fn(
    *mut Wide,
    *mut u16,
    *mut u16,
    *mut u16,
) = super::streambuf_w_setp3;
pub(in crate::misc) const W_EBACK: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_eback;
pub(in crate::misc) const W_GPTR: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_gptr;
pub(in crate::misc) const W_EGPTR: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_egptr;
pub(in crate::misc) const W_PBASE: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_pbase;
pub(in crate::misc) const W_PPTR: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_pptr;
pub(in crate::misc) const W_EPPTR: unsafe extern "win64" fn(*const Wide) -> *mut u16 =
    super::streambuf_w_epptr;
pub(in crate::misc) const W_PNINC: unsafe extern "win64" fn(*mut Wide) -> *mut u16 =
    super::streambuf_w_pninc;
pub(in crate::misc) const W_GBUMP: unsafe extern "win64" fn(*mut Wide, i32) =
    super::streambuf_w_gbump;
pub(in crate::misc) const W_SPUTC: unsafe extern "win64" fn(*mut Wide, u16) -> u16 =
    super::streambuf_w_sputc;
pub(in crate::misc) const W_SPUTN: unsafe extern "win64" fn(*mut Wide, *const u16, i64) -> i64 =
    super::streambuf_w_sputn;
pub(in crate::misc) const W_XSGETN: unsafe extern "win64" fn(*mut Wide, *mut u16, i64) -> i64 =
    super::streambuf_w_xsgetn;
pub(in crate::misc) const W_XSPUTN: unsafe extern "win64" fn(*mut Wide, *const u16, i64) -> i64 =
    super::streambuf_w_xsputn;

// _Uninitialized installs only the vptr. The derived class owns the
// remaining initialization, often pointing directly into a FILE.
unsafe fn set_table<T>(this: *mut T, table: *const Ptr) -> *mut T {
    ensure_vtables_registered();
    if !this.is_null() {
        this.cast::<*const Ptr>().write_unaligned(table);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn uninitialized(this: *mut Buf, _tag: i32) -> *mut Buf {
    set_table(this, CHAR_VTABLE)
}

pub(in crate::misc) unsafe extern "win64" fn w_uninitialized(
    this: *mut Wide,
    _tag: i32,
) -> *mut Wide {
    set_table(this, WCHAR_VTABLE)
}

pub(in crate::misc) unsafe extern "win64" fn short_uninitialized(
    this: *mut Wide,
    _tag: i32,
) -> *mut Wide {
    set_table(this, SHORT_VTABLE)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor(this: *mut Wide) -> *mut Wide {
    set_table(super::streambuf_w_ctor(this), SHORT_VTABLE)
}

pub(in crate::misc) unsafe extern "win64" fn w_init(
    this: *mut Wide,
    gf: *mut *mut u16,
    gn: *mut *mut u16,
    gc: *mut i32,
    pf: *mut *mut u16,
    pn: *mut *mut u16,
    pc: *mut i32,
) {
    super::streambuf_init_ptrs(
        this.cast(),
        gf.cast(),
        gn.cast(),
        gc,
        pf.cast(),
        pn.cast(),
        pc,
    )
}

pub(in crate::misc) unsafe extern "win64" fn w_init_empty(this: *mut Wide) {
    super::streambuf_init_empty(this.cast())
}

// The caller can redirect all six cells and may even use the same cells
// for the put and get sequences. Snapshot both before modifying either.
const POINTERS: [usize; 4] = [
    offset_of!(Buf, ipfirst),
    offset_of!(Buf, ipnext),
    offset_of!(Buf, igfirst),
    offset_of!(Buf, ignext),
];
const COUNTS: [usize; 2] = [offset_of!(Buf, ipcount), offset_of!(Buf, igcount)];

struct Sequences {
    pointers: [*mut u8; 4],
    counts: [i32; 2],
}

impl Sequences {
    unsafe fn capture(buf: *const Buf) -> Self {
        Self {
            pointers: POINTERS.map(|field| {
                let cell: *mut *mut u8 = read_field(buf, field);
                if cell.is_null() {
                    ptr::null_mut()
                } else {
                    cell.read_unaligned()
                }
            }),
            counts: COUNTS.map(|field| {
                let cell: *mut i32 = read_field(buf, field);
                if cell.is_null() {
                    0
                } else {
                    cell.read_unaligned()
                }
            }),
        }
    }

    unsafe fn install(self, buf: *mut Buf) {
        for (field, value) in POINTERS.into_iter().zip(self.pointers) {
            let cell: *mut *mut u8 = read_field(buf, field);
            if !cell.is_null() {
                cell.write_unaligned(value);
            }
        }
        for (field, value) in COUNTS.into_iter().zip(self.counts) {
            let cell: *mut i32 = read_field(buf, field);
            if !cell.is_null() {
                cell.write_unaligned(value);
            }
        }
    }
}

unsafe fn stored_locale(this: *const Buf) -> *mut Locale {
    read_field(this, offset_of!(Buf, plocale))
}

// A buffer with no stored locale observes the default until imbued.
unsafe fn writable_locale(this: *mut Buf) -> *mut Locale {
    let mut loc = stored_locale(this);
    if loc.is_null() {
        loc = super::try_streambuf_locale();
        if !loc.is_null() {
            // The new-handler can reenter imbue or assignment on the
            // same buffer. Keep its installed wrapper and release ours.
            let installed = stored_locale(this);
            if !installed.is_null() {
                locale::locale_dtor(loc);
                crate::ucrt::heap::free(loc.cast());
                return installed;
            }
            write_field(this, offset_of!(Buf, plocale), loc);
        }
    }
    loc
}

// Wine declares the copy operations as stubs. Follow the C++ basic_streambuf
// copy contract: copy the six sequence values and locale, retain the target
// vptr and indirection cells, and never share the owned locale allocation.
pub(super) unsafe fn copy_assign(this: *mut Buf, rhs: *const Buf) -> *mut Buf {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        // Finish all fallible work before replacing either sequence.
        let mut value = [0usize; 2];
        if getloc(rhs, &mut value).is_null() {
            crate::ucrt::cxx::throw_bad_alloc();
        }
        let dst = writable_locale(this);
        if dst.is_null() {
            locale::locale_dtor(&mut value);
            crate::ucrt::cxx::throw_bad_alloc();
        }
        Sequences::capture(rhs).install(this);
        locale::locale_assign(dst, &value);
        locale::locale_dtor(&mut value);
    }
    this
}

// A freshly constructed target already owns the default locale. A
// source with no locale storage must not trigger another allocation
// that can fail before the caller has a complete object to destroy.
pub(super) unsafe fn copy_constructed(this: *mut Buf, rhs: *const Buf) -> *mut Buf {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        Sequences::capture(rhs).install(this);
        let src = stored_locale(rhs);
        if !src.is_null() {
            locale::locale_assign(stored_locale(this), src);
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn w_copy_assign(
    this: *mut Wide,
    rhs: *const Wide,
) -> *mut Wide {
    copy_assign(this.cast(), rhs.cast()).cast()
}

pub(in crate::misc) unsafe extern "win64" fn w_copy_ctor(
    this: *mut Wide,
    rhs: *const Wide,
) -> *mut Wide {
    copy_constructed(super::streambuf_w_ctor(this).cast(), rhs.cast()).cast()
}

pub(in crate::misc) unsafe extern "win64" fn short_copy_ctor(
    this: *mut Wide,
    rhs: *const Wide,
) -> *mut Wide {
    copy_constructed(short_ctor(this).cast(), rhs.cast()).cast()
}

pub(in crate::misc) unsafe extern "win64" fn swap(this: *mut Buf, rhs: *mut Buf) {
    if this.is_null() || rhs.is_null() || ptr::eq(this, rhs) {
        return;
    }
    let left = Sequences::capture(this);
    let right = Sequences::capture(rhs);
    let old_locale = stored_locale(this);
    right.install(this);
    left.install(rhs);
    write_field(this, offset_of!(Buf, plocale), stored_locale(rhs));
    write_field(rhs, offset_of!(Buf, plocale), old_locale);
}

pub(in crate::misc) unsafe extern "win64" fn w_swap(this: *mut Wide, rhs: *mut Wide) {
    swap(this.cast(), rhs.cast())
}

// Win64 MSVCP140 slot order (Wine ios.c __ASM_VTABLE, no _Xsgetn_s).
#[repr(usize)]
enum Slot {
    Lock = 1,
    Unlock = 2,
    Overflow = 3,
    Pbackfail = 4,
    Showmanyc = 5,
    Underflow = 6,
    Uflow = 7,
    Xsgetn = 8,
    Xsputn = 9,
    Seekoff = 10,
    Seekpos = 11,
    Setbuf = 12,
    Sync = 13,
    Imbue = 14,
}

unsafe fn invoke(this: *mut Buf, slot: Slot, args: [u64; 4]) -> Option<u64> {
    invoke_slot(this, slot as usize, args)
}

unsafe fn invoke_slot(this: *mut Buf, slot: usize, args: [u64; 4]) -> Option<u64> {
    if this.is_null() {
        return None;
    }
    let table: *const Ptr = read_field(this, offset_of!(Buf, vtable));
    if table.is_null() {
        return None;
    }
    let entry = table.add(slot).read_unaligned().0;
    if entry.is_null() {
        return None;
    }
    Some(crate::call_guest8(
        entry as usize,
        this as u64,
        args[0],
        args[1],
        args[2],
        args[3],
        0,
        0,
        0,
    ))
}

pub(super) unsafe fn lock(this: *mut Buf) {
    invoke(this, Slot::Lock, [0; 4]);
}

pub(super) unsafe fn unlock(this: *mut Buf) {
    invoke(this, Slot::Unlock, [0; 4]);
}

pub(in crate::misc) unsafe extern "win64" fn getloc(
    this: *const Buf,
    out: *mut Locale,
) -> *mut Locale {
    if out.is_null() {
        return out;
    }
    if this.is_null() {
        out.write_unaligned([0; 2]);
        return out;
    }
    let stored = stored_locale(this);
    if stored.is_null() {
        locale::locale_ctor(out)
    } else {
        locale::locale_copy_ctor(out, stored)
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_getloc(
    this: *const Wide,
    out: *mut Locale,
) -> *mut Locale {
    getloc(this.cast(), out)
}

pub(in crate::misc) unsafe extern "win64" fn pubimbue(
    this: *mut Buf,
    out: *mut Locale,
    loc: *const Locale,
) -> *mut Locale {
    if out.is_null() {
        return out;
    }
    if try_pubimbue(this, out, loc).is_null() {
        crate::ucrt::cxx::throw_bad_alloc();
    }
    out
}

// basic_ios::imbue also owns a previous locale. Report allocation
// failure before raising so that it can release that result first.
pub(super) unsafe fn try_pubimbue(
    this: *mut Buf,
    out: *mut Locale,
    loc: *const Locale,
) -> *mut Locale {
    if getloc(this, out).is_null() {
        return ptr::null_mut();
    }
    // The virtual hook observes the old locale. Keep that locale alive in
    // the result and re-read the storage after a potentially reentrant hook.
    if !loc.is_null() && invoke(this, Slot::Imbue, [loc as u64, 0, 0, 0]).is_some() {
        let dst = writable_locale(this);
        if dst.is_null() {
            // A failed call transfers no result to the caller.
            locale::locale_dtor(out);
            return ptr::null_mut();
        }
        locale::locale_assign(dst, loc);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn w_pubimbue(
    this: *mut Wide,
    out: *mut Locale,
    loc: *const Locale,
) -> *mut Locale {
    pubimbue(this.cast(), out, loc)
}

pub(in crate::misc) unsafe extern "win64" fn gnpreinc(this: *mut Buf) -> *mut u8 {
    let old = super::streambuf_gninc(this);
    if old.is_null() {
        old
    } else {
        old.wrapping_add(1)
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_gnavail(this: *const Wide) -> i64 {
    super::streambuf_gnavail(this.cast())
}

pub(in crate::misc) unsafe extern "win64" fn w_pnavail(this: *const Wide) -> i64 {
    super::streambuf_pnavail(this.cast())
}

pub(in crate::misc) unsafe extern "win64" fn w_gndec(this: *mut Wide) -> *mut u16 {
    let old = W_GPTR(this);
    if old.is_null() {
        return old;
    }
    W_GBUMP(this, -1);
    W_GPTR(this)
}

pub(in crate::misc) unsafe extern "win64" fn w_gninc(this: *mut Wide) -> *mut u16 {
    let old = W_GPTR(this);
    if !old.is_null() {
        W_GBUMP(this, 1);
    }
    old
}

pub(in crate::misc) unsafe extern "win64" fn w_gnpreinc(this: *mut Wide) -> *mut u16 {
    w_gninc(this);
    W_GPTR(this)
}

pub(in crate::misc) unsafe extern "win64" fn w_pbump(this: *mut Wide, off: i32) {
    if this.is_null() {
        return;
    }
    let next: *mut *mut u16 = read_field(this, offset_of!(Wide, ipnext));
    let count: *mut i32 = read_field(this, offset_of!(Wide, ipcount));
    if !next.is_null() && !count.is_null() {
        let current = next.read_unaligned();
        count.write_unaligned(count.read_unaligned().wrapping_sub(off));
        if !current.is_null() {
            next.write_unaligned(current.wrapping_offset(off as isize));
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn in_avail(this: *mut Buf) -> i64 {
    let available = super::streambuf_gnavail(this);
    if available != 0 {
        available
    } else {
        invoke(this, Slot::Showmanyc, [0; 4]).unwrap_or(0) as i64
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_in_avail(this: *mut Wide) -> i64 {
    in_avail(this.cast())
}

pub(in crate::misc) unsafe extern "win64" fn w_sbumpc(this: *mut Wide) -> u16 {
    if w_gnavail(this) > 0 {
        w_gninc(this).read_unaligned()
    } else {
        invoke(this.cast(), Slot::Uflow, [0; 4]).unwrap_or(WEOF_U16 as u64) as u16
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_sgetc(this: *mut Wide) -> u16 {
    if w_gnavail(this) > 0 {
        W_GPTR(this).read_unaligned()
    } else {
        invoke(this.cast(), Slot::Underflow, [0; 4]).unwrap_or(WEOF_U16 as u64) as u16
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_snextc(this: *mut Wide) -> u16 {
    if w_gnavail(this) > 1 {
        w_gnpreinc(this).read_unaligned()
    } else if w_sbumpc(this) == WEOF_U16 {
        WEOF_U16
    } else {
        w_sgetc(this)
    }
}

pub(in crate::misc) unsafe extern "win64" fn stossc(this: *mut Buf) {
    if super::streambuf_gnavail(this) > 0 {
        super::streambuf_gninc(this);
    } else {
        invoke(this, Slot::Uflow, [0; 4]);
    }
}

pub(in crate::misc) unsafe extern "win64" fn w_stossc(this: *mut Wide) {
    if w_gnavail(this) > 0 {
        w_gninc(this);
    } else {
        invoke(this.cast(), Slot::Uflow, [0; 4]);
    }
}

// A matching previous character can be put back without modifying the
// character storage. A mismatch, or no putback area, calls pbackfail.
unsafe fn try_putback<T: Copy + Eq + Into<u32>>(
    this: *mut Buf,
    expected: Option<T>,
) -> Option<u32> {
    let first = super::streambuf_eback(this).cast::<T>();
    let next = super::streambuf_gptr(this).cast::<T>();
    if !first.is_null() && (next as usize).saturating_sub(first as usize) >= size_of::<T>() {
        let prior = next.sub(1);
        let value = prior.read_unaligned();
        let count: *mut i32 = read_field(this, offset_of!(Buf, igcount));
        if expected.is_none_or(|c| c == value) && !count.is_null() {
            let pos: *mut *mut T = read_field(this, offset_of!(Buf, ignext));
            count.write_unaligned(count.read_unaligned().wrapping_add(1));
            pos.write_unaligned(prior);
            return Some(value.into());
        }
    }
    None
}

unsafe fn putback<T: Copy + Eq + Into<u32>>(this: *mut Buf, expected: Option<T>, eof: u32) -> u32 {
    if let Some(value) = try_putback(this, expected) {
        return value;
    }
    let ch = expected.map(Into::into).unwrap_or(eof);
    invoke(this, Slot::Pbackfail, [ch as u64, 0, 0, 0]).unwrap_or(eof as u64) as u32
}

pub(in crate::misc) unsafe extern "win64" fn sputbackc(this: *mut Buf, ch: u8) -> i32 {
    putback(this, Some(ch), u32::MAX) as i32
}

pub(in crate::misc) unsafe extern "win64" fn w_sputbackc(this: *mut Wide, ch: u16) -> u16 {
    putback(this.cast(), Some(ch), WEOF_U16 as u32) as u16
}

pub(in crate::misc) unsafe extern "win64" fn sungetc(this: *mut Buf) -> i32 {
    putback::<u8>(this, None, u32::MAX) as i32
}

pub(in crate::misc) unsafe extern "win64" fn w_sungetc(this: *mut Wide) -> u16 {
    putback::<u16>(this.cast(), None, WEOF_U16 as u32) as u16
}

pub(in crate::misc) unsafe extern "win64" fn sgetn(
    this: *mut Buf,
    dst: *mut u8,
    count: i64,
) -> i64 {
    if dst.is_null() && count > 0 {
        return 0;
    }
    invoke(this, Slot::Xsgetn, [dst as u64, count as u64, 0, 0]).unwrap_or(0) as i64
}

pub(in crate::misc) unsafe extern "win64" fn w_sgetn(
    this: *mut Wide,
    dst: *mut u16,
    count: i64,
) -> i64 {
    sgetn(this.cast(), dst.cast(), count)
}

pub(in crate::misc) unsafe extern "win64" fn pubsetbuf(
    this: *mut Buf,
    buf: *mut u8,
    count: i64,
) -> *mut Buf {
    invoke(this, Slot::Setbuf, [buf as u64, count as u64, 0, 0]).unwrap_or(0) as *mut Buf
}

pub(in crate::misc) unsafe extern "win64" fn w_pubsetbuf(
    this: *mut Wide,
    buf: *mut u16,
    count: i64,
) -> *mut Wide {
    pubsetbuf(this.cast(), buf.cast(), count).cast()
}

pub(in crate::misc) unsafe extern "win64" fn pubsync(this: *mut Buf) -> i32 {
    invoke(this, Slot::Sync, [0; 4]).unwrap_or(u64::MAX) as i32
}

pub(in crate::misc) unsafe extern "win64" fn w_pubsync(this: *mut Wide) -> i32 {
    pubsync(this.cast())
}

// Both versions take an indirect member return in RDX. The modern seek
// mode/direction overloads use int, the legacy ones use unsigned int.
pub(in crate::misc) unsafe extern "win64" fn pubseekoff(
    this: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    if !out.is_null()
        && invoke(
            this,
            Slot::Seekoff,
            [
                out as u64,
                off as u64,
                way as u32 as u64,
                mode as u32 as u64,
            ],
        )
        .is_none()
    {
        out.write_unaligned([-1, 0, 0]);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn pubseekoff_old(
    this: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: u32,
    mode: u32,
) -> *mut Fpos {
    pubseekoff(this, out, off, way as i32, mode as i32)
}

pub(in crate::misc) unsafe extern "win64" fn w_pubseekoff(
    this: *mut Wide,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    pubseekoff(this.cast(), out, off, way, mode)
}

pub(in crate::misc) unsafe extern "win64" fn w_pubseekoff_old(
    this: *mut Wide,
    out: *mut Fpos,
    off: i64,
    way: u32,
    mode: u32,
) -> *mut Fpos {
    pubseekoff_old(this.cast(), out, off, way, mode)
}

pub(in crate::misc) unsafe extern "win64" fn pubseekpos(
    this: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    if !pos.is_null() {
        // The Win64 by-value 24-byte fpos argument is passed by address
        // in R8. Supply the virtual call with its own aligned copy.
        #[repr(C, align(16))]
        struct Argument(std::mem::MaybeUninit<Fpos>);
        // A pre-140 fpos<int> can carry four uninitialized padding bytes.
        // Preserve the object representation without reading those bytes
        // as part of an initialized integer.
        let mut copy = Argument(std::mem::MaybeUninit::uninit());
        ptr::copy_nonoverlapping(
            pos.cast::<u8>(),
            copy.0.as_mut_ptr().cast(),
            size_of::<Fpos>(),
        );
        if invoke(
            this,
            Slot::Seekpos,
            [
                out as u64,
                ptr::addr_of_mut!(copy.0) as u64,
                mode as u32 as u64,
                0,
            ],
        )
        .is_some()
        {
            return out;
        }
    }
    out.write_unaligned([-1, 0, 0]);
    out
}

pub(in crate::misc) unsafe extern "win64" fn pubseekpos_old(
    this: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: u32,
) -> *mut Fpos {
    pubseekpos(this, out, pos, mode as i32)
}

pub(in crate::misc) unsafe extern "win64" fn w_pubseekpos(
    this: *mut Wide,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    pubseekpos(this.cast(), out, pos, mode)
}

pub(in crate::misc) unsafe extern "win64" fn w_pubseekpos_old(
    this: *mut Wide,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: u32,
) -> *mut Fpos {
    pubseekpos_old(this.cast(), out, pos, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140 as mp;
    use crate::misc::vcruntime140::__RTtypeid;
    use std::mem::transmute;

    const DLLS: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];

    fn addr(dll: &str, name: &str) -> *const () {
        crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    #[test]
    fn uninitialized_constructors_only_install_their_exported_vptr() {
        unsafe {
            for dll in DLLS {
                for (kind, table, td) in [
                    ("D", CHAR_VTABLE, CHAR_TABLE.descriptor(0)),
                    ("_W", WCHAR_VTABLE, WCHAR_TABLE.descriptor(0)),
                    ("G", SHORT_VTABLE, SHORT_TABLE.descriptor(0)),
                ] {
                    let ty = format!("?$basic_streambuf@{kind}U?$char_traits@{kind}@std@@@std@@");
                    assert_eq!(addr(dll, &format!("??_7{ty}6B@")), table.cast());
                    let ctor = addr(dll, &format!("??0{ty}IEAA@W4_Uninitialized@1@@Z"));
                    let mut storage = [0x5au8; size_of::<Buf>() + 2];
                    let obj = storage.as_mut_ptr().add(1);
                    let ret = if kind == "D" {
                        let f: unsafe extern "win64" fn(*mut Buf, i32) -> *mut Buf =
                            transmute(ctor);
                        f(obj.cast(), 0).cast::<u8>()
                    } else {
                        let f: unsafe extern "win64" fn(*mut Wide, i32) -> *mut Wide =
                            transmute(ctor);
                        f(obj.cast(), 0).cast::<u8>()
                    };
                    assert_eq!(ret, obj);
                    assert_eq!(obj.cast::<*const Ptr>().read_unaligned(), table);
                    assert_eq!(__RTtypeid(obj), td);
                    assert_eq!(storage[0], 0x5a);
                    assert!(storage[1 + size_of::<Ptr>()..].iter().all(|b| *b == 0x5a));
                }
            }
        }
    }

    #[test]
    fn registered_short_stream_uses_unaligned_external_cells_and_code_unit_counts() {
        type Init = unsafe extern "win64" fn(
            *mut Wide,
            *mut *mut u16,
            *mut *mut u16,
            *mut i32,
            *mut *mut u16,
            *mut *mut u16,
            *mut i32,
        );
        unsafe {
            for dll in DLLS {
                let ctor: unsafe extern "win64" fn(*mut Wide) -> *mut Wide = transmute(addr(
                    dll,
                    "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@XZ",
                ));
                let init: Init = transmute(addr(
                    dll,
                    "?_Init@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAPEAG0PEAH001@Z",
                ));
                let read: unsafe extern "win64" fn(*mut Wide, *mut u16, i64) -> i64 =
                    transmute(addr(
                        dll,
                        "?sgetn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEAG_J@Z",
                    ));
                let write: unsafe extern "win64" fn(*mut Wide, *const u16, i64) -> i64 =
                    transmute(addr(
                        dll,
                        "?sputn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEBG_J@Z",
                    ));
                let dtor: unsafe extern "win64" fn(*mut Wide) = transmute(addr(
                    dll,
                    "??1?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAA@XZ",
                ));
                let mut object = [0u64; 14];
                let sb = object.as_mut_ptr().cast::<u8>().add(3).cast::<Wide>();
                assert_eq!(ctor(sb), sb);
                assert_eq!(__RTtypeid(sb.cast()), SHORT_TABLE.descriptor(0));

                let mut redirected = [0u64; 6];
                let base = redirected.as_mut_ptr().cast::<u8>().add(1);
                let gn = base.add(8).cast::<*mut u16>();
                let gc = base.add(16).cast::<i32>();
                let pn = base.add(28).cast::<*mut u16>();
                let pc = base.add(36).cast::<i32>();
                init(sb, base.cast(), gn, gc, base.add(20).cast(), pn, pc);

                let mut words = [0u64; 2];
                let data = words.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                for (i, ch) in [0xfeffu16, 0x1245, 0xd801].into_iter().enumerate() {
                    data.add(i).write_unaligned(ch);
                }
                W_SETG(sb, data, data, data.add(3));
                assert_eq!(w_in_avail(sb), 3);
                assert_eq!(w_sgetc(sb), 0xfeff);
                assert_eq!(w_sbumpc(sb), 0xfeff);
                assert_eq!(w_sputbackc(sb, 0x1234), WEOF_U16);
                assert_eq!(gn.read_unaligned(), data.add(1));
                assert_eq!(w_sputbackc(sb, 0xfeff), 0xfeff);
                assert_eq!(w_sungetc(sb), WEOF_U16);
                assert_eq!(w_snextc(sb), 0x1245);
                assert_eq!(w_gndec(sb), data);
                w_stossc(sb);
                assert_eq!(gc.read_unaligned(), 2);

                let mut target = [u64::MAX; 2];
                let dst = target.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                assert_eq!(read(sb, dst, 4), 2);
                assert_eq!(dst.read_unaligned(), 0x1245);
                assert_eq!(dst.add(1).read_unaligned(), 0xd801);
                assert_eq!(dst.add(2).read_unaligned(), u16::MAX);
                assert_eq!(gc.read_unaligned(), 0);
                assert_eq!(w_sgetc(sb), WEOF_U16);
                assert_eq!(w_sungetc(sb), 0xd801);
                W_SETP2(sb, dst, dst.add(2));
                assert_eq!(write(sb, data, 3), 2);
                assert_eq!(dst.read_unaligned(), 0xfeff);
                assert_eq!(dst.add(1).read_unaligned(), 0x1245);
                assert_eq!(dst.add(2).read_unaligned(), u16::MAX);
                w_pbump(sb, -1);
                assert_eq!(pn.read_unaligned(), dst.add(1));
                assert_eq!(pc.read_unaligned(), 1);
                assert_eq!(w_pnavail(sb), 1);
                w_init_empty(sb);
                assert!(W_GPTR(sb).is_null() && W_PPTR(sb).is_null());
                assert_eq!(gn.read_unaligned(), data.add(2));
                assert_eq!(pn.read_unaligned(), dst.add(1));
                dtor(sb);
            }
        }
    }

    #[test]
    fn narrow_putback_preserves_unsigned_bytes_and_the_failure_boundary() {
        unsafe {
            for dll in DLLS {
                let put: unsafe extern "win64" fn(*mut Buf, u8) -> i32 = transmute(addr(
                    dll,
                    "?sputbackc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z",
                ));
                let unget: unsafe extern "win64" fn(*mut Buf) -> i32 = transmute(addr(
                    dll,
                    "?sungetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ",
                ));
                let mut storage = [0u64; 14];
                let sb = storage.as_mut_ptr().cast::<u8>().add(5).cast::<Buf>();
                mp::streambuf_ctor(sb);
                let mut source = [0xff, 0x80, b'z'];
                let start = source.as_mut_ptr();
                mp::streambuf_setg(sb, start, start, start.add(3));
                assert_eq!(unget(sb), -1);
                assert_eq!(gnpreinc(sb), start.add(1));
                assert_eq!(put(sb, 0x80), -1);
                assert_eq!(in_avail(sb), 2);
                assert_eq!(put(sb, 0xff), 255);
                stossc(sb);
                assert_eq!(unget(sb), 255);
                let mut dest = [0x5a; 5];
                assert_eq!(sgetn(sb, dest.as_mut_ptr(), -1), 0);
                assert_eq!(sgetn(sb, dest.as_mut_ptr(), 5), 3);
                assert_eq!(dest, [0xff, 0x80, b'z', 0x5a, 0x5a]);
                assert_eq!(in_avail(sb), 0);
                stossc(sb);
                assert_eq!(unget(sb), b'z' as i32);
                assert_eq!(pubsetbuf(sb, ptr::null_mut(), 0), sb);
                assert_eq!(pubsync(sb), 0);
                mp::streambuf_dtor(sb);
            }
        }
    }

    unsafe extern "win64" fn observe_imbue(this: *mut Wide, incoming: *const Locale) {
        let mut current = [0usize; 2];
        w_getloc(this, &mut current);
        let observed = current[1] != incoming.read_unaligned()[1];
        write_field(this, offset_of!(Wide, pcount), i32::from(observed));
        locale::locale_dtor(&mut current);
    }

    #[test]
    fn copying_and_swapping_preserve_indirection_and_balance_locale_ownership() {
        unsafe {
            let mut objects = [[0u64; 14]; 3];
            let [a, b, c] = objects
                .each_mut()
                .map(|v| v.as_mut_ptr().cast::<u8>().add(1).cast::<Wide>());
            let mut table = BASIC_STREAMBUF_W_VTABLE;
            let hook = observe_imbue as *const ();
            crate::register_native_va(hook as u64, hook as usize);
            table[14] = Ptr(hook);
            mp::streambuf_w_ctor(a);
            write_field(a, offset_of!(Wide, vtable), table.as_ptr());
            let mut words = [8u16, 9, 10];
            let start = words.as_mut_ptr();
            W_SETG(a, start, start, start.add(3));

            let imp = mp::locimp_new_bool(0);
            assert!(!imp.is_null());
            let refs = || read_field::<_, u32>(imp, offset_of!(mp::Locimp, refs));
            let mut incoming = [0, imp as usize];
            let mut scratch = [0u64; 3];
            let out = scratch.as_mut_ptr().cast::<u8>().add(1).cast::<Locale>();
            assert_eq!(w_pubimbue(a, out, &incoming), out);
            assert_eq!(read_field::<_, i32>(a, offset_of!(Wide, pcount)), 1);
            assert_ne!(out.read_unaligned()[1], imp as usize);
            locale::locale_dtor(out);
            assert_eq!(refs(), 2);
            assert_eq!(w_getloc(a, out), out);
            assert_eq!(out.read_unaligned()[1], imp as usize);
            assert_eq!(refs(), 3);
            locale::locale_dtor(out);

            w_copy_ctor(b, a);
            assert_ne!(stored_locale(a.cast()), stored_locale(b.cast()));
            assert_eq!(refs(), 3);
            assert_eq!(w_sbumpc(b), 8);
            assert_eq!(w_gnavail(a), 3);
            short_ctor(c);
            let old_loc = stored_locale(c.cast());
            let mut external: *mut u16 = ptr::null_mut();
            let mut current: *mut u16 = ptr::null_mut();
            let mut count = 0;
            w_init(
                c,
                &mut external,
                &mut current,
                &mut count,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            w_swap(b, c);
            assert_eq!(stored_locale(b.cast()), old_loc);
            assert_eq!(current, start.add(1));
            assert_eq!(count, 2);
            assert_eq!(w_gnavail(b), 0);
            w_swap(c, c);
            assert_eq!(w_copy_assign(c, a), c);
            assert_eq!(current, start);
            assert_eq!(count, 3);
            assert_eq!(__RTtypeid(c.cast()), SHORT_TABLE.descriptor(0));
            assert_eq!(refs(), 3);
            W_DTOR(c);
            W_DTOR(b);
            W_DTOR(a);
            assert_eq!(refs(), 1);
            locale::locale_dtor(&mut incoming);
        }
    }

    unsafe extern "win64" fn assign_while_imbuing(this: *mut Buf, _incoming: *const Locale) {
        let source: *mut Buf = read_field(this, offset_of!(Buf, pfirst));
        copy_assign(this, source);
    }

    #[test]
    fn reentrant_imbue_reuses_storage_installed_by_the_hook() {
        unsafe {
            let mut storage = [[0u64; 14]; 3];
            let [target, source, copied] = storage
                .each_mut()
                .map(|v| v.as_mut_ptr().cast::<u8>().add(1).cast::<Buf>());
            uninitialized(target, 0);
            mp::streambuf_init_empty(target);
            assert!(stored_locale(target).is_null());
            assert_eq!(COPY_CTOR(copied, target), copied);
            assert!(!stored_locale(copied).is_null());
            mp::streambuf_dtor(copied);

            mp::streambuf_ctor(source);
            let first = mp::locimp_new_bool(0);
            let second = mp::locimp_new_bool(0);
            assert!(!first.is_null() && !second.is_null());
            let mut intermediate = [0, first as usize];
            let mut incoming = [0, second as usize];
            locale::locale_assign(stored_locale(source), &intermediate);
            let mut table = BASIC_STREAMBUF_VTABLE;
            let hook = assign_while_imbuing as *const ();
            crate::register_native_va(hook as u64, hook as usize);
            table[14] = Ptr(hook);
            write_field(target, offset_of!(Buf, vtable), table.as_ptr());
            write_field(target, offset_of!(Buf, pfirst), source);

            let mut previous = [0usize; 2];
            assert_eq!(
                pubimbue(target, &mut previous, &incoming),
                ptr::addr_of_mut!(previous)
            );
            assert_ne!(previous[1], first as usize);
            assert_ne!(previous[1], second as usize);
            assert_eq!(stored_locale(target).read_unaligned(), incoming);
            assert_ne!(stored_locale(target), stored_locale(source));
            let refs = |imp| read_field::<mp::Locimp, u32>(imp, offset_of!(mp::Locimp, refs));
            assert_eq!((refs(first), refs(second)), (2, 2));
            locale::locale_dtor(&mut previous);
            mp::streambuf_dtor(target);
            mp::streambuf_dtor(source);
            assert_eq!((refs(first), refs(second)), (1, 1));
            locale::locale_dtor(&mut intermediate);
            locale::locale_dtor(&mut incoming);
        }
    }

    unsafe extern "win64" fn on_seekoff(
        _this: *mut Wide,
        out: *mut Fpos,
        off: i64,
        way: i32,
        mode: i32,
    ) -> *mut Fpos {
        out.write_unaligned([off, way.into(), mode.into()]);
        out
    }

    unsafe extern "win64" fn on_seekpos(
        _this: *mut Wide,
        out: *mut Fpos,
        pos: *mut Fpos,
        mode: i32,
    ) -> *mut Fpos {
        let [a, b, c] = pos.read_unaligned();
        pos.write_unaligned([0; 3]);
        out.write_unaligned([a, b + mode as i64, c + (pos as usize % 16) as i64]);
        out
    }

    unsafe extern "win64" fn on_pbackfail(_this: *mut Wide, ch: u16) -> u16 {
        ch.wrapping_add(1)
    }

    unsafe extern "win64" fn on_showmanyc(_this: *mut Wide) -> i64 {
        0x1_0000_0007
    }

    unsafe extern "win64" fn on_underflow(_this: *mut Wide) -> u16 {
        0x2468
    }

    unsafe extern "win64" fn on_uflow(_this: *mut Wide) -> u16 {
        0x1357
    }

    unsafe extern "win64" fn on_sync(_this: *mut Wide) -> i32 {
        -23
    }

    unsafe extern "win64" fn on_setbuf(this: *mut Wide, start: *mut u16, count: i64) -> *mut Wide {
        if !start.is_null() && count == 0x1_0000_0002 {
            this
        } else {
            ptr::null_mut()
        }
    }

    unsafe extern "win64" fn on_xsgetn(_this: *mut Wide, dst: *mut u16, count: i64) -> i64 {
        if count == 0x1_0000_0002 {
            dst.write_unaligned(0xf123);
            1
        } else {
            0
        }
    }

    #[test]
    fn public_calls_use_derived_slots_and_preserve_win64_seeking_arguments() {
        unsafe {
            let mut storage = [0u64; 14];
            let sb = storage.as_mut_ptr().cast::<u8>().add(1).cast::<Wide>();
            mp::streambuf_w_ctor(sb);
            let mut table = [0u64; 16];
            let vt = table.as_mut_ptr().cast::<u8>().add(1).cast::<Ptr>();
            for (slot, entry) in [
                (4, on_pbackfail as *const ()),
                (5, on_showmanyc as *const ()),
                (6, on_underflow as *const ()),
                (7, on_uflow as *const ()),
                (8, on_xsgetn as *const ()),
                (10, on_seekoff as *const ()),
                (11, on_seekpos as *const ()),
                (12, on_setbuf as *const ()),
                (13, on_sync as *const ()),
            ] {
                crate::register_native_va(entry as u64, entry as usize);
                vt.add(slot).write_unaligned(Ptr(entry));
            }
            write_field(sb, offset_of!(Wide, vtable), vt.cast_const());
            assert_eq!(w_in_avail(sb), 0x1_0000_0007);
            assert_eq!(w_sgetc(sb), 0x2468);
            assert_eq!(w_sbumpc(sb), 0x1357);
            assert_eq!(w_sputbackc(sb, 0xff80), 0xff81);
            assert_eq!(w_sungetc(sb), 0);
            assert_eq!(w_pubsync(sb), -23);
            let mut word = 0u16;
            assert_eq!(w_sgetn(sb, &mut word, 0x1_0000_0002), 1);
            assert_eq!(word, 0xf123);
            assert_eq!(w_pubsetbuf(sb, &mut word, 0x1_0000_0002), sb);
            assert!(w_pubsetbuf(sb, &mut word, 2).is_null());

            let mut args = [0u64; 7];
            let out = args.as_mut_ptr().cast::<u8>().add(1).cast::<Fpos>();
            let pos = out.add(1);
            for dll in DLLS {
                let off: unsafe extern "win64" fn(*mut Wide, *mut Fpos, i64, u32, u32) -> *mut Fpos =
                    transmute(addr(dll, "?pubseekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z"));
                let seek: unsafe extern "win64" fn(*mut Wide, *mut Fpos, *const Fpos, i32) -> *mut Fpos =
                    transmute(addr(dll, "?pubseekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z"));
                assert_eq!(off(sb, out, -0x2_0000_0037, u32::MAX, 0x8000_0002), out);
                assert_eq!(out.read_unaligned(), [-0x2_0000_0037, -1, -2147483646]);
                pos.write_unaligned([0x5_0000_0034, 23, 997]);
                assert_eq!(seek(sb, out, pos, -5), out);
                assert_eq!(out.read_unaligned(), [0x5_0000_0034, 18, 997]);
                assert_eq!(pos.read_unaligned(), [0x5_0000_0034, 23, 997]);
            }
            W_DTOR(sb);
        }
    }

    #[test]
    fn missing_virtuals_and_default_seeks_fail_without_writing_past_the_result() {
        unsafe {
            let mut storage = [0u64; 14];
            let sb = storage.as_mut_ptr().cast::<u8>().add(1).cast::<Buf>();
            mp::streambuf_ctor(sb);
            let mut result = [0x5au8; 26];
            let out = result.as_mut_ptr().add(1).cast::<Fpos>();
            assert_eq!(pubseekoff(sb, out, -7, 0, 2), out);
            assert_eq!(out.read_unaligned(), [-1, 0, 0]);
            let pos = [4, 2, 1];
            assert_eq!(pubseekpos(sb, out, &pos, 2), out);
            assert_eq!(out.read_unaligned(), [-1, 0, 0]);
            let empty = [Ptr(ptr::null()); 15];
            write_field(sb, offset_of!(Buf, vtable), empty.as_ptr());
            assert_eq!(pubsync(sb), -1);
            assert_eq!(sungetc(sb), -1);
            assert_eq!(sgetn(sb, ptr::null_mut(), 2), 0);
            assert!(pubsetbuf(sb, ptr::null_mut(), 0).is_null());
            let mut empty_locale = [usize::MAX; 2];
            let ret = getloc(ptr::null(), &mut empty_locale);
            assert_eq!(ret, ptr::addr_of_mut!(empty_locale));
            assert_eq!(empty_locale, [0; 2]);
            assert_eq!(w_sgetc(ptr::null_mut()), WEOF_U16);
            assert_eq!(w_sbumpc(ptr::null_mut()), WEOF_U16);
            assert_eq!(w_sputbackc(ptr::null_mut(), 3), WEOF_U16);
            assert_eq!(pubseekpos(sb, out, ptr::null(), 0), out);
            assert_eq!(out.read_unaligned(), [-1, 0, 0]);
            assert!(pubseekoff(sb, ptr::null_mut(), 0, 0, 0).is_null());
            assert_eq!((result[0], result[25]), (0x5a, 0x5a));
            mp::streambuf_dtor(sb);
        }
    }
}
