// Adapted from Wine 12.0-rc2 dlls/msvcp60/{ios.c,msvcp.h},
// dlls/msvcp90/{ios.c,msvcp90.h}, and
// the msvcp60, 80, 90, 100, 110 and 120 Win64 specifications.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Older basic_ostream layouts and streambuf dispatch. VC6 through VC10
//! have the virtual basic_ios directly after the vbptr. VC11 adds both a
//! vtordisp and two reserved virtual slots. VC12 keeps only the vtordisp.

use super::super as crt;
use super::{
    base, valid_span, BasicIos, Buf, Fpos, Kind, Number, Output, StreamTable, Wide, BAD, CUR, FAIL,
    OCT_HEX, OUT, UNITBUF, WEOF_U16,
};
use crate::Ptr;
use crt::{ios::legacy as ios, streambuf::legacy as buf};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

const fn offset(version: u32) -> usize {
    if version >= 110 {
        16
    } else {
        8
    }
}

pub(in crate::misc) static OLD_VBTABLE: [i32; 2] = [0, 8];

pub(in crate::misc) struct Tables<const N: usize> {
    pub(in crate::misc) char: StreamTable<N>,
    pub(in crate::misc) wide: StreamTable<N>,
    pub(in crate::misc) short: StreamTable<N>,
}

impl<const N: usize> Tables<N> {
    const fn table<const V: u32>(dst: *const StreamTable<N>, names: [&[u8]; 2]) -> StreamTable<N> {
        let mut slots = [Ptr(delete::<V> as *const ()); N];
        if V == 110 {
            slots[1] = Ptr(ios::add_vtordisp1 as *const ());
            slots[2] = Ptr(ios::add_vtordisp2 as *const ());
        }
        if V < 110 {
            StreamTable::legacy_stream(dst, 8, names, slots)
        } else {
            StreamTable::stream(dst, 16, names, slots)
        }
    }

    const fn new<const V: u32>(storage: *const Self) -> Self {
        assert!((V == 110 && N == 3) || (V != 110 && N == 1));
        let start = storage.cast::<u8>();
        Self {
            char: Self::table::<V>(
                start.wrapping_add(offset_of!(Self, char)).cast(),
                [
                    b".?AV?$basic_ostream@DU?$char_traits@D@std@@@std@@",
                    b".?AV?$basic_ios@DU?$char_traits@D@std@@@std@@",
                ],
            ),
            wide: Self::table::<V>(
                start.wrapping_add(offset_of!(Self, wide)).cast(),
                [
                    b".?AV?$basic_ostream@_WU?$char_traits@_W@std@@@std@@",
                    b".?AV?$basic_ios@_WU?$char_traits@_W@std@@@std@@",
                ],
            ),
            short: Self::table::<V>(
                start.wrapping_add(offset_of!(Self, short)).cast(),
                [
                    b".?AV?$basic_ostream@GU?$char_traits@G@std@@@std@@",
                    b".?AV?$basic_ios@GU?$char_traits@G@std@@@std@@",
                ],
            ),
        }
    }

    const fn get(&self, kind: Kind) -> *const Ptr {
        match kind {
            Kind::Char => self.char.slots.as_ptr(),
            Kind::Wide => self.wide.slots.as_ptr(),
            Kind::Short => self.short.slots.as_ptr(),
        }
    }

    fn register(&self) {
        crt::rtti::register_slots(&self.char.slots);
        crt::rtti::register_slots(&self.wide.slots);
        crt::rtti::register_slots(&self.short.slots);
    }
}

pub(in crate::misc) static V60: Tables<1> = Tables::new::<60>(&raw const V60);
pub(in crate::misc) static V80: Tables<1> = Tables::new::<80>(&raw const V80);
pub(in crate::misc) static V90: Tables<1> = Tables::new::<90>(&raw const V90);
pub(in crate::misc) static V100: Tables<1> = Tables::new::<100>(&raw const V100);
pub(in crate::misc) static V110: Tables<3> = Tables::new::<110>(&raw const V110);
pub(in crate::misc) static V120: Tables<1> = Tables::new::<120>(&raw const V120);

pub(in crate::misc) const fn vtable(version: u32, kind: Kind) -> *const Ptr {
    match version {
        60 => V60.get(kind),
        80 => V80.get(kind),
        90 => V90.get(kind),
        100 => V100.get(kind),
        110 => V110.get(kind),
        120 => V120.get(kind),
        _ => panic!("invalid legacy ostream ABI"),
    }
}

pub(in crate::misc) const fn vbtable(version: u32, kind: Kind) -> *const i32 {
    if version < 110 {
        return OLD_VBTABLE.as_ptr();
    }
    match kind {
        Kind::Char => super::CHAR_VBTABLE.as_ptr(),
        Kind::Wide => super::WIDE_VBTABLE.as_ptr(),
        Kind::Short => super::SHORT_VBTABLE.as_ptr(),
    }
}

pub(super) fn register_static_vtables() {
    V60.register();
    V80.register();
    V90.register();
    V100.register();
    V110.register();
    V120.register();
}

unsafe fn construct(version: u32, this: *mut u8, kind: Kind, most: i32) -> *mut BasicIos {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    crt::ensure_vtables_registered();
    if most != 0 {
        this.cast::<*const i32>()
            .write_unaligned(vbtable(version, kind));
    }
    let ios = base(this);
    if !ios.is_null() {
        if most != 0 {
            ios::basic_ctor(version, ios, kind);
        }
        if version >= 110 {
            let disp = (ios as usize)
                .wrapping_sub(this as usize)
                .wrapping_sub(offset(version));
            ios.cast::<i32>().sub(1).write_unaligned(disp as i32);
        }
        ios.cast::<*const Ptr>()
            .write_unaligned(vtable(version, kind));
    }
    ios
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor<const V: u32>(
    this: *mut u8,
    sb: *mut Buf,
    std: u8,
    most: i32,
) -> *mut u8 {
    ios::char_init(V, construct(V, this, Kind::Char, most), sb, std);
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor<const V: u32, const SHORT: bool>(
    this: *mut u8,
    sb: *mut Wide,
    std: u8,
    most: i32,
) -> *mut u8 {
    let kind = if SHORT { Kind::Short } else { Kind::Wide };
    ios::wide_init(V, construct(V, this, kind, most).cast(), sb, std);
    this
}

// VC6 has two explicit boolean arguments. The final most-derived
// selector occupies the fifth Win64 argument slot on the stack.
pub(in crate::misc) unsafe extern "win64" fn ctor60<const SHORT: bool>(
    this: *mut u8,
    sb: *mut Buf,
    std: u8,
    init: u8,
    most: i32,
) -> *mut u8 {
    let kind = if SHORT { Kind::Short } else { Kind::Char };
    let ios = construct(60, this, kind, most);
    if init != 0 {
        if SHORT {
            ios::wide_init(60, ios.cast(), sb.cast(), std);
        } else {
            ios::char_init(60, ios, sb, std);
        }
    }
    this
}

unsafe fn uninitialized(version: u32, this: *mut u8, kind: Kind, std: u8, most: i32) -> *mut u8 {
    let ios = construct(version, this, kind, most);
    if !ios.is_null() && std != 0 {
        ios::register_standard(version, ios);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_uninitialized<const V: u32>(
    this: *mut u8,
    _tag: i32,
    std: u8,
    most: i32,
) -> *mut u8 {
    uninitialized(V, this, Kind::Char, std, most)
}

pub(in crate::misc) unsafe extern "win64" fn wide_uninitialized<const V: u32, const SHORT: bool>(
    this: *mut u8,
    _tag: i32,
    std: u8,
    most: i32,
) -> *mut u8 {
    uninitialized(
        V,
        this,
        if SHORT { Kind::Short } else { Kind::Wide },
        std,
        most,
    )
}

pub(in crate::misc) unsafe extern "win64" fn uninitialized60<const SHORT: bool>(
    this: *mut u8,
    _tag: i32,
    most: i32,
) -> *mut u8 {
    uninitialized(
        60,
        this,
        if SHORT { Kind::Short } else { Kind::Char },
        1,
        most,
    )
}

// The single-tag compatibility constructor registers a standard stream,
// matching VC6's constructor and the default _Addit in __msvc_ostream.hpp.
pub(in crate::misc) unsafe extern "win64" fn uninitialized80<
    const WIDE: bool,
    const SHORT: bool,
>(
    this: *mut u8,
    _tag: i32,
    most: i32,
) -> *mut u8 {
    let kind = if SHORT {
        Kind::Short
    } else if WIDE {
        Kind::Wide
    } else {
        Kind::Char
    };
    uninitialized(80, this, kind, 1, most)
}

pub(in crate::misc) unsafe extern "win64" fn char_move<const V: u32>(
    this: *mut u8,
    rhs: *mut u8,
    most: i32,
) -> *mut u8 {
    if this != rhs {
        let dst = construct(V, this, Kind::Char, most);
        ios::char_init(V, dst, std::ptr::null_mut(), 0);
        ios::char_move(V, dst, base(rhs));
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_move<const V: u32, const SHORT: bool>(
    this: *mut u8,
    rhs: *mut u8,
    most: i32,
) -> *mut u8 {
    if this != rhs {
        let kind = if SHORT { Kind::Short } else { Kind::Wide };
        let dst = construct(V, this, kind, most).cast();
        ios::wide_init(V, dst, std::ptr::null_mut(), 0);
        ios::wide_move(V, dst, base(rhs).cast());
    }
    this
}

// VC6 basic_ostream<D/G> implicitly exports a copy constructor (taking the
// MSVC virtual-base hidden `most` parameter) and a copy assignment operator.
pub(in crate::misc) unsafe extern "win64" fn copy60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
    most: i32,
) -> *mut u8 {
    if this.is_null() || rhs.is_null() {
        return std::ptr::null_mut();
    }
    if std::ptr::eq(this, rhs) {
        return this;
    }
    crt::ensure_vtables_registered();
    let kind = if SHORT { Kind::Short } else { Kind::Char };
    if most != 0 {
        let src_base = base(rhs.cast_mut());
        if src_base.is_null() {
            return std::ptr::null_mut();
        }
        this.cast::<*const i32>()
            .write_unaligned(vbtable(60, kind));
        let dst_base = base(this);
        if dst_base.is_null() || ios::basic_copy60(dst_base, src_base, SHORT).is_null() {
            return std::ptr::null_mut();
        }
    }
    let dst_base = base(this);
    if !dst_base.is_null() {
        dst_base
            .cast::<*const Ptr>()
            .write_unaligned(vtable(60, kind));
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    if rhs.is_null() || std::ptr::eq(this, rhs) {
        return this;
    }
    let dst_base = base(this);
    let src_base = base(rhs.cast_mut());
    if !dst_base.is_null() && !src_base.is_null() {
        if ios::basic_assign_inner60(dst_base, src_base, SHORT).is_null() {
            return std::ptr::null_mut();
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn vbase_dtor<const V: u32>(this: *mut u8) {
    if !this.is_null() {
        let ios = this.add(offset(V));
        crt::ostream_dtor(ios);
        ios::base_dtor(V, ios.cast());
    }
}

unsafe extern "win64" fn delete<const V: u32>(ios: *mut BasicIos, flags: u32) -> *mut u8 {
    if ios.is_null() {
        return std::ptr::null_mut();
    }
    let disp = if V >= 110 {
        ios.cast::<i32>().sub(1).read_unaligned()
    } else {
        0
    };
    let obj = ios
        .cast::<u8>()
        .wrapping_offset(-(disp as isize))
        .wrapping_sub(offset(V));
    if V >= 110 {
        crt::rtti::deleting_dtor(obj.cast::<[u8; 16 + size_of::<BasicIos>()]>(), flags, |p| {
            vbase_dtor::<V>(p.cast())
        })
        .cast()
    } else {
        crt::rtti::deleting_dtor(obj.cast::<[u8; 8 + size_of::<BasicIos>()]>(), flags, |p| {
            vbase_dtor::<V>(p.cast())
        })
        .cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn stream_manip(
    this: *mut u8,
    callback: usize,
) -> *mut u8 {
    if !this.is_null() && callback != 0 {
        crate::call_guest8(callback, this as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    this
}

unsafe fn sync_failed(version: u32, ios: *mut BasicIos) -> bool {
    let sb = crt::ios_rdbuf_get(ios);
    !sb.is_null() && ios::rdstate(version, ios) == 0 && buf::pubsync(version, sb) == -1
}

pub(in crate::misc) unsafe fn flush(version: u32, this: *mut u8) -> *mut u8 {
    let ios = base(this);
    if sync_failed(version, ios) {
        ios::basic_setstate_reraise(version, ios, BAD, 0);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn flush_stream<const V: u32>(this: *mut u8) -> *mut u8 {
    flush(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn osfx<const V: u32>(this: *mut u8) {
    if ios::flags(V, base(this)) & UNITBUF != 0 {
        flush(V, this);
    }
}

pub(in crate::misc) unsafe extern "win64" fn opfx<const V: u32>(this: *mut u8) -> u8 {
    let ios = base(this);
    if ios::rdstate(V, ios) == 0 {
        flush(V, crt::ios_tie_get(ios).cast());
    }
    (ios::rdstate(V, ios) == 0) as u8
}

// These variants require the version-specific lock dispatch. VC8 and
// VC9 use a stored mutex rather than the VC10 virtual lock slots.
unsafe fn try_write(
    version: u32,
    this: *mut u8,
    operation: Output,
    write: impl FnOnce(*mut BasicIos, *mut Buf) -> bool,
) -> Option<*mut BasicIos> {
    let ios = base(this);
    if ios.is_null() {
        return None;
    }
    let locked = crt::ios_rdbuf_get(ios);
    buf::lock(version, locked);
    if ios::rdstate(version, ios) == 0 {
        let tied = base(crt::ios_tie_get(ios).cast());
        if sync_failed(version, tied) {
            if ios::exceptions(version, tied) & BAD != 0 {
                buf::unlock(version, locked);
                return Some(tied);
            }
            ios::basic_setstate_reraise(version, tied, BAD, 0);
        }
    }
    let ok = if ios::rdstate(version, ios) == 0 {
        let target = crt::ios_rdbuf_get(ios);
        !target.is_null() && write(ios, target)
    } else {
        operation == Output::Formatted
    };
    let sync_failure = ios::flags(version, ios) & UNITBUF != 0
        && crt::std_uncaught_exception() == 0
        && sync_failed(version, ios);
    buf::unlock(version, locked);
    if operation == Output::Transfer {
        ios::set_width(version, ios, 0);
    }
    (!ok || sync_failure).then_some(ios)
}

unsafe fn finish(version: u32, this: *mut u8, failed: Option<*mut BasicIos>) -> *mut u8 {
    if let Some(ios) = failed {
        ios::basic_setstate_reraise(version, ios, BAD, 0);
    }
    this
}

unsafe fn with_sentry(
    version: u32,
    this: *mut u8,
    operation: Output,
    write: impl FnOnce(*mut BasicIos, *mut Buf) -> bool,
) -> *mut u8 {
    finish(version, this, try_write(version, this, operation, write))
}

pub(in crate::misc) unsafe extern "win64" fn char_put<const V: u32>(
    this: *mut u8,
    ch: u8,
) -> *mut u8 {
    with_sentry(V, this, Output::Unformatted, |_, sb| {
        buf::sputc(V, sb, ch) != -1
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_put<const V: u32>(
    this: *mut u8,
    ch: u16,
) -> *mut u8 {
    with_sentry(V, this, Output::Unformatted, |_, sb| {
        buf::w_sputc(V, sb.cast(), ch) != WEOF_U16
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_write<const V: u32>(
    this: *mut u8,
    src: *const u8,
    n: i64,
) -> *mut u8 {
    with_sentry(V, this, Output::Unformatted, |_, sb| {
        valid_span(src, n) && buf::sputn(V, sb, src, n) == n
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_write<const V: u32>(
    this: *mut u8,
    src: *const u16,
    n: i64,
) -> *mut u8 {
    with_sentry(V, this, Output::Unformatted, |_, sb| {
        valid_span(src, n) && buf::w_sputn(V, sb.cast(), src, n) == n
    })
}

unsafe fn put_one(version: u32, sb: *mut Buf, ch: u16, wide: bool) -> bool {
    if wide {
        buf::w_sputc(version, sb.cast(), ch) != WEOF_U16
    } else {
        buf::sputc(version, sb, ch as u8) != -1
    }
}

pub(in crate::misc) unsafe extern "win64" fn transfer<const V: u32, const WIDE: bool>(
    this: *mut u8,
    src: *mut Buf,
) -> *mut u8 {
    with_sentry(V, this, Output::Transfer, |_, dst| {
        let mut ch = buf::input(V, src, WIDE, false);
        let mut any = false;
        while ch != -1 {
            if !put_one(V, dst, ch as u16, WIDE) {
                return false;
            }
            any = true;
            ch = buf::next(V, src, WIDE);
        }
        any
    })
}

pub(in crate::misc) unsafe extern "win64" fn ends<const V: u32, const WIDE: bool>(
    this: *mut u8,
) -> *mut u8 {
    if WIDE {
        wide_put::<V>(this, 0)
    } else {
        char_put::<V>(this, 0)
    }
}

pub(in crate::misc) unsafe extern "win64" fn endl<const V: u32, const WIDE: bool>(
    this: *mut u8,
) -> *mut u8 {
    if WIDE {
        wide_put::<V>(this, u16::from(b'\n'));
    } else {
        char_put::<V>(this, b'\n');
    }
    flush(V, this)
}

unsafe fn seek(version: u32, this: *mut u8, perform: impl FnOnce(*mut Buf, *mut Fpos)) -> *mut u8 {
    let ios = base(this);
    if ios::fail(version, ios) == 0 {
        let mut result = [-1, 0, 0];
        perform(crt::ios_rdbuf_get(ios), &mut result);
        // fpos<int> has four trailing padding bytes. Read only the state.
        let state = result.as_ptr().add(2).cast::<i32>().read_unaligned();
        if result[0] == -1 && result[1] == 0 && state == 0 {
            ios::basic_setstate_reraise(version, ios, FAIL, 0);
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn seekoff<const V: u32>(
    this: *mut u8,
    off: i64,
    way: i32,
) -> *mut u8 {
    seek(V, this, |sb, out| {
        buf::pubseekoff(V, sb, out, off, way, OUT);
    })
}

pub(in crate::misc) unsafe extern "win64" fn seekpos<const V: u32>(
    this: *mut u8,
    pos: *const Fpos,
) -> *mut u8 {
    seek(V, this, |sb, out| {
        buf::pubseekpos(V, sb, out, pos, OUT);
    })
}

pub(in crate::misc) unsafe extern "win64" fn tellp<const V: u32>(
    this: *mut u8,
    out: *mut Fpos,
) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    let ios = base(this);
    if ios::fail(V, ios) != 0 {
        out.write_unaligned([-1, 0, 0]);
    } else {
        buf::pubseekoff(V, crt::ios_rdbuf_get(ios), out, 0, CUR, OUT);
    }
    out
}

// VC6 through VC9 export free character, C-string and std::basic_string
// insertions. The pointer-taking and length-bearing overloads differ on
// embedded NULs and on the storage representation used by each release.
enum Text {
    Character(u16),
    Units(*const u8, usize),
}

unsafe fn print_result(
    version: u32,
    this: *mut u8,
    wide: bool,
    src: impl FnOnce() -> Option<Text>,
) -> Option<*mut BasicIos> {
    try_write(version, this, Output::Unformatted, |ios, sb| {
        let width = ios::set_width(version, ios, 0);
        let Some(text) = src() else {
            return false;
        };
        let count = match text {
            Text::Character(_) => 1,
            Text::Units(p, len) => {
                let Ok(count) = i64::try_from(len) else {
                    return false;
                };
                if wide {
                    if !valid_span(p.cast::<u16>(), count) {
                        return false;
                    }
                } else if !valid_span(p, count) {
                    return false;
                }
                count
            }
        };
        let left = ios::flags(version, ios) & 0x1c0 == 0x40;
        let fill = ios::fillch(version, ios, if wide { Kind::Wide } else { Kind::Char });
        let pad = || (0..width.saturating_sub(count)).all(|_| put_one(version, sb, fill, wide));
        if !left && !pad() {
            return false;
        }
        let success = match text {
            Text::Character(value) => put_one(version, sb, value, wide),
            Text::Units(p, _) if wide => buf::w_sputn(version, sb.cast(), p.cast(), count) == count,
            Text::Units(p, _) => buf::sputn(version, sb, p, count) == count,
        };
        success && (!left || pad())
    })
}

unsafe fn print(
    version: u32,
    this: *mut u8,
    wide: bool,
    src: impl FnOnce() -> Option<Text>,
) -> *mut u8 {
    finish(version, this, print_result(version, this, wide, src))
}

pub(in crate::misc) unsafe extern "win64" fn print_char<const V: u32>(
    this: *mut u8,
    ch: u8,
) -> *mut u8 {
    print(V, this, false, || Some(Text::Character(u16::from(ch))))
}

pub(in crate::misc) unsafe extern "win64" fn print_wide<const V: u32>(
    this: *mut u8,
    ch: u16,
) -> *mut u8 {
    print(V, this, true, || Some(Text::Character(ch)))
}

pub(in crate::misc) unsafe extern "win64" fn print_str<const V: u32>(
    this: *mut u8,
    s: *const u8,
) -> *mut u8 {
    print(V, this, false, || {
        if s.is_null() {
            return None;
        }
        let len = std::ffi::CStr::from_ptr(s.cast()).to_bytes().len();
        Some(Text::Units(s, len))
    })
}

pub(in crate::misc) unsafe extern "win64" fn print_wstr<const V: u32>(
    this: *mut u8,
    s: *const u16,
) -> *mut u8 {
    print(V, this, true, || {
        if s.is_null() {
            return None;
        }
        let mut n = 0;
        while s.add(n).read_unaligned() != 0 {
            n = n.checked_add(1)?;
            if n > isize::MAX as usize / 2 {
                return None;
            }
        }
        Some(Text::Units(s.cast(), n))
    })
}

pub(in crate::misc) unsafe extern "win64" fn print_string<const V: u32, const WIDE: bool>(
    this: *mut u8,
    s: *const u8,
) -> *mut u8 {
    print(V, this, WIDE, || {
        if s.is_null() {
            return None;
        }
        // VC6's string is pointer-based. VC8/9 put the allocator before
        // a 16-byte SSO union, whose capacity is in code units.
        let storage = s.add(8);
        let size = if V == 60 { 16 } else { 24 };
        let len = s.add(size).cast::<usize>().read_unaligned();
        let cap = s.add(size + 8).cast::<usize>().read_unaligned();
        if len > cap {
            return None;
        }
        let data = if V == 60 || cap >= if WIDE { 8 } else { 16 } {
            storage.cast::<*const u8>().read_unaligned()
        } else {
            storage
        };
        Some(Text::Units(data, len))
    })
}

// A numeric insertion is a member of its own DLL's stream object. It
// must resolve both the correct streambuf layout and the correct facet ID.
unsafe fn insert(
    version: u32,
    this: *mut u8,
    kind: Kind,
    value: impl FnOnce(*mut BasicIos) -> Number,
) -> *mut u8 {
    with_sentry(version, this, Output::Formatted, |ios, _| {
        let number = value(ios);
        if version >= 110 {
            crt::num_put::insert_version(ios, kind, number, true)
        } else {
            crt::num_put::insert_legacy(ios, kind, number, version)
        }
    })
}

// The decorated overloads have the same type signatures across all six
// runtimes. Use concrete parameter types and a separate mixed FP bridge
// in each instantiation so XMM1 and the narrow integer slots are decoded
// by the normal Win64-to-host adapter.
macro_rules! numeric_overloads {
    ($name:ident, $version:literal, $kind:ident) => {
        pub(in crate::misc) mod $name {
            use super::*;

            const V: u32 = $version;
            const KIND: Kind = Kind::$kind;

            pub(in crate::misc) unsafe extern "win64" fn signed_short(
                this: *mut u8,
                x: i16,
            ) -> *mut u8 {
                insert(V, this, KIND, |ios| {
                    let widened = if ios::flags(V, ios) & OCT_HEX != 0 {
                        i32::from(x as u16)
                    } else {
                        i32::from(x)
                    };
                    Number::Long(widened)
                })
            }

            pub(in crate::misc) unsafe extern "win64" fn unsigned_short(
                this: *mut u8,
                x: u16,
            ) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Ulong(u32::from(x)))
            }

            pub(in crate::misc) unsafe extern "win64" fn signed(this: *mut u8, x: i32) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Long(x))
            }

            pub(in crate::misc) unsafe extern "win64" fn unsigned(
                this: *mut u8,
                x: u32,
            ) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Ulong(x))
            }

            pub(in crate::misc) unsafe extern "win64" fn signed64(
                this: *mut u8,
                x: i64,
            ) -> *mut u8 {
                insert(V, this, KIND, |_| Number::I64(x))
            }

            pub(in crate::misc) unsafe extern "win64" fn unsigned64(
                this: *mut u8,
                x: u64,
            ) -> *mut u8 {
                insert(V, this, KIND, |_| Number::U64(x))
            }

            pub(in crate::misc) unsafe extern "win64" fn boolean(this: *mut u8, x: u8) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Bool(x != 0))
            }

            pub(in crate::misc) unsafe extern "win64" fn pointer(
                this: *mut u8,
                x: *const c_void,
            ) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Pointer(x))
            }

            unsafe extern "win64" fn float(this: *mut u8, x: f32) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Double(f64::from(x)))
            }
            crate::win64_bridge!(fn float(*mut u8, f32) -> *mut u8);
            pub(in crate::misc) const FLOAT: *const () = crate::bridge_entry!(float);

            unsafe extern "win64" fn double(this: *mut u8, x: f64) -> *mut u8 {
                insert(V, this, KIND, |_| Number::Double(x))
            }
            crate::win64_bridge!(fn double(*mut u8, f64) -> *mut u8);
            pub(in crate::misc) const DOUBLE: *const () = crate::bridge_entry!(double);

            unsafe extern "win64" fn long_double(this: *mut u8, x: f64) -> *mut u8 {
                insert(V, this, KIND, |_| Number::LongDouble(x))
            }
            crate::win64_bridge!(fn long_double(*mut u8, f64) -> *mut u8);
            pub(in crate::misc) const LONG_DOUBLE: *const () = crate::bridge_entry!(long_double);
        }
    }
}

numeric_overloads!(v60_char, 60, Char);
numeric_overloads!(v60_short, 60, Short);
numeric_overloads!(v80_char, 80, Char);
numeric_overloads!(v80_wide, 80, Wide);
numeric_overloads!(v80_short, 80, Short);
numeric_overloads!(v90_char, 90, Char);
numeric_overloads!(v90_wide, 90, Wide);
numeric_overloads!(v90_short, 90, Short);
numeric_overloads!(v100_char, 100, Char);
numeric_overloads!(v100_wide, 100, Wide);
numeric_overloads!(v100_short, 100, Short);
numeric_overloads!(v110_char, 110, Char);
numeric_overloads!(v110_wide, 110, Wide);
numeric_overloads!(v110_short, 110, Short);
numeric_overloads!(v120_char, 120, Char);
numeric_overloads!(v120_wide, 120, Wide);
numeric_overloads!(v120_short, 120, Short);

// Wine's VC6/VC8/VC9 narrow overloads use a temporary ostringstream.
// Microsoft STL stl/inc/complex gives the generic character algorithm,
// including widening all three separators with the imbued ctype. Keeping
// both components on the same temporary stream lets locale-installed
// num_put facets see the correct flags, precision, and streambuf ABI.
unsafe fn print_complex<const V: u32, const WIDE: bool, const SHORT: bool>(
    this: *mut u8,
    components: Option<[Number; 2]>,
) -> *mut u8 {
    use crt::stringbuf;
    let source = base(this);
    if source.is_null() {
        return this;
    }
    let Some([real, imaginary]) = components else {
        return print(V, this, WIDE, || None);
    };
    let Some(old) = buf::old(V) else {
        return print(V, this, WIDE, || None);
    };
    let kind = if SHORT {
        Kind::Short
    } else if WIDE {
        Kind::Wide
    } else {
        Kind::Char
    };
    let mut buffer = [0u8; stringbuf::size(60)];
    debug_assert!(stringbuf::size(V) <= buffer.len());
    let sb = stringbuf::construct::<V>(buffer.as_mut_ptr(), kind, std::ptr::null(), OUT);
    if sb.is_null() {
        return print(V, this, WIDE, || None);
    }
    let mut stream = [0u8; 8 + size_of::<BasicIos>()];
    let inner = if WIDE {
        wide_ctor::<V, SHORT>(stream.as_mut_ptr(), sb.cast(), 0, 1)
    } else {
        char_ctor::<V>(stream.as_mut_ptr(), sb.cast(), 0, 1)
    };
    let temp = base(inner);
    let mut previous = 0usize;
    let imbued = !ios::basic_imbue::<V>(temp, &mut previous, ios::raw_locale(V, source)).is_null();
    if imbued {
        old.locale_dtor(&mut previous);
        ios::set_flags::<V>(temp, ios::flags(V, source));
        ios::set_precision::<V>(temp, ios::precision(V, source));
        let separator = |c: u8| {
            if WIDE {
                print_wide::<V>(inner, ios::wide_widen::<V, SHORT>(source.cast(), c));
            } else {
                print_char::<V>(inner, ios::char_widen::<V>(source, c));
            }
        };
        separator(b'(');
        insert(V, inner, kind, |_| real);
        separator(b',');
        insert(V, inner, kind, |_| imaginary);
        separator(b')');
    }
    let mut result = [0u8; 40];
    let text = if !imbued || ios::fail(V, temp) != 0 {
        std::ptr::null_mut()
    } else if WIDE {
        stringbuf::wide_str_get::<V>(sb, result.as_mut_ptr())
    } else {
        stringbuf::char_str_get::<V>(sb, result.as_mut_ptr())
    };
    vbase_dtor::<V>(inner);
    stringbuf::char_dtor::<V>(sb);
    if text.is_null() {
        return print(V, this, WIDE, || None);
    }

    // Format width and fill once for the complete "(real,imaginary)"
    // field. Free the owning string before raising a masked output error.
    let unit = if WIDE { 2 } else { 1 };
    let failed = print_result(V, this, WIDE, || {
        Some(Text::Units(old.unit_ptr(text, unit), old.string_len(text)))
    });
    old.destroy_units(text, unit);
    finish(V, this, failed)
}

pub(in crate::misc) unsafe extern "win64" fn complex_float<
    const V: u32,
    const WIDE: bool,
    const SHORT: bool,
>(
    this: *mut u8,
    value: *const [f32; 2],
) -> *mut u8 {
    let components =
        (!value.is_null()).then(|| value.read_unaligned().map(|x| Number::Double(f64::from(x))));
    print_complex::<V, WIDE, SHORT>(this, components)
}

pub(in crate::misc) unsafe extern "win64" fn complex_double<
    const V: u32,
    const WIDE: bool,
    const SHORT: bool,
    const LONG: bool,
>(
    this: *mut u8,
    value: *const [f64; 2],
) -> *mut u8 {
    // Microsoft long double has binary64 storage but a separate num_put slot.
    let components = (!value.is_null()).then(|| {
        value.read_unaligned().map(|x| {
            if LONG {
                Number::LongDouble(x)
            } else {
                Number::Double(x)
            }
        })
    });
    print_complex::<V, WIDE, SHORT>(this, components)
}

#[cfg(test)]
mod tests {
    use super::super::tests::fp_insert;
    use super::*;
    use std::mem::transmute;

    const CHAR: &str = "?$basic_ostream@DU?$char_traits@D@std@@@std@@";

    fn lookup(version: u32, name: &str) -> *const () {
        let dll = format!("msvcp{version}.dll");
        crate::lookup(&dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    unsafe fn construct_registered<const V: u32>(this: *mut u8, sb: *mut Buf, k: &str) {
        let ty = format!("?$basic_ostream@{k}U?$char_traits@{k}@std@@@std@@");
        if V == 60 {
            let name =
                format!("??0{ty}QEAA@PEAV?$basic_streambuf@{k}U?$char_traits@{k}@std@@@1@_N1@Z");
            let create: unsafe extern "win64" fn(*mut u8, *mut Buf, u8, u8, i32) -> *mut u8 =
                transmute(lookup(V, &name));
            assert_eq!(create(this, sb, 0, 1, 1), this);
        } else {
            let name =
                format!("??0{ty}QEAA@PEAV?$basic_streambuf@{k}U?$char_traits@{k}@std@@@1@_N@Z");
            let create: unsafe extern "win64" fn(*mut u8, *mut Buf, u8, i32) -> *mut u8 =
                transmute(lookup(V, &name));
            assert_eq!(create(this, sb, 0, 1), this);
        }
        assert_eq!(
            this.cast::<*const ()>().read_unaligned(),
            lookup(V, &format!("??_8{ty}7B@"))
        );
        let base_offset = if V < 110 { 8 } else { 16 };
        assert_eq!(base(this).cast::<u8>(), this.add(base_offset));
        assert_eq!(
            base(this).cast::<*const ()>().read_unaligned(),
            lookup(V, &format!("??_7{ty}6B@"))
        );
        if V >= 110 {
            assert_eq!(this.add(12).cast::<i32>().read_unaligned(), 0);
        }
        assert_eq!(ios::rdstate(V, base(this)), 0);
    }

    unsafe fn verify_output<const V: u32>() {
        type Put = unsafe extern "win64" fn(*mut u8, u8) -> *mut u8;
        type Write = unsafe extern "win64" fn(*mut u8, *const u8, i64) -> *mut u8;
        type Seek = unsafe extern "win64" fn(*mut u8, i64, i32) -> *mut u8;
        type Tell = unsafe extern "win64" fn(*mut u8, *mut Fpos) -> *mut Fpos;
        let put: Put = transmute(lookup(V, &format!("?put@{CHAR}QEAAAEAV12@D@Z")));
        let write: Write = transmute(lookup(V, &format!("?write@{CHAR}QEAAAEAV12@PEBD_J@Z")));
        let dir = if V == 60 {
            "W4seekdir@ios_base@2@"
        } else {
            "H"
        };
        let seek: Seek = transmute(lookup(V, &format!("?seekp@{CHAR}QEAAAEAV12@_J{dir}@Z")));
        let tell: Tell = transmute(lookup(V, &format!("?tellp@{CHAR}QEAA?AV?$fpos@H@2@XZ")));
        let destroy: unsafe extern "win64" fn(*mut u8) =
            transmute(lookup(V, &format!("??_D{CHAR}QEAAXXZ")));
        let mut storage = [0x72u8; 114];
        let sb = buf::char_ctor::<V>(storage.as_mut_ptr().add(1).cast());
        let mut out = [0xa5u8; 6];
        let first = out.as_mut_ptr().add(1);
        buf::char_setp::<V>(sb, first, first.add(4));
        let mut stream = [0xadu8; 114];
        let this = stream.as_mut_ptr().add(1);
        construct_registered::<V>(this, sb, "D");
        assert_eq!(put(this, b'a'), this);
        assert_eq!(write(this, b"bc".as_ptr(), 2), this);
        assert_eq!(ios::rdstate(V, base(this)), 0);
        assert_eq!(write(this, b"de".as_ptr(), 2), this);
        assert_eq!(ios::rdstate(V, base(this)), BAD);
        assert_eq!(&out, b"\xa5abcd\xa5");
        ios::basic_clear::<V>(base(this), 0);
        let mut pos = [0xeeu8; 26];
        let result = pos.as_mut_ptr().add(1).cast::<Fpos>();
        assert_eq!(tell(this, result), result);
        assert_eq!(result.read_unaligned()[0], -1);
        assert_eq!((pos[0], pos[25]), (0xee, 0xee));
        assert_eq!(seek(this, 1 << 38, 0), this);
        assert_eq!(ios::rdstate(V, base(this)), FAIL);
        destroy(this);
        buf::dtor::<V>(sb);
        let buflen = if matches!(V, 80 | 90 | 100) { 112 } else { 104 };
        assert_eq!((storage[0], storage[1 + buflen]), (0x72, 0x72));
        assert_eq!((stream[0], stream[1 + offset(V) + 96]), (0xad, 0xad));
    }

    #[test]
    fn older_ostream_registrations_respect_layout_and_fail_partial_writes_and_seeks() {
        unsafe {
            verify_output::<60>();
            verify_output::<80>();
            verify_output::<90>();
            verify_output::<100>();
            verify_output::<110>();
            verify_output::<120>();
        }
    }

    unsafe fn verify_numeric<const V: u32>() {
        let mut storage = [0u8; 114];
        let sb = buf::char_ctor::<V>(storage.as_mut_ptr().add(1).cast());
        let mut out = [0u8; 32];
        let first = out.as_mut_ptr();
        buf::char_setp::<V>(sb, first, first.add(out.len()));
        let mut stream = [0u8; 114];
        let this = stream.as_mut_ptr().add(1);
        construct_registered::<V>(this, sb, "D");
        let short: unsafe extern "win64" fn(*mut u8, i16) -> *mut u8 =
            transmute(lookup(V, &format!("??6{CHAR}QEAAAEAV01@F@Z")));
        ios::set_flags::<V>(base(this), 0x801);
        ios::set_width(V, base(this), 6);
        assert_eq!(short(this, -1), this);
        assert_eq!(ios::width(V, base(this)), 0);
        assert_eq!(&out[..6], b"  ffff");
        ios::set_flags::<V>(base(this), 0x201);
        for (code, value) in [("M", -2.5), ("N", 3.25), ("O", 4.5)] {
            let f = lookup(V, &format!("??6{CHAR}QEAAAEAV01@{code}@Z"));
            assert_eq!(fp_insert(f, this, value, code == "M"), this);
        }
        assert_eq!(ios::rdstate(V, base(this)), 0);
        assert_eq!(&out[6..17], b"-2.53.254.5");
        vbase_dtor::<V>(this);
        buf::dtor::<V>(sb);

        for k in ["G", "_W"] {
            if V == 60 && k == "_W" {
                continue;
            }
            let ty = format!("?$basic_ostream@{k}U?$char_traits@{k}@std@@@std@@");
            let sb = if k == "G" {
                buf::short_ctor::<V>(storage.as_mut_ptr().add(1).cast())
            } else {
                buf::wide_ctor::<V>(storage.as_mut_ptr().add(1).cast())
            };
            let mut out = [0xacu8; 10];
            let first = out.as_mut_ptr().add(1).cast::<u16>();
            buf::wide_setp::<V>(sb, first, first.add(4));
            construct_registered::<V>(this, sb.cast(), k);
            let put: unsafe extern "win64" fn(*mut u8, u16) -> *mut u8 =
                transmute(lookup(V, &format!("?put@{ty}QEAAAEAV12@{k}@Z")));
            let number: unsafe extern "win64" fn(*mut u8, u32) -> *mut u8 =
                transmute(lookup(V, &format!("??6{ty}QEAAAEAV01@I@Z")));
            assert_eq!(put(this, 0x3c0), this);
            assert_eq!(number(this, 123), this);
            assert_eq!(ios::rdstate(V, base(this)), 0);
            assert_eq!(out, [0xac, 0xc0, 3, b'1', 0, b'2', 0, b'3', 0, 0xac]);
            vbase_dtor::<V>(this);
            buf::dtor::<V>(sb.cast());
        }
    }

    #[test]
    fn legacy_numeric_insertions_use_their_streambuf_layout_and_mixed_fp_slots() {
        unsafe {
            verify_numeric::<60>();
            verify_numeric::<80>();
            verify_numeric::<90>();
            verify_numeric::<100>();
            verify_numeric::<110>();
            verify_numeric::<120>();
        }
    }

    unsafe fn verify_strings<const V: u32>(old: crt::locale::legacy::Old) {
        type Print = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
        let mut storage = [0u8; 114];
        let sb = buf::char_ctor::<V>(storage.as_mut_ptr().add(1).cast());
        let mut out = [0xacu8; 16];
        let first = out.as_mut_ptr();
        buf::char_setp::<V>(sb, first, first.add(out.len()));
        let mut stream = [0u8; 114];
        let this = stream.as_mut_ptr().add(1);
        construct_registered::<V>(this, sb, "D");
        let c_string: Print = transmute(lookup(
            V,
            if V == 60 {
                "??6std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@0@AEAV10@PEBD@Z"
            } else {
                "??$?6U?$char_traits@D@std@@@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@0@AEAV10@PEBD@Z"
            },
        ));
        let string:Print=transmute(lookup(V,"??$?6DU?$char_traits@D@std@@V?$allocator@D@1@@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@0@AEAV10@AEBV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@0@@Z"));
        let mut bytes = [0u8; 42];
        let data = bytes.as_mut_ptr().add(1);
        let chars = b"a\0b\0";
        assert_eq!(old.string_write(data, chars.as_ptr(), 3), data);
        crt::ios_fill_set(base(this), b'*');
        ios::set_width(V, base(this), 5);
        assert_eq!(string(this, data), this);
        assert_eq!(c_string(this, chars.as_ptr()), this);
        assert_eq!(&out[..7], b"**a\0ba\xac");
        assert_eq!(ios::width(V, base(this)), 0);
        assert_eq!(ios::rdstate(V, base(this)), 0);
        old.string_dtor(data);
        vbase_dtor::<V>(this);
        buf::dtor::<V>(sb);
    }

    #[test]
    fn old_string_insertions_distinguish_embedded_nuls_from_terminators() {
        use crt::locale::legacy::Old;
        unsafe {
            verify_strings::<60>(Old::V60);
            verify_strings::<80>(Old::V80);
            verify_strings::<90>(Old::V90);
        }
    }

    unsafe extern "win64" fn refuse_sync(_this: *mut Buf) -> i32 {
        -1
    }

    unsafe fn verify_free_flush<const V: u32>() {
        let callback = refuse_sync as *const ();
        crate::register_native_va(callback as u64, callback as usize);
        for k in ["D", "G", "_W"] {
            if V == 60 && k == "_W" {
                continue;
            }
            let mut storage = [0u8; 114];
            let p = storage.as_mut_ptr().add(1);
            let sb = match k {
                "D" => buf::char_ctor::<V>(p.cast()),
                "G" => buf::short_ctor::<V>(p.cast()).cast(),
                _ => buf::wide_ctor::<V>(p.cast()).cast(),
            };
            let mut stream = [0u8; 114];
            let this = stream.as_mut_ptr().add(1);
            construct_registered::<V>(this, sb, k);
            let flush: unsafe extern "win64" fn(*mut u8) -> *mut u8 = transmute(lookup(
                V,
                &format!(
                    "?flush@std@@YAAEAV?$basic_ostream@{k}U?$char_traits@{k}@std@@@1@AEAV21@@Z"
                ),
            ));
            assert_eq!(flush(this), this);
            assert_eq!(ios::rdstate(V, base(this)), 0);
            let original = sb.cast::<*const Ptr>().read_unaligned();
            let count = if V == 60 {
                13
            } else if V < 100 {
                14
            } else {
                15
            };
            let mut slots = [Ptr(std::ptr::null()); 15];
            std::ptr::copy_nonoverlapping(original, slots.as_mut_ptr(), count);
            slots[count - 2] = Ptr(callback);
            sb.cast::<*const Ptr>().write_unaligned(slots.as_ptr());
            assert_eq!(flush(this), this);
            assert_eq!(ios::rdstate(V, base(this)), BAD);
            sb.cast::<*const Ptr>().write_unaligned(original);
            vbase_dtor::<V>(this);
            buf::dtor::<V>(sb);
        }
    }

    #[test]
    fn free_flush_manipulators_propagate_sync_failure_for_all_three_characters() {
        unsafe {
            verify_free_flush::<60>();
            verify_free_flush::<80>();
            verify_free_flush::<90>();
            verify_free_flush::<100>();
            verify_free_flush::<110>();
        }
    }

    #[test]
    fn vc6_ordinary_ctor_separates_the_explicit_init_flag_and_hidden_most_derived_argument() {
        unsafe {
            type Create = unsafe extern "win64" fn(*mut u8, *mut Buf, u8, u8, i32) -> *mut u8;
            type Uninit = unsafe extern "win64" fn(*mut u8, i32, i32) -> *mut u8;
            let create: Create = transmute(lookup(
                60,
                &format!("??0{CHAR}QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z"),
            ));
            let uninit: Uninit =
                transmute(lookup(60, &format!("??0{CHAR}QEAA@W4_Uninitialized@1@@Z")));
            let mut stream = [0xbbu8; 138];
            let this = stream.as_mut_ptr().add(1);
            let table = [0, 40];
            this.cast::<*const i32>().write_unaligned(table.as_ptr());
            let embedded = this.add(40).cast::<BasicIos>();
            ios::basic_ctor(60, embedded, Kind::Char);
            ios::char_init(60, embedded, std::ptr::null_mut(), 0);
            ios::set_width(60, embedded, 23);
            assert_eq!(create(this, std::ptr::null_mut(), 0, 0, 0), this);
            assert_eq!(base(this), embedded);
            assert_eq!(ios::width(60, embedded), 23);
            assert_eq!(ios::rdstate(60, embedded), BAD);
            ios::base_dtor(60, embedded);
            assert_eq!(uninit(this, 0, 1), this);
            assert_eq!(base(this), this.add(8).cast());
            assert!((1..=8).contains(&crt::read_field::<_, usize>(base(this), 64)));
            vbase_dtor::<60>(this);
            assert_eq!((stream[0], stream[137]), (0xbb, 0xbb));
        }
    }

    unsafe fn verify_complex<const V: u32>() {
        type Float = unsafe extern "win64" fn(*mut u8, *const [f32; 2]) -> *mut u8;
        type Double = unsafe extern "win64" fn(*mut u8, *const [f64; 2]) -> *mut u8;
        let mut storage = [0u8; 114];
        let mut stream = [0u8; 114];
        let this = stream.as_mut_ptr().add(1);
        for k in ["D", "G", "_W"] {
            if V == 60 && k == "_W" {
                continue;
            }
            let p = storage.as_mut_ptr().add(1);
            let sb = match k {
                "D" => buf::char_ctor::<V>(p.cast()),
                "G" => buf::short_ctor::<V>(p.cast()).cast(),
                _ => buf::wide_ctor::<V>(p.cast()).cast(),
            };
            construct_registered::<V>(this, sb, k);
            if k == "D" {
                crt::ios_fill_set(base(this), b'#');
            } else {
                crt::ios_w_fill_set(base(this).cast(), u16::from(b'#'));
            }
            for t in ["M", "N", "O"] {
                let target=format!("YAAEAV?$basic_ostream@{k}U?$char_traits@{k}@std@@@0@AEAV10@AEBV?$complex@{t}@0@@Z");
                let mut names = if V == 60 {
                    vec![
                        format!("??$?6{k}U?$char_traits@{k}@std@@{t}@std@@{target}"),
                        format!("??6std@@{target}"),
                    ]
                } else {
                    vec![format!("??$?6{t}{k}U?$char_traits@{k}@std@@@std@@{target}")]
                };
                for name in names.drain(..) {
                    let mut out = [0xaau8; 34];
                    let data = out.as_mut_ptr().add(1);
                    if k == "D" {
                        buf::char_setp::<V>(sb, data, data.add(16));
                    } else {
                        buf::wide_setp::<V>(sb.cast(), data.cast(), data.add(32).cast());
                    }
                    let mut value = [0x77u8; 18];
                    let fields = value.as_mut_ptr().add(1);
                    ios::set_width(V, base(this), 14);
                    if t == "M" {
                        fields.cast::<[f32; 2]>().write_unaligned([1.25, -2.5]);
                        let print: Float = transmute(lookup(V, &name));
                        assert_eq!(print(this, fields.cast()), this);
                    } else {
                        fields.cast::<[f64; 2]>().write_unaligned([1.25, -2.5]);
                        let print: Double = transmute(lookup(V, &name));
                        assert_eq!(print(this, fields.cast()), this);
                    }
                    assert_eq!(ios::rdstate(V, base(this)), 0, "{name}");
                    assert_eq!(ios::width(V, base(this)), 0);
                    let expected = b"###(1.25,-2.5)";
                    if k == "D" {
                        assert_eq!(&out[1..15], expected, "{name}");
                        assert_eq!(out[15], 0xaa);
                    } else {
                        for (i, &byte) in expected.iter().enumerate() {
                            assert_eq!(
                                data.cast::<u16>().add(i).read_unaligned(),
                                u16::from(byte),
                                "{name}"
                            );
                        }
                        assert_eq!(out[29], 0xaa);
                    }
                    assert_eq!((out[0], out[33]), (0xaa, 0xaa));
                }
            }
            if k == "D" {
                let mut small = [0u8; 3];
                buf::char_setp::<V>(sb, small.as_mut_ptr(), small.as_mut_ptr().add(3));
                complex_float::<V, false, false>(this, &[1.25, -2.5]);
                assert_eq!(&small, b"(1.");
                assert_eq!(ios::rdstate(V, base(this)), BAD);
            }
            vbase_dtor::<V>(this);
            buf::dtor::<V>(sb);
        }
    }

    #[test]
    fn old_complex_overloads_format_through_a_temporary_stream_and_pad_the_whole_field() {
        unsafe {
            verify_complex::<60>();
            verify_complex::<80>();
            verify_complex::<90>();
        }
    }

    #[test]
    fn vc6_template_aliases_preserve_high_characters_and_stop_at_nul() {
        unsafe {
            type Byte = unsafe extern "win64" fn(*mut u8, u8) -> *mut u8;
            type StringPtr = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
            let mut storage = [0u8; 104];
            let mut stream = [0u8; 104];
            let this = stream.as_mut_ptr();
            let sb = buf::char_ctor::<60>(storage.as_mut_ptr().cast());
            construct_registered::<60>(this, sb, "D");
            let mut bytes = [0xadu8; 8];
            let start = bytes.as_mut_ptr().add(1);
            buf::char_setp::<60>(sb, start, start.add(6));
            let prefix="??$?6DU?$char_traits@D@std@@@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@0@AEAV10@";
            for k in ["C", "D", "E"] {
                let byte: Byte = transmute(lookup(60, &format!("{prefix}{k}@Z")));
                let string: StringPtr = transmute(lookup(60, &format!("{prefix}PEB{k}@Z")));
                assert_eq!(byte(this, 0xe0), this);
                assert_eq!(string(this, b"X\0Y\0".as_ptr()), this);
            }
            assert_eq!(&bytes, b"\xad\xe0X\xe0X\xe0X\xad");
            assert_eq!(ios::rdstate(60, base(this)), 0);
            vbase_dtor::<60>(this);
            buf::dtor::<60>(sb);
        }
    }

    #[test]
    fn vc8_single_tag_ctors_register_the_virtual_base_without_allocating_a_buffer() {
        unsafe {
            type Create = unsafe extern "win64" fn(*mut u8, i32, i32) -> *mut u8;
            for k in ["D", "G", "_W"] {
                let ty = format!("?$basic_ostream@{k}U?$char_traits@{k}@std@@@std@@");
                let create: Create =
                    transmute(lookup(80, &format!("??0{ty}QEAA@W4_Uninitialized@1@@Z")));
                let mut stream = [0xadu8; 106];
                let this = stream.as_mut_ptr().add(1);
                assert_eq!(create(this, 0, 1), this);
                assert_eq!(base(this).cast::<u8>(), this.add(8));
                assert!(crt::ios_rdbuf_get(base(this)).is_null());
                assert!((1..=8).contains(&crt::read_field::<_, usize>(base(this), 8)));
                vbase_dtor::<80>(this);
                assert_eq!((stream[0], stream[105]), (0xad, 0xad));
            }
        }
    }

    #[test]
    fn vc6_ostream_copy_ctor_and_assign_preserve_state_and_honor_most_derived() {
        unsafe {
            type CopyCtor = unsafe extern "win64" fn(*mut u8, *const u8, i32) -> *mut u8;
            type Assign = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
            for (k, short) in [("D", false), ("G", true)] {
                let ty = format!("?$basic_ostream@{k}U?$char_traits@{k}@std@@@std@@");
                let copy_ctor: CopyCtor = transmute(lookup(60, &format!("??0{ty}QEAA@AEBV01@@Z")));
                let copy_assign: Assign =
                    transmute(lookup(60, &format!("??4{ty}QEAAAEAV01@AEBV01@@Z")));
                let expected_vt = lookup(60, &format!("??_7{ty}6B@"));
                assert!(copy_ctor(std::ptr::null_mut(), std::ptr::null(), 1).is_null());
                assert!(copy_assign(std::ptr::null_mut(), std::ptr::null()).is_null());

                let mut sb_mem = [0u8; 106];
                let sb = if short {
                    buf::short_ctor::<60>(sb_mem.as_mut_ptr().add(1).cast()).cast()
                } else {
                    buf::char_ctor::<60>(sb_mem.as_mut_ptr().add(1).cast())
                };
                let mut src_mem = [0xbau8; 106];
                let mut dst_mem = [0xdcu8; 106];
                let mut sub_mem = [0xefu8; 160];
                let src = src_mem.as_mut_ptr().add(1);
                let dst = dst_mem.as_mut_ptr().add(1);
                let sub = sub_mem.as_mut_ptr().add(1);
                construct_registered::<60>(src, sb, k);
                ios::set_width(60, base(src), 19);
                ios::set_precision::<60>(base(src), 4);
                ios::basic_setstate_reraise(60, base(src), FAIL, 0);

                assert_eq!(copy_ctor(dst, src, 1), dst);
                assert_eq!(base(dst).cast::<u8>(), dst.add(8));
                assert_eq!(crt::read_field::<_, *const ()>(base(dst), 0), expected_vt);
                assert_eq!(ios::width(60, base(dst)), 19);
                assert_eq!(ios::precision(60, base(dst)), 4);
                assert_eq!(ios::rdstate(60, base(dst)), FAIL);
                assert_eq!(crt::ios_rdbuf_get(base(dst)), sb);

                let custom_vb = [0i32, 48];
                crt::write_field(sub, 0, custom_vb.as_ptr());
                let sub_ios = sub.add(48).cast::<BasicIos>();
                let kind = if short { Kind::Short } else { Kind::Char };
                ios::basic_ctor(60, sub_ios, kind);
                ios::set_width(60, sub_ios, 55);
                assert_eq!(copy_ctor(sub, src, 0), sub);
                assert_eq!(base(sub), sub_ios);
                assert_eq!(ios::width(60, sub_ios), 55);
                assert_eq!(crt::read_field::<_, *const ()>(sub_ios, 0), expected_vt);

                assert_eq!(copy_assign(sub, std::ptr::null()), sub);
                assert_eq!(copy_assign(sub, sub), sub);
                assert_eq!(copy_assign(sub, src), sub);
                assert_eq!(ios::width(60, sub_ios), 19);
                assert_eq!(ios::precision(60, sub_ios), 4);
                assert_eq!(ios::rdstate(60, sub_ios), FAIL);

                vbase_dtor::<60>(src);
                vbase_dtor::<60>(dst);
                ios::base_dtor(60, sub_ios);
                buf::dtor::<60>(sb);
                assert_eq!((src_mem[0], src_mem[105]), (0xba, 0xba));
                assert_eq!((dst_mem[0], dst_mem[105]), (0xdc, 0xdc));
            }
        }
    }
}
