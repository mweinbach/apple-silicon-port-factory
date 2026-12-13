// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c, dlls/msvcp90/{ios.c,msvcp90.h,misc.c}
// and dlls/msvcp{60,80,90,100,110,120}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Pre-VC14 stream buffers. The pointer cells have the same relative
//! layout in all versions. VC8 through VC10 insert a recursive mutex
//! between the vptr and the cells. VC6 embeds the one-word locale.

use super::{
    invoke_slot, Buf, Fpos, Sequences, Slot, Table, Wide, BASIC_STREAMBUF_VTABLE,
    BASIC_STREAMBUF_W_VTABLE,
};
use crate::misc::msvcp140::{
    self as mp,
    locale::{legacy as loc, Kind},
    locks, rtti, write_field,
};
use crate::Ptr;
use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr;

const _: () = {
    assert!(size_of::<Buf>() == 104);
    assert!(offset_of!(Buf, gfirst) == 8);
    assert!(offset_of!(Buf, plocale) == 96);
};

fn has_mutex(version: u32) -> bool {
    matches!(version, 80 | 90 | 100)
}

// Use only with helpers that access fields *after* the vptr. Virtual calls
// always receive the original object, never the shifted pointer.
fn cells(version: u32, buf: *mut Buf) -> *mut Buf {
    if !buf.is_null() && has_mutex(version) {
        buf.wrapping_byte_add(8)
    } else {
        buf
    }
}

unsafe fn dispatch(version: u32, buf: *mut Buf, slot: Slot, args: [u64; 4]) -> Option<u64> {
    let index = slot as usize;
    let index = if version >= 100 {
        index
    } else if version >= 80 && index >= Slot::Xsputn as usize {
        // VC8/9 add _Xsgetn_s between xsgetn and xsputn, but no _Lock slots.
        index - 1
    } else {
        index - 2
    };
    invoke_slot(buf, index, args)
}

unsafe fn mutex_cell(buf: *mut Buf) -> *mut *mut crate::sync::CriticalSection {
    buf.wrapping_byte_add(8).cast()
}

pub(in crate::misc) unsafe extern "win64" fn mutex_lock(buf: *mut Buf) {
    if !buf.is_null() {
        locks::threads_lock(mutex_cell(buf).read_unaligned());
    }
}

pub(in crate::misc) unsafe extern "win64" fn mutex_unlock(buf: *mut Buf) {
    if !buf.is_null() {
        locks::threads_unlock(mutex_cell(buf).read_unaligned());
    }
}

pub(in crate::misc) unsafe fn lock(version: u32, buf: *mut Buf) {
    if version >= 100 {
        super::lock(buf);
    } else if has_mutex(version) {
        mutex_lock(buf);
    }
}

pub(in crate::misc) unsafe fn unlock(version: u32, buf: *mut Buf) {
    if version >= 100 {
        super::unlock(buf);
    } else if has_mutex(version) {
        mutex_unlock(buf);
    }
}

pub(in crate::misc) unsafe fn locale_ptr(version: u32, buf: *mut Buf) -> *mut usize {
    if buf.is_null() {
        return ptr::null_mut();
    }
    let field = cells(version, buf).wrapping_byte_add(offset_of!(Buf, plocale));
    if version == 60 {
        field.cast()
    } else {
        field.cast::<*mut usize>().read_unaligned()
    }
}

pub(in crate::misc) fn old(version: u32) -> Option<loc::Old> {
    match version {
        60 => Some(loc::Old::V60),
        80 => Some(loc::Old::V80),
        90 => Some(loc::Old::V90),
        100 => Some(loc::Old::V100),
        _ => None,
    }
}

unsafe fn assign_locale(version: u32, dst: *mut usize, src: *const usize) {
    if let Some(old) = old(version) {
        old.locale_assign(dst, src);
    } else {
        loc::locale_assign(dst, src);
    }
}

pub(in crate::misc) unsafe fn getloc(version: u32, buf: *mut Buf, out: *mut usize) -> *mut usize {
    if out.is_null() {
        return out;
    }
    let from = locale_ptr(version, buf);
    if from.is_null() {
        out.write_unaligned(0);
    } else if let Some(old) = old(version) {
        old.locale_copy_ctor(out, from);
    } else {
        loc::locale_copy_ctor(out, from);
    }
    out
}

pub(in crate::misc) unsafe fn pubimbue(
    version: u32,
    buf: *mut Buf,
    out: *mut usize,
    locale: *const usize,
) -> *mut usize {
    if getloc(version, buf, out).is_null() {
        return out;
    }
    if !locale.is_null() && dispatch(version, buf, Slot::Imbue, [locale as u64, 0, 0, 0]).is_some()
    {
        let dst = locale_ptr(version, buf);
        if !dst.is_null() {
            assign_locale(version, dst, locale);
        }
    }
    out
}

pub(in crate::misc) unsafe fn pubsync(version: u32, buf: *mut Buf) -> i32 {
    dispatch(version, buf, Slot::Sync, [0; 4]).unwrap_or(u64::MAX) as i32
}

pub(in crate::misc) unsafe fn pubseekoff(
    version: u32,
    buf: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    if !out.is_null()
        && dispatch(
            version,
            buf,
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

pub(in crate::misc) unsafe fn pubseekpos(
    version: u32,
    buf: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    if !pos.is_null() {
        // fpos<int> is 24 bytes with tail padding. The by-value argument
        // uses a distinct, aligned Win64 temporary and no typed padding read.
        #[repr(C, align(16))]
        struct Argument(MaybeUninit<Fpos>);
        let mut arg = Argument(MaybeUninit::uninit());
        ptr::copy_nonoverlapping(
            pos.cast::<u8>(),
            arg.0.as_mut_ptr().cast(),
            size_of::<Fpos>(),
        );
        if dispatch(
            version,
            buf,
            Slot::Seekpos,
            [out as u64, arg.0.as_mut_ptr() as u64, mode as u32 as u64, 0],
        )
        .is_some()
        {
            return out;
        }
    }
    out.write_unaligned([-1, 0, 0]);
    out
}

// The Win64 int_type is int for char and unsigned short for wchar_t.
// Normalize both EOF encodings to -1 only inside the common helpers.
fn meta(value: u64, wide: bool) -> i32 {
    if !wide {
        value as i32
    } else if value as u16 == u16::MAX {
        -1
    } else {
        value as u16 as i32
    }
}

unsafe fn bump(buf: *mut Buf, output: bool, wide: bool, n: i32) {
    match (output, wide) {
        (false, false) => mp::streambuf_gbump(buf, n),
        (false, true) => mp::streambuf_w_gbump(buf.cast(), n),
        (true, false) => mp::streambuf_pbump(buf, n),
        (true, true) => super::w_pbump(buf.cast(), n),
    }
}

unsafe fn load(data: *const u8, wide: bool) -> i32 {
    if wide {
        meta(data.cast::<u16>().read_unaligned() as u64, true)
    } else {
        data.read_unaligned() as i32
    }
}

unsafe fn store(data: *mut u8, wide: bool, ch: i32) {
    if wide {
        data.cast::<u16>().write_unaligned(ch as u16);
    } else {
        data.write_unaligned(ch as u8);
    }
}

pub(in crate::misc) unsafe fn input(version: u32, buf: *mut Buf, wide: bool, consume: bool) -> i32 {
    let body = cells(version, buf);
    if mp::streambuf_gnavail(body) > 0 {
        let ch = load(mp::streambuf_gptr(body), wide);
        if consume {
            bump(body, false, wide, 1);
        }
        ch
    } else {
        let slot = if consume {
            Slot::Uflow
        } else {
            Slot::Underflow
        };
        meta(
            dispatch(version, buf, slot, [0; 4]).unwrap_or(u64::MAX),
            wide,
        )
    }
}

pub(in crate::misc) unsafe fn next(version: u32, buf: *mut Buf, wide: bool) -> i32 {
    if input(version, buf, wide, true) == -1 {
        -1
    } else {
        input(version, buf, wide, false)
    }
}

pub(in crate::misc) unsafe fn putback(
    version: u32,
    buf: *mut Buf,
    wide: bool,
    expected: Option<u16>,
) -> i32 {
    let body = cells(version, buf);
    let matched = if wide {
        super::try_putback(body, expected)
    } else {
        super::try_putback(body, expected.map(|ch| ch as u8))
    };
    if let Some(ch) = matched {
        return meta(ch.into(), wide);
    }
    let ch = expected
        .map(u32::from)
        .unwrap_or(if wide { u16::MAX.into() } else { u32::MAX });
    meta(
        dispatch(version, buf, Slot::Pbackfail, [ch.into(), 0, 0, 0]).unwrap_or(u64::MAX),
        wide,
    )
}

unsafe fn uflow(version: u32, buf: *mut Buf, wide: bool) -> i32 {
    let ch = dispatch(version, buf, Slot::Underflow, [0; 4]).unwrap_or(u64::MAX);
    if meta(ch, wide) == -1 {
        return -1;
    }
    let body = cells(version, buf);
    let next = mp::streambuf_gptr(body);
    if next.is_null() {
        return -1;
    }
    let ch = load(next, wide);
    bump(body, false, wide, 1);
    ch
}

unsafe fn output(version: u32, buf: *mut Buf, wide: bool, ch: i32) -> i32 {
    let body = cells(version, buf);
    if mp::streambuf_pnavail(body) > 0 {
        store(mp::streambuf_pptr(body), wide, ch);
        bump(body, true, wide, 1);
        ch
    } else {
        meta(
            dispatch(version, buf, Slot::Overflow, [ch as u32 as u64, 0, 0, 0]).unwrap_or(u64::MAX),
            wide,
        )
    }
}

pub(in crate::misc) unsafe fn write_unit(
    version: u32,
    buffer: *mut std::ffi::c_void,
    wide: bool,
    unit: u16,
) -> bool {
    if wide {
        w_sputc(version, buffer.cast(), unit) != u16::MAX
    } else {
        sputc(version, buffer.cast(), unit as u8) != -1
    }
}

pub(in crate::misc) unsafe fn sputc(version: u32, buf: *mut Buf, ch: u8) -> i32 {
    output(version, buf, false, ch.into())
}
pub(in crate::misc) unsafe fn w_sputc(version: u32, buf: *mut Wide, ch: u16) -> u16 {
    output(version, buf.cast(), true, ch.into()) as u16
}
pub(in crate::misc) unsafe fn sputn(version: u32, buf: *mut Buf, src: *const u8, n: i64) -> i64 {
    if src.is_null() && n > 0 {
        return 0;
    }
    dispatch(version, buf, Slot::Xsputn, [src as u64, n as u64, 0, 0]).unwrap_or(0) as i64
}
pub(in crate::misc) unsafe fn w_sputn(
    version: u32,
    buf: *mut Wide,
    src: *const u16,
    n: i64,
) -> i64 {
    sputn(version, buf.cast(), src.cast(), n)
}

pub(in crate::misc) unsafe fn available(version: u32, buf: *mut Buf) -> i64 {
    let n = mp::streambuf_gnavail(cells(version, buf));
    if n > 0 {
        n
    } else {
        let result = dispatch(version, buf, Slot::Showmanyc, [0; 4]).unwrap_or(0);
        if version == 60 {
            result as i32 as i64
        } else {
            result as i64
        }
    }
}

pub(in crate::misc) unsafe fn sgetn(
    version: u32,
    buf: *mut Buf,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> i64 {
    if dst.is_null() && n > 0 {
        return 0;
    }
    if matches!(version, 80 | 90) {
        // VC8 and VC9 use their additional checked virtual function.
        invoke_slot(buf, 7, [dst as u64, capacity as u64, n as u64, 0])
    } else {
        dispatch(version, buf, Slot::Xsgetn, [dst as u64, n as u64, 0, 0])
    }
    .unwrap_or(0) as i64
}

unsafe fn xsgetn(
    version: u32,
    buf: *mut Buf,
    wide: bool,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> i64 {
    if buf.is_null() || dst.is_null() || n <= 0 {
        return 0;
    }
    let width = if wide { 2 } else { 1 };
    let limit = (n as usize)
        .min(capacity / width)
        .min(isize::MAX as usize / width);
    let body = cells(version, buf);
    let mut copied = 0usize;
    while copied < limit {
        let avail = mp::streambuf_gnavail(body);
        let target = dst.wrapping_add(copied * width);
        if avail > 0 {
            let chunk = (avail as usize).min(limit - copied);
            ptr::copy(mp::streambuf_gptr(body), target, chunk * width);
            bump(body, false, wide, chunk as i32);
            copied += chunk;
        } else {
            let ch = meta(
                dispatch(version, buf, Slot::Uflow, [0; 4]).unwrap_or(u64::MAX),
                wide,
            );
            if ch == -1 {
                break;
            }
            store(target, wide, ch);
            copied += 1;
        }
    }
    copied as i64
}

unsafe fn xsputn(version: u32, buf: *mut Buf, wide: bool, src: *const u8, n: i64) -> i64 {
    if buf.is_null() || src.is_null() || n <= 0 {
        return 0;
    }
    let width = if wide { 2 } else { 1 };
    let limit = (n as usize).min(isize::MAX as usize / width);
    let body = cells(version, buf);
    let mut copied = 0usize;
    while copied < limit {
        let avail = mp::streambuf_pnavail(body);
        let source = src.wrapping_add(copied * width);
        if avail > 0 {
            let chunk = (avail as usize).min(limit - copied);
            ptr::copy(source, mp::streambuf_pptr(body), chunk * width);
            bump(body, true, wide, chunk as i32);
            copied += chunk;
        } else {
            let ch = if wide {
                source.cast::<u16>().read_unaligned() as u64
            } else {
                source.read_unaligned() as u64
            };
            let result = dispatch(version, buf, Slot::Overflow, [ch, 0, 0, 0]).unwrap_or(u64::MAX);
            if meta(result, wide) == -1 {
                break;
            }
            copied += 1;
        }
    }
    copied as i64
}

pub(in crate::misc) unsafe extern "win64" fn showmany60(buf: *mut Buf) -> i32 {
    mp::streambuf_showmanyc(buf) as i32
}

pub(in crate::misc) unsafe extern "win64" fn char_uflow<const V: u32>(buf: *mut Buf) -> i32 {
    uflow(V, buf, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_uflow<const V: u32>(buf: *mut Wide) -> u16 {
    uflow(V, buf.cast(), true) as u16
}

pub(in crate::misc) unsafe extern "win64" fn char_xsgetn<const V: u32>(
    buf: *mut Buf,
    dst: *mut u8,
    n: i64,
) -> i64 {
    if matches!(V, 80 | 90) {
        sgetn(V, buf, dst, usize::MAX, n)
    } else {
        xsgetn(V, buf, false, dst, usize::MAX, n)
    }
}
pub(in crate::misc) unsafe extern "win64" fn wide_xsgetn<const V: u32>(
    buf: *mut Wide,
    dst: *mut u16,
    n: i64,
) -> i64 {
    if matches!(V, 80 | 90) {
        sgetn(V, buf.cast(), dst.cast(), usize::MAX, n)
    } else {
        xsgetn(V, buf.cast(), true, dst.cast(), usize::MAX, n)
    }
}
pub(in crate::misc) unsafe extern "win64" fn char_xsputn<const V: u32>(
    buf: *mut Buf,
    src: *const u8,
    n: i64,
) -> i64 {
    xsputn(V, buf, false, src, n)
}
pub(in crate::misc) unsafe extern "win64" fn wide_xsputn<const V: u32>(
    buf: *mut Wide,
    src: *const u16,
    n: i64,
) -> i64 {
    xsputn(V, buf.cast(), true, src.cast(), n)
}
pub(in crate::misc) unsafe extern "win64" fn char_xsgetn_s<const V: u32>(
    buf: *mut Buf,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> i64 {
    xsgetn(V, buf, false, dst, capacity, n)
}
pub(in crate::misc) unsafe extern "win64" fn wide_xsgetn_s<const V: u32>(
    buf: *mut Wide,
    dst: *mut u16,
    capacity: usize,
    n: i64,
) -> i64 {
    xsgetn(V, buf.cast(), true, dst.cast(), capacity, n)
}
pub(in crate::misc) unsafe extern "win64" fn sgetn_s<const V: u32>(
    buf: *mut Buf,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> i64 {
    sgetn(V, buf, dst, capacity, n)
}

pub(in crate::misc) const fn slots<const V: u32, const N: usize>(wide: bool) -> [Ptr; N] {
    assert!(
        N == if V >= 100 {
            15
        } else if V >= 80 {
            14
        } else {
            13
        }
    );
    let mut full = if wide {
        BASIC_STREAMBUF_W_VTABLE
    } else {
        BASIC_STREAMBUF_VTABLE
    };
    full[0] = Ptr(delete::<V> as *const ());
    if V == 100 {
        full[1] = Ptr(mutex_lock as *const ());
        full[2] = Ptr(mutex_unlock as *const ());
    }
    if V == 60 {
        full[5] = Ptr(showmany60 as *const ());
    }
    if wide {
        full[7] = Ptr(wide_uflow::<V> as *const ());
        full[8] = Ptr(wide_xsgetn::<V> as *const ());
        full[9] = Ptr(wide_xsputn::<V> as *const ());
    } else {
        full[7] = Ptr(char_uflow::<V> as *const ());
        full[8] = Ptr(char_xsgetn::<V> as *const ());
        full[9] = Ptr(char_xsputn::<V> as *const ());
    }
    let mut table = [Ptr(ptr::null()); N];
    let mut i = 0;
    while i < N {
        table[i] = if i == 0 || V >= 100 {
            full[i]
        } else if V >= 80 && i == 7 {
            if wide {
                Ptr(wide_xsgetn_s::<V> as *const ())
            } else {
                Ptr(char_xsgetn_s::<V> as *const ())
            }
        } else if V >= 80 && i > 7 {
            full[i + 1]
        } else {
            full[i + 2]
        };
        i += 1;
    }
    table
}

// Identical pointers into these RTTI-bearing tables are used for exported
// data and for both ordinary and uninitialized constructors.
macro_rules! table {
    ($id:ident, $data:ident, $v:literal, $n:literal, $wide:expr, $ty:literal) => {
        static $id: Table<$n, 1> = Table::new(&raw const $id, [$ty], slots::<$v, $n>($wide));
        pub(in crate::misc) const $data: *const Ptr = $id.slots.as_ptr();
    };
}
macro_rules! tables {
    ($v:literal, $n:literal, $c:ident, $cptr:ident, $s:ident, $sptr:ident) => {
        table!(
            $c,
            $cptr,
            $v,
            $n,
            false,
            b".?AV?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
        );
        table!(
            $s,
            $sptr,
            $v,
            $n,
            true,
            b".?AV?$basic_streambuf@GU?$char_traits@G@std@@@std@@"
        );
    };
    ($v:literal, $n:literal, $c:ident, $cptr:ident, $s:ident, $sptr:ident, $w:ident, $wptr:ident) => {
        tables!($v, $n, $c, $cptr, $s, $sptr);
        table!(
            $w,
            $wptr,
            $v,
            $n,
            true,
            b".?AV?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@"
        );
    };
}
tables!(60, 13, C60, CHAR60, S60, SHORT60);
tables!(80, 14, C80, CHAR80, S80, SHORT80, W80, WIDE80);
tables!(90, 14, C90, CHAR90, S90, SHORT90, W90, WIDE90);
tables!(100, 15, C100, CHAR100, S100, SHORT100, W100, WIDE100);
tables!(110, 15, C110, CHAR110, S110, SHORT110, W110, WIDE110);
tables!(120, 15, C120, CHAR120, S120, SHORT120, W120, WIDE120);

pub(in crate::misc) fn register_static_vtables() {
    for table in [
        C60.slots.as_slice(),
        S60.slots.as_slice(),
        &C80.slots,
        &S80.slots,
        &W80.slots,
        &C90.slots,
        &S90.slots,
        &W90.slots,
        &C100.slots,
        &S100.slots,
        &W100.slots,
        &C110.slots,
        &S110.slots,
        &W110.slots,
        &C120.slots,
        &S120.slots,
        &W120.slots,
    ] {
        rtti::register_slots(table);
    }
}

pub(in crate::misc) fn vtable(version: u32, kind: Kind) -> *const Ptr {
    let (ch, wide, short) = match version {
        60 => (CHAR60, SHORT60, SHORT60),
        80 => (CHAR80, WIDE80, SHORT80),
        90 => (CHAR90, WIDE90, SHORT90),
        100 => (CHAR100, WIDE100, SHORT100),
        110 => (CHAR110, WIDE110, SHORT110),
        120 => (CHAR120, WIDE120, SHORT120),
        _ => return ptr::null(),
    };
    match kind {
        Kind::Char => ch,
        Kind::Wide => wide,
        Kind::Short => short,
    }
}

#[cold]
unsafe fn allocation_failure(version: u32) -> ! {
    // VC6 has a distinct std::bad_alloc hierarchy. The old CRT helper
    // also implements _Nomemory in the VC8 through VC10 DLLs.
    if version <= 100 {
        mp::legacy::exceptions::throw_bad_alloc(version)
    }
    crate::ucrt::cxx::throw_bad_alloc()
}

unsafe fn release_mutex(buf: *mut Buf) {
    let cell = mutex_cell(buf);
    let lock = cell.read_unaligned();
    cell.write_unaligned(ptr::null_mut());
    locks::threads_delete(lock);
}

unsafe fn construct(version: u32, kind: Kind, buf: *mut Buf, uninitialized: bool) -> *mut Buf {
    if buf.is_null() {
        return buf;
    }
    mp::ensure_vtables_registered();
    write_field(buf, 0, vtable(version, kind));
    if has_mutex(version) {
        let cell = mutex_cell(buf);
        locks::threads_new(cell);
        if cell.read_unaligned().is_null() {
            allocation_failure(version);
        }
    }
    if uninitialized {
        return buf;
    }
    let body = cells(version, buf);
    if version != 60 {
        // Consult the C++ new-handler even with malloc's _newmode clear.
        // This nonthrowing entry lets us release the mutex on failure.
        let storage = crate::msvcrt::alloc::operator_new(size_of::<usize>()).cast::<usize>();
        write_field(body, offset_of!(Buf, plocale), storage);
    }
    let dst = locale_ptr(version, buf);
    let initialized = if dst.is_null() {
        false
    } else if let Some(old) = old(version) {
        !old.locale_ctor(dst).is_null()
    } else {
        !loc::locale_ctor_for(version, dst).is_null()
    };
    if !initialized {
        // No destructor runs for a failed constructor. Only VC6 embeds
        // the locale, and VC8 through VC10 already own a mutex here.
        if version != 60 && !dst.is_null() {
            write_field(body, offset_of!(Buf, plocale), ptr::null_mut::<usize>());
            crate::ucrt::heap::free(dst.cast());
        }
        if has_mutex(version) {
            release_mutex(buf);
        }
        allocation_failure(version);
    }
    mp::streambuf_init_empty(body);
    buf
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor<const V: u32>(buf: *mut Buf) -> *mut Buf {
    construct(V, Kind::Char, buf, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ctor<const V: u32>(buf: *mut Wide) -> *mut Wide {
    construct(V, Kind::Wide, buf.cast(), false).cast()
}
pub(in crate::misc) unsafe extern "win64" fn short_ctor<const V: u32>(buf: *mut Wide) -> *mut Wide {
    construct(V, Kind::Short, buf.cast(), false).cast()
}
pub(in crate::misc) unsafe extern "win64" fn char_uninitialized<const V: u32>(
    buf: *mut Buf,
    _tag: i32,
) -> *mut Buf {
    construct(V, Kind::Char, buf, true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_uninitialized<const V: u32>(
    buf: *mut Wide,
    _tag: i32,
) -> *mut Wide {
    construct(V, Kind::Wide, buf.cast(), true).cast()
}
pub(in crate::misc) unsafe extern "win64" fn short_uninitialized<const V: u32>(
    buf: *mut Wide,
    _tag: i32,
) -> *mut Wide {
    construct(V, Kind::Short, buf.cast(), true).cast()
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(buf: *mut Buf) {
    if buf.is_null() {
        return;
    }
    if has_mutex(V) {
        release_mutex(buf);
    }
    let locale = locale_ptr(V, buf);
    if !locale.is_null() {
        if let Some(old) = old(V) {
            old.locale_dtor(locale);
        } else {
            loc::locale_dtor(locale);
        }
        if V != 60 {
            write_field(
                cells(V, buf),
                offset_of!(Buf, plocale),
                ptr::null_mut::<usize>(),
            );
            crate::ucrt::heap::free(locale.cast());
        }
    }
}

unsafe extern "win64" fn delete<const V: u32>(buf: *mut Buf, flags: u32) -> *mut Buf {
    if has_mutex(V) {
        rtti::deleting_dtor(buf.cast::<[u8; 112]>(), flags, |p| dtor::<V>(p.cast())).cast()
    } else {
        rtti::deleting_dtor(buf, flags, |p| dtor::<V>(p))
    }
}

pub(in crate::misc) unsafe extern "win64" fn assign<const V: u32>(
    buf: *mut Buf,
    source: *const Buf,
) -> *mut Buf {
    if buf.is_null() || source.is_null() || ptr::eq(buf, source) {
        return buf;
    }
    let src = source.cast_mut();
    Sequences::capture(cells(V, src)).install(cells(V, buf));
    let target = locale_ptr(V, buf);
    let from = locale_ptr(V, src);
    if !target.is_null() && !from.is_null() {
        assign_locale(V, target, from);
    }
    buf
}
pub(in crate::misc) unsafe extern "win64" fn char_copy<const V: u32>(
    buf: *mut Buf,
    src: *const Buf,
) -> *mut Buf {
    assign::<V>(char_ctor::<V>(buf), src)
}
pub(in crate::misc) unsafe extern "win64" fn wide_copy<const V: u32>(
    buf: *mut Wide,
    src: *const Wide,
) -> *mut Wide {
    assign::<V>(wide_ctor::<V>(buf).cast(), src.cast()).cast()
}
pub(in crate::misc) unsafe extern "win64" fn short_copy<const V: u32>(
    buf: *mut Wide,
    src: *const Wide,
) -> *mut Wide {
    assign::<V>(short_ctor::<V>(buf).cast(), src.cast()).cast()
}

pub(in crate::misc) unsafe extern "win64" fn swap<const V: u32>(buf: *mut Buf, rhs: *mut Buf) {
    // The last field is one pointer in both ABIs, and swap does not
    // dereference it. Neither buffer's own lock or vptr is exchanged.
    super::swap(cells(V, buf), cells(V, rhs));
}

pub(in crate::misc) unsafe extern "win64" fn get_locale<const V: u32>(
    buf: *const Buf,
    out: *mut usize,
) -> *mut usize {
    getloc(V, buf.cast_mut(), out)
}
pub(in crate::misc) unsafe extern "win64" fn imbue_locale<const V: u32>(
    buf: *mut Buf,
    out: *mut usize,
    locale: *const usize,
) -> *mut usize {
    pubimbue(V, buf, out, locale)
}

// ABI-identical base virtuals do not depend on pointer-cell offsets.
pub(in crate::misc) const LOCK: unsafe extern "win64" fn(*mut Buf) = mp::streambuf_lock;
pub(in crate::misc) const UNLOCK: unsafe extern "win64" fn(*mut Buf) = mp::streambuf_unlock;
pub(in crate::misc) const PBACKFAIL: unsafe extern "win64" fn(*mut Buf, i32) -> i32 =
    mp::streambuf_pbackfail;
pub(in crate::misc) const UNDERFLOW: unsafe extern "win64" fn(*mut Buf) -> i32 =
    mp::streambuf_underflow;
pub(in crate::misc) const SHOWMANYC: unsafe extern "win64" fn(*mut Buf) -> i64 =
    mp::streambuf_showmanyc;
pub(in crate::misc) const SYNC: unsafe extern "win64" fn(*mut Buf) -> i32 = mp::streambuf_sync;
pub(in crate::misc) const IMBUE: unsafe extern "win64" fn(*mut Buf, *const std::ffi::c_void) =
    mp::streambuf_imbue;
pub(in crate::misc) const SETBUF: unsafe extern "win64" fn(*mut Buf, *mut u8, i64) -> *mut Buf =
    mp::streambuf_setbuf;
pub(in crate::misc) const SEEKOFF: unsafe extern "win64" fn(
    *mut Buf,
    *mut Fpos,
    i64,
    i32,
    i32,
) -> *mut Fpos = mp::streambuf_seekoff;
pub(in crate::misc) const SEEKPOS: unsafe extern "win64" fn(
    *mut Buf,
    *mut Fpos,
    *const Fpos,
    i32,
) -> *mut Fpos = mp::streambuf_seekpos;

pub(in crate::misc) unsafe extern "win64" fn init_empty<const V: u32>(buf: *mut Buf) {
    mp::streambuf_init_empty(cells(V, buf));
}
pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(
    buf: *mut Buf,
    gf: *mut *mut u8,
    gn: *mut *mut u8,
    gc: *mut i32,
    pf: *mut *mut u8,
    pn: *mut *mut u8,
    pc: *mut i32,
) {
    mp::streambuf_init_ptrs(cells(V, buf), gf, gn, gc, pf, pn, pc);
}
pub(in crate::misc) unsafe extern "win64" fn gnavail<const V: u32>(buf: *const Buf) -> i64 {
    mp::streambuf_gnavail(cells(V, buf.cast_mut()))
}
pub(in crate::misc) unsafe extern "win64" fn pnavail<const V: u32>(buf: *const Buf) -> i64 {
    mp::streambuf_pnavail(cells(V, buf.cast_mut()))
}
pub(in crate::misc) unsafe extern "win64" fn in_avail<const V: u32>(buf: *mut Buf) -> i64 {
    available(V, buf)
}

macro_rules! getter {
    ($name:ident, $target:path, $buf:ty, $unit:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<const V: u32>(
            buf: *const $buf,
        ) -> *mut $unit {
            $target(cells(V, buf.cast_mut().cast()).cast())
        }
    };
}
getter!(char_eback, mp::streambuf_eback, Buf, u8);
getter!(char_gptr, mp::streambuf_gptr, Buf, u8);
getter!(char_egptr, mp::streambuf_egptr, Buf, u8);
getter!(char_pbase, mp::streambuf_pbase, Buf, u8);
getter!(char_pptr, mp::streambuf_pptr, Buf, u8);
getter!(char_epptr, mp::streambuf_epptr, Buf, u8);
getter!(wide_eback, mp::streambuf_w_eback, Wide, u16);
getter!(wide_gptr, mp::streambuf_w_gptr, Wide, u16);
getter!(wide_egptr, mp::streambuf_w_egptr, Wide, u16);
getter!(wide_pbase, mp::streambuf_w_pbase, Wide, u16);
getter!(wide_pptr, mp::streambuf_w_pptr, Wide, u16);
getter!(wide_epptr, mp::streambuf_w_epptr, Wide, u16);

macro_rules! advance {
    ($name:ident, $target:path, $buf:ty, $unit:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn $name<const V: u32>(
            buf: *mut $buf,
        ) -> *mut $unit {
            $target(cells(V, buf.cast()).cast())
        }
    };
}
advance!(char_gndec, mp::streambuf_gndec, Buf, u8);
advance!(char_gninc, mp::streambuf_gninc, Buf, u8);
advance!(char_gnpreinc, super::gnpreinc, Buf, u8);
advance!(char_pninc, mp::streambuf_pninc, Buf, u8);
advance!(wide_gndec, super::w_gndec, Wide, u16);
advance!(wide_gninc, super::w_gninc, Wide, u16);
advance!(wide_gnpreinc, super::w_gnpreinc, Wide, u16);
advance!(wide_pninc, mp::streambuf_w_pninc, Wide, u16);

pub(in crate::misc) unsafe extern "win64" fn char_gbump<const V: u32>(buf: *mut Buf, n: i32) {
    mp::streambuf_gbump(cells(V, buf), n);
}
pub(in crate::misc) unsafe extern "win64" fn wide_gbump<const V: u32>(buf: *mut Wide, n: i32) {
    mp::streambuf_w_gbump(cells(V, buf.cast()).cast(), n);
}
pub(in crate::misc) unsafe extern "win64" fn char_pbump<const V: u32>(buf: *mut Buf, n: i32) {
    mp::streambuf_pbump(cells(V, buf), n);
}
pub(in crate::misc) unsafe extern "win64" fn wide_pbump<const V: u32>(buf: *mut Wide, n: i32) {
    super::w_pbump(cells(V, buf.cast()).cast(), n);
}

pub(in crate::misc) unsafe extern "win64" fn char_setg<const V: u32>(
    buf: *mut Buf,
    first: *mut u8,
    next: *mut u8,
    last: *mut u8,
) {
    mp::streambuf_setg(cells(V, buf), first, next, last);
}
pub(in crate::misc) unsafe extern "win64" fn wide_setg<const V: u32>(
    buf: *mut Wide,
    first: *mut u16,
    next: *mut u16,
    last: *mut u16,
) {
    mp::streambuf_w_setg(cells(V, buf.cast()).cast(), first, next, last);
}
pub(in crate::misc) unsafe extern "win64" fn char_setp<const V: u32>(
    buf: *mut Buf,
    first: *mut u8,
    last: *mut u8,
) {
    mp::streambuf_setp2(cells(V, buf), first, last);
}
pub(in crate::misc) unsafe extern "win64" fn wide_setp<const V: u32>(
    buf: *mut Wide,
    first: *mut u16,
    last: *mut u16,
) {
    mp::streambuf_w_setp2(cells(V, buf.cast()).cast(), first, last);
}
pub(in crate::misc) unsafe extern "win64" fn char_setp_next<const V: u32>(
    buf: *mut Buf,
    first: *mut u8,
    next: *mut u8,
    last: *mut u8,
) {
    mp::streambuf_setp3(cells(V, buf), first, next, last);
}
pub(in crate::misc) unsafe extern "win64" fn wide_setp_next<const V: u32>(
    buf: *mut Wide,
    first: *mut u16,
    next: *mut u16,
    last: *mut u16,
) {
    mp::streambuf_w_setp3(cells(V, buf.cast()).cast(), first, next, last);
}

pub(in crate::misc) unsafe extern "win64" fn char_sgetc<const V: u32>(buf: *mut Buf) -> i32 {
    input(V, buf, false, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sgetc<const V: u32>(buf: *mut Wide) -> u16 {
    input(V, buf.cast(), true, false) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_sbumpc<const V: u32>(buf: *mut Buf) -> i32 {
    input(V, buf, false, true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sbumpc<const V: u32>(buf: *mut Wide) -> u16 {
    input(V, buf.cast(), true, true) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_snextc<const V: u32>(buf: *mut Buf) -> i32 {
    next(V, buf, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_snextc<const V: u32>(buf: *mut Wide) -> u16 {
    next(V, buf.cast(), true) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_stossc<const V: u32>(buf: *mut Buf) {
    input(V, buf, false, true);
}
pub(in crate::misc) unsafe extern "win64" fn wide_stossc<const V: u32>(buf: *mut Wide) {
    input(V, buf.cast(), true, true);
}
pub(in crate::misc) unsafe extern "win64" fn char_sputbackc<const V: u32>(
    buf: *mut Buf,
    ch: u8,
) -> i32 {
    putback(V, buf, false, Some(ch.into()))
}
pub(in crate::misc) unsafe extern "win64" fn wide_sputbackc<const V: u32>(
    buf: *mut Wide,
    ch: u16,
) -> u16 {
    putback(V, buf.cast(), true, Some(ch)) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_sungetc<const V: u32>(buf: *mut Buf) -> i32 {
    putback(V, buf, false, None)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sungetc<const V: u32>(buf: *mut Wide) -> u16 {
    putback(V, buf.cast(), true, None) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_sputc<const V: u32>(
    buf: *mut Buf,
    ch: u8,
) -> i32 {
    sputc(V, buf, ch)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sputc<const V: u32>(
    buf: *mut Wide,
    ch: u16,
) -> u16 {
    w_sputc(V, buf, ch)
}
pub(in crate::misc) unsafe extern "win64" fn char_sputn<const V: u32>(
    buf: *mut Buf,
    src: *const u8,
    n: i64,
) -> i64 {
    sputn(V, buf, src, n)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sputn<const V: u32>(
    buf: *mut Wide,
    src: *const u16,
    n: i64,
) -> i64 {
    w_sputn(V, buf, src, n)
}
pub(in crate::misc) unsafe extern "win64" fn read_units<const V: u32>(
    buf: *mut Buf,
    dst: *mut u8,
    n: i64,
) -> i64 {
    sgetn(V, buf, dst, usize::MAX, n)
}
pub(in crate::misc) unsafe extern "win64" fn set_buffer<const V: u32>(
    buf: *mut Buf,
    target: *mut u8,
    n: i64,
) -> *mut Buf {
    dispatch(V, buf, Slot::Setbuf, [target as u64, n as u64, 0, 0]).unwrap_or(0) as *mut Buf
}
pub(in crate::misc) unsafe extern "win64" fn sync_buffer<const V: u32>(buf: *mut Buf) -> i32 {
    pubsync(V, buf)
}
pub(in crate::misc) unsafe extern "win64" fn seek_off<const V: u32>(
    buf: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i32,
    mode: i32,
) -> *mut Fpos {
    pubseekoff(V, buf, out, off, way, mode)
}
pub(in crate::misc) unsafe extern "win64" fn seek_pos<const V: u32>(
    buf: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i32,
) -> *mut Fpos {
    pubseekpos(V, buf, out, pos, mode)
}
pub(in crate::misc) unsafe extern "win64" fn seek_off_short(
    buf: *mut Buf,
    out: *mut Fpos,
    off: i64,
    way: i16,
    mode: i16,
) -> *mut Fpos {
    pubseekoff(60, buf, out, off, way.into(), mode.into())
}
pub(in crate::misc) unsafe extern "win64" fn seek_pos_short(
    buf: *mut Buf,
    out: *mut Fpos,
    pos: *const Fpos,
    mode: i16,
) -> *mut Fpos {
    pubseekpos(60, buf, out, pos, mode.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::read_field;
    use std::mem::transmute;

    const VERSIONS: [u32; 6] = [60, 80, 90, 100, 110, 120];

    fn entry(version: u32, ty: &str, name: &str, tail: &str) -> *const () {
        let dll = format!("msvcp{version}.dll");
        let symbol = format!("{name}?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@std@@{tail}");
        crate::lookup(&dll, &symbol).unwrap_or_else(|| panic!("missing {dll}!{symbol}"))
    }

    unsafe fn object(memory: &mut [u64; 15]) -> *mut Buf {
        memory.as_mut_ptr().cast::<u8>().add(3).cast()
    }

    unsafe fn release(version: u32, locale: *mut usize) {
        if let Some(old) = old(version) {
            old.locale_dtor(locale);
        } else {
            loc::locale_dtor(locale);
        }
    }

    #[test]
    fn pre_vc14_tables_preserve_mutex_locale_and_code_unit_boundaries() {
        unsafe {
            for version in VERSIONS {
                for ty in ["D", "G", "_W"] {
                    if version == 60 && ty == "_W" {
                        continue;
                    }
                    let resolve = |method: &str, tail: &str| entry(version, ty, method, tail);
                    let ctor: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                        transmute(resolve("??0", "IEAA@XZ"));
                    let dtor: unsafe extern "win64" fn(*mut Buf) =
                        transmute(resolve("??1", "UEAA@XZ"));
                    let get: unsafe extern "win64" fn(*const Buf, *mut usize) -> *mut usize =
                        transmute(resolve(
                            "?getloc@",
                            if version == 60 {
                                "QEAA?AVlocale@2@XZ"
                            } else {
                                "QEBA?AVlocale@2@XZ"
                            },
                        ));
                    let imbue: unsafe extern "win64" fn(
                        *mut Buf,
                        *mut usize,
                        *const usize,
                    ) -> *mut usize = transmute(resolve("?pubimbue@", "QEAA?AVlocale@2@AEBV32@@Z"));
                    let setg: unsafe extern "win64" fn(*mut Buf, *mut u8, *mut u8, *mut u8) =
                        transmute(resolve("?setg@", &format!("IEAAXPEA{ty}00@Z")));
                    let setp: unsafe extern "win64" fn(*mut Buf, *mut u8, *mut u8) =
                        transmute(resolve("?setp@", &format!("IEAAXPEA{ty}0@Z")));
                    let read: unsafe extern "win64" fn(*mut Buf, *mut u8, i64) -> i64 =
                        transmute(resolve("?sgetn@", &format!("QEAA_JPEA{ty}_J@Z")));
                    let write: unsafe extern "win64" fn(*mut Buf, *const u8, i64) -> i64 =
                        transmute(resolve("?sputn@", &format!("QEAA_JPEB{ty}_J@Z")));
                    let mut memory = [u64::MAX; 15];
                    let buf = object(&mut memory);
                    assert_eq!(ctor(buf), buf);
                    let slots: *const Ptr = read_field(buf, 0);
                    assert_eq!(slots.cast::<()>(), resolve("??_7", "6B@"));
                    let extra = if matches!(version, 80 | 90 | 100) {
                        8
                    } else {
                        0
                    };
                    let size = 104 + extra;
                    let first_cell: *mut *mut u8 = read_field(buf, 24 + extra);
                    assert_eq!(first_cell.cast::<u8>(), buf.cast::<u8>().add(8 + extra));
                    let locale = locale_ptr(version, buf);
                    assert!(!locale.is_null());
                    if version == 60 {
                        assert_eq!(locale.cast::<u8>(), buf.cast::<u8>().add(96));
                    } else {
                        assert_eq!(read_field::<_, *mut usize>(buf, 96 + extra), locale);
                    }
                    let mut loc_memory = [u64::MAX; 3];
                    let a = loc_memory.as_mut_ptr().cast::<u8>().add(1).cast::<usize>();
                    let b = a.add(1);
                    assert_eq!(get(buf, a), a);
                    assert_ne!(a.read_unaligned(), 0);
                    assert_eq!(a.read_unaligned(), locale.read_unaligned());
                    assert_eq!(b.read_unaligned(), usize::MAX);
                    assert_eq!(imbue(buf, b, a), b);
                    assert_eq!(b.read_unaligned(), a.read_unaligned());
                    assert_eq!(b.add(1).cast::<u8>().read_unaligned(), 0xff);
                    release(version, a);
                    release(version, b);
                    if extra != 0 {
                        let critical = mutex_cell(buf).read_unaligned();
                        assert!(!critical.is_null());
                        lock(version, buf);
                        lock(version, buf);
                        unlock(version, buf);
                        assert!(crate::sync::is_cs_locked_by_thread(
                            critical,
                            crate::teb::thread_id() as usize
                        ));
                        unlock(version, buf);
                        assert!(!crate::sync::is_cs_locked_by_thread(
                            critical,
                            crate::teb::thread_id() as usize
                        ));
                    }

                    let mut bytes = [0x80u8, 0xab, 0x12, 0x35, 0xff, 0x01, 0x02];
                    let mut dest = [0x7a; 8];
                    let mut copied = [0x55; 8];
                    let src = bytes.as_mut_ptr().add(1);
                    let dst = dest.as_mut_ptr().add(1);
                    let width = if ty == "D" { 1 } else { 2 };
                    setg(buf, src, src, src.add(3 * width));
                    setp(buf, dst, dst.add(2 * width));
                    if ty == "D" {
                        let bump: unsafe extern "win64" fn(*mut Buf) -> i32 =
                            transmute(resolve("?sbumpc@", "QEAAHXZ"));
                        let put: unsafe extern "win64" fn(*mut Buf, u8) -> i32 =
                            transmute(resolve("?sputbackc@", "QEAAHD@Z"));
                        assert_eq!(bump(buf), 0xab);
                        assert_eq!(put(buf, 0xab), 0xab);
                        assert_eq!(put(buf, 0xab), -1);
                    } else {
                        let bump: unsafe extern "win64" fn(*mut Buf) -> u16 =
                            transmute(resolve("?sbumpc@", "QEAAGXZ"));
                        let put: unsafe extern "win64" fn(*mut Buf, u16) -> u16 =
                            transmute(resolve("?sputbackc@", &format!("QEAAG{ty}@Z")));
                        assert_eq!(bump(buf), 0x12ab);
                        assert_eq!(put(buf, 0x12ab), 0x12ab);
                        assert_eq!(put(buf, 0x12ab), 0xffff);
                    }
                    assert_eq!(available(version, buf), 3);
                    assert_eq!(read(buf, copied.as_mut_ptr().add(1), 5), 3);
                    assert_eq!(&copied[1..1 + 3 * width], &bytes[1..1 + 3 * width]);
                    assert_eq!((copied[0], copied[1 + 3 * width]), (0x55, 0x55));
                    assert_eq!(write(buf, src, 3), 2);
                    assert_eq!(&dest[1..1 + 2 * width], &bytes[1..1 + 2 * width]);
                    assert_eq!((dest[0], dest[1 + 2 * width]), (0x7a, 0x7a));
                    assert_eq!(input(version, buf, ty != "D", false), -1);
                    dtor(buf);
                    assert_eq!(read_field::<_, usize>(buf, 96 + extra), 0);
                    assert_eq!(buf.cast::<u8>().sub(1).read_unaligned(), 0xff);
                    assert_eq!(buf.cast::<u8>().add(size).read_unaligned(), 0xff);
                }
            }
        }
    }

    unsafe extern "win64" fn checked(_buf: *mut Buf, dst: *mut u8, cap: usize, n: i64) -> i64 {
        if n == 6 && cap == 3 {
            dst.write_unaligned(b'!');
            1
        } else {
            0
        }
    }
    unsafe extern "win64" fn reject_sync(_buf: *mut Buf) -> i32 {
        -1
    }
    unsafe extern "win64" fn offset(
        _buf: *mut Buf,
        out: *mut Fpos,
        off: i64,
        way: i32,
        mode: i32,
    ) -> *mut Fpos {
        out.write_unaligned([off, way.into(), mode.into()]);
        out
    }

    #[test]
    fn pre_vc14_virtual_dispatch_tracks_the_extra_secure_read_slot() {
        unsafe {
            for entry in [
                checked as *const (),
                reject_sync as *const (),
                offset as *const (),
            ] {
                crate::register_native_va(entry as u64, entry as usize);
            }
            for version in VERSIONS {
                let resolve = |name: &str, tail: &str| entry(version, "D", name, tail);
                let ctor: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                    transmute(resolve("??0", "IEAA@XZ"));
                let sync: unsafe extern "win64" fn(*mut Buf) -> i32 =
                    transmute(resolve("?pubsync@", "QEAAHXZ"));
                let mut memory = [0u64; 15];
                let buf = ctor(object(&mut memory));
                let original: *const Ptr = read_field(buf, 0);
                let n = match version {
                    60 => 13,
                    80 | 90 => 14,
                    _ => 15,
                };
                let mut table = [Ptr(ptr::null()); 15];
                ptr::copy_nonoverlapping(original, table.as_mut_ptr(), n);
                table[n - 2] = Ptr(reject_sync as *const ());
                table[n - 5] = Ptr(offset as *const ());
                if n == 14 {
                    table[7] = Ptr(checked as *const ());
                }
                write_field(buf, 0, table.as_ptr());
                assert_eq!(sync(buf), -1);
                let mut output = [0u64; 4];
                let pos = output.as_mut_ptr().cast::<u8>().add(3).cast::<Fpos>();
                if version == 60 {
                    let seek: unsafe extern "win64" fn(
                        *mut Buf,
                        *mut Fpos,
                        i64,
                        i16,
                        i16,
                    ) -> *mut Fpos = transmute(resolve("?pubseekoff@", "QEAA?AV?$fpos@H@2@_JFF@Z"));
                    assert_eq!(seek(buf, pos, -0x100000003, -7, 2), pos);
                } else {
                    let seek: unsafe extern "win64" fn(
                        *mut Buf,
                        *mut Fpos,
                        i64,
                        i32,
                        i32,
                    ) -> *mut Fpos = transmute(resolve("?pubseekoff@", "QEAA?AV?$fpos@H@2@_JHH@Z"));
                    assert_eq!(seek(buf, pos, -0x100000003, -7, 2), pos);
                }
                assert_eq!(pos.read_unaligned(), [-0x100000003, -7, 2]);
                if n == 14 {
                    let read: unsafe extern "win64" fn(*mut Buf, *mut u8, usize, i64) -> i64 =
                        transmute(resolve("?_Sgetn_s@", "QEAA_JPEAD_K_J@Z"));
                    let mut bytes = [0x55; 5];
                    assert_eq!(read(buf, bytes.as_mut_ptr().add(1), 3, 6), 1);
                    assert_eq!(bytes, [0x55, b'!', 0x55, 0x55, 0x55]);
                }
                write_field(buf, 0, original);
                let delete: unsafe extern "win64" fn(*mut Buf, u32) -> *mut Buf =
                    transmute(original.read_unaligned().0);
                assert_eq!(delete(buf, 0), buf);
                assert!(locale_ptr(version, buf).is_null() || version == 60);
            }
        }
    }

    #[test]
    fn vc6_short_seek_mode_is_signed_and_fpos_is_passed_by_value() {
        unsafe extern "win64" fn seek(
            _buf: *mut Buf,
            out: *mut Fpos,
            pos: *mut Fpos,
            mode: i32,
        ) -> *mut Fpos {
            let [off, coordinate, _] = pos.read_unaligned();
            pos.write_unaligned([99, 100, 0]);
            out.write_unaligned([off, coordinate, mode as i64]);
            out
        }
        unsafe extern "win64" fn past_end(_buf: *mut Buf) -> i32 {
            -1
        }
        unsafe {
            for addr in [seek as *const (), past_end as *const ()] {
                crate::register_native_va(addr as u64, addr as usize);
            }
            for ty in ["D", "G"] {
                let resolve = |method: &str, tail: &str| entry(60, ty, method, tail);
                let ctor: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                    transmute(resolve("??0", "IEAA@XZ"));
                let dtor: unsafe extern "win64" fn(*mut Buf) = transmute(resolve("??1", "UEAA@XZ"));
                let seekpos: unsafe extern "win64" fn(
                    *mut Buf,
                    *mut Fpos,
                    *const Fpos,
                    i16,
                ) -> *mut Fpos = transmute(resolve("?pubseekpos@", "QEAA?AV?$fpos@H@2@V32@F@Z"));
                let in_avail: unsafe extern "win64" fn(*mut Buf) -> i64 =
                    transmute(resolve("?in_avail@", "QEAA_JXZ"));
                let mut storage = [0u64; 15];
                let buf = ctor(object(&mut storage));
                let mut table = [Ptr(ptr::null()); 13];
                table[9] = Ptr(seek as *const ());
                table[3] = Ptr(past_end as *const ());
                write_field(buf, 0, table.as_ptr());
                let mut raw = [0u64; 7];
                let input = raw.as_mut_ptr().cast::<u8>().add(1).cast::<Fpos>();
                let out = input.add(1);
                input.write_unaligned([0x100000018, 90, 11]);
                assert_eq!(seekpos(buf, out, input, -4), out);
                assert_eq!(out.read_unaligned(), [0x100000018, 90, -4]);
                assert_eq!(input.read_unaligned(), [0x100000018, 90, 11]);
                assert_eq!(in_avail(buf), -1);
                dtor(buf);
            }
        }
    }
}
