// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c and msvcp90.h for
// _MSVCP_VER=60..140, dlls/msvcp140/msvcp140.spec and dlls/msvcp_win/msvcp_win.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC x64 basic_istream and basic_iostream. The virtual basic_ios is
//! located via vbptr, including on a derived class with its own layout.

pub(in crate::misc) mod extraction;
pub(in crate::misc) mod legacy;

use super::locale::Kind;
use super::num_get::{self, Output};
use super::rtti::{self, IostreamTable, StreamTable};
use super::{
    ctype, ios, read_field, streambuf as sb, write_field, BasicIos, BasicIosW,
    BasicStreambuf as Buf, BasicStreambufW as Wide,
};
use crate::Ptr;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;

const EOF: i32 = 1;
const FAIL: i32 = 2;
const BAD: i32 = 4;
const SKIPWS: i32 = 1;
const SPACE_OR_BLANK: u16 = 0x08 | 0x40;
const END: i32 = -1;
const COUNT: usize = 8;
const INPUT: usize = 0x18;
const DUPLEX: usize = 0x20;
const INPUT_SIZE: usize = INPUT + size_of::<BasicIos>();
const DUPLEX_SIZE: usize = DUPLEX + size_of::<BasicIos>();
type Fpos = [i64; 3];

const _: () = {
    assert!(INPUT_SIZE == 0x78 && DUPLEX_SIZE == 0x80);
    assert!(size_of::<BasicIos>() == size_of::<BasicIosW>());
    assert!(offset_of!(BasicIos, mystrbuf) == offset_of!(BasicIosW, mystrbuf));
    assert!(offset_of!(BasicIos, tiestr) == offset_of!(BasicIosW, tiestr));
    assert!(offset_of!(BasicIos, fmtfl) == offset_of!(BasicIosW, fmtfl));
    assert!(offset_of!(Buf, plocale) == offset_of!(Wide, plocale));
};

pub(super) const CHAR_NAMES: [&[u8]; 4] = [
    b".?AV?$basic_iostream@DU?$char_traits@D@std@@@std@@",
    b".?AV?$basic_istream@DU?$char_traits@D@std@@@std@@",
    b".?AV?$basic_ostream@DU?$char_traits@D@std@@@std@@",
    b".?AV?$basic_ios@DU?$char_traits@D@std@@@std@@",
];
pub(super) const WIDE_NAMES: [&[u8]; 4] = [
    b".?AV?$basic_iostream@_WU?$char_traits@_W@std@@@std@@",
    b".?AV?$basic_istream@_WU?$char_traits@_W@std@@@std@@",
    b".?AV?$basic_ostream@_WU?$char_traits@_W@std@@@std@@",
    b".?AV?$basic_ios@_WU?$char_traits@_W@std@@@std@@",
];
pub(super) const SHORT_NAMES: [&[u8]; 4] = [
    b".?AV?$basic_iostream@GU?$char_traits@G@std@@@std@@",
    b".?AV?$basic_istream@GU?$char_traits@G@std@@@std@@",
    b".?AV?$basic_ostream@GU?$char_traits@G@std@@@std@@",
    b".?AV?$basic_ios@GU?$char_traits@G@std@@@std@@",
];

static CHAR_TABLE: StreamTable = StreamTable::stream(
    &raw const CHAR_TABLE,
    INPUT as u32,
    [CHAR_NAMES[1], CHAR_NAMES[3]],
    [Ptr(delete_input as *const ())],
);
static WIDE_TABLE: StreamTable = StreamTable::stream(
    &raw const WIDE_TABLE,
    INPUT as u32,
    [WIDE_NAMES[1], WIDE_NAMES[3]],
    [Ptr(delete_input as *const ())],
);
static SHORT_TABLE: StreamTable = StreamTable::stream(
    &raw const SHORT_TABLE,
    INPUT as u32,
    [SHORT_NAMES[1], SHORT_NAMES[3]],
    [Ptr(delete_input as *const ())],
);
static IO_CHAR_TABLE: IostreamTable = IostreamTable::iostream(
    &raw const IO_CHAR_TABLE,
    CHAR_NAMES,
    [Ptr(delete_duplex as *const ())],
);
static IO_WIDE_TABLE: IostreamTable = IostreamTable::iostream(
    &raw const IO_WIDE_TABLE,
    WIDE_NAMES,
    [Ptr(delete_duplex as *const ())],
);
static IO_SHORT_TABLE: IostreamTable = IostreamTable::iostream(
    &raw const IO_SHORT_TABLE,
    SHORT_NAMES,
    [Ptr(delete_duplex as *const ())],
);
pub(in crate::misc) const CHAR_VTABLE: *const Ptr = CHAR_TABLE.slots.as_ptr();
pub(in crate::misc) const WIDE_VTABLE: *const Ptr = WIDE_TABLE.slots.as_ptr();
pub(in crate::misc) const SHORT_VTABLE: *const Ptr = SHORT_TABLE.slots.as_ptr();
pub(in crate::misc) const IO_CHAR_VTABLE: *const Ptr = IO_CHAR_TABLE.slots.as_ptr();
pub(in crate::misc) const IO_WIDE_VTABLE: *const Ptr = IO_WIDE_TABLE.slots.as_ptr();
pub(in crate::misc) const IO_SHORT_VTABLE: *const Ptr = IO_SHORT_TABLE.slots.as_ptr();

pub(super) static CHAR_VBTABLE: [i32; 2] = super::ISTREAM_VBTABLE;
pub(super) static WIDE_VBTABLE: [i32; 2] = [0, INPUT as i32];
static SHORT_VBTABLE: [i32; 2] = [0, INPUT as i32];
static IO_WIDE_IN: [i32; 2] = [0, DUPLEX as i32];
static IO_WIDE_OUT: [i32; 2] = [0, DUPLEX as i32 - 0x10];
pub(in crate::misc) const CHAR_VB: *const i32 = CHAR_VBTABLE.as_ptr();
pub(in crate::misc) const WIDE_VB: *const i32 = WIDE_VBTABLE.as_ptr();
pub(in crate::misc) const SHORT_VB: *const i32 = SHORT_VBTABLE.as_ptr();
pub(in crate::misc) const IO_CHAR_VB1: *const i32 = super::IOSTREAM_IN_VBTABLE.as_ptr();
pub(in crate::misc) const IO_CHAR_VB2: *const i32 = super::IOSTREAM_OUT_VBTABLE.as_ptr();
pub(in crate::misc) const IO_WIDE_VB1: *const i32 = IO_WIDE_IN.as_ptr();
pub(in crate::misc) const IO_WIDE_VB2: *const i32 = IO_WIDE_OUT.as_ptr();

pub(super) fn register_static_vtables() {
    legacy::register_static_vtables();
    for slots in [
        &CHAR_TABLE.slots,
        &WIDE_TABLE.slots,
        &SHORT_TABLE.slots,
        &IO_CHAR_TABLE.slots,
        &IO_WIDE_TABLE.slots,
        &IO_SHORT_TABLE.slots,
    ] {
        rtti::register_slots(slots);
    }
}

unsafe fn base_of(this: *mut u8) -> *mut BasicIos {
    if this.is_null() {
        ptr::null_mut()
    } else {
        super::stream_ios(this)
    }
}

pub(in crate::misc) unsafe extern "win64" fn gcount(this: *const u8) -> i64 {
    if this.is_null() {
        0
    } else {
        read_field(this, COUNT)
    }
}

unsafe fn count(this: *mut u8, n: i64) {
    if !this.is_null() {
        write_field(this, COUNT, n);
    }
}

enum Init {
    Buffer(*mut Buf, u8),
    NoInit,
    Uninitialized,
    Move(*mut u8),
}

unsafe fn construct(this: *mut u8, kind: Kind, duplex: bool, most: i32, init: Init) -> *mut u8 {
    if this.is_null() {
        return this;
    }
    super::ensure_vtables_registered();
    let offset = if duplex { DUPLEX } else { INPUT };
    let (primary, secondary, vptr) = match (duplex, kind) {
        (false, Kind::Char) => (CHAR_VB, ptr::null(), CHAR_VTABLE),
        (false, Kind::Wide) => (WIDE_VB, ptr::null(), WIDE_VTABLE),
        (false, Kind::Short) => (SHORT_VB, ptr::null(), SHORT_VTABLE),
        (true, Kind::Char) => (IO_CHAR_VB1, IO_CHAR_VB2, IO_CHAR_VTABLE),
        (true, Kind::Wide) => (IO_WIDE_VB1, IO_WIDE_VB2, IO_WIDE_VTABLE),
        (true, Kind::Short) => (IO_WIDE_VB1, IO_WIDE_VB2, IO_SHORT_VTABLE),
    };
    if most != 0 {
        write_field(this, 0, primary);
        if duplex {
            write_field(this, 0x10, secondary);
        }
    }
    let base = base_of(this);
    if base.is_null() {
        return this;
    }
    if most != 0 {
        match kind {
            Kind::Char => {
                super::ios_ctor(base);
            }
            Kind::Wide => {
                super::ios_w_ctor(base.cast());
            }
            Kind::Short => {
                ios::short_ctor(base.cast());
            }
        }
    }
    // Under /vd2 the virtual base displacement during construction is
    // relative to the standalone layout, including for a derived subobject.
    let displacement = (base as usize)
        .wrapping_sub(this as usize)
        .wrapping_sub(offset);
    base.cast::<i32>()
        .wrapping_sub(1)
        .write_unaligned(displacement as i32);
    write_field(base, offset_of!(BasicIos, vtable), vptr);
    count(this, 0);
    match init {
        Init::Buffer(buf, isstd) if kind == Kind::Char => ios::char_init(base, buf, isstd),
        Init::Buffer(buf, isstd) if kind == Kind::Short => {
            ios::short_init(base.cast(), buf.cast(), isstd)
        }
        Init::Buffer(buf, isstd) => ios::wide_init(base.cast(), buf.cast(), isstd),
        Init::NoInit => {}
        Init::Uninitialized => ios::add_std(base),
        Init::Move(rhs) => {
            // basic_ios::move exchanges formatting and locale ownership.
            // Initialize the destination so the source receives valid defaults.
            if kind == Kind::Char {
                ios::char_init(base, ptr::null_mut(), 0);
            } else if kind == Kind::Short {
                ios::short_init(base.cast(), ptr::null_mut(), 0);
            } else {
                ios::wide_init(base.cast(), ptr::null_mut(), 0);
            }
            let src = base_of(rhs);
            if src.is_null() {
                return this;
            }
            if kind == Kind::Char {
                ios::char_move(base, src);
            } else {
                ios::wide_move(base.cast(), src.cast());
            }
            // basic_iostream moves only the shared basic_ios. Its istream
            // subobject is constructed with a fresh character count.
            if !duplex {
                count(this, gcount(rhs));
                count(rhs, 0);
            }
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_init(
    this: *mut u8,
    buf: *mut Buf,
    isstd: u8,
    noinit: u8,
    most: i32,
) -> *mut u8 {
    let init = if noinit == 0 {
        Init::Buffer(buf, isstd)
    } else {
        Init::NoInit
    };
    construct(this, Kind::Char, false, most, init)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_init(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    noinit: u8,
    most: i32,
) -> *mut u8 {
    let init = if noinit == 0 {
        Init::Buffer(buf.cast(), isstd)
    } else {
        Init::NoInit
    };
    construct(this, Kind::Wide, false, most, init)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor_init(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    noinit: u8,
    most: i32,
) -> *mut u8 {
    let init = if noinit == 0 {
        Init::Buffer(buf.cast(), isstd)
    } else {
        Init::NoInit
    };
    construct(this, Kind::Short, false, most, init)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    most: i32,
) -> *mut u8 {
    wide_ctor_init(this, buf, isstd, 0, most)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    most: i32,
) -> *mut u8 {
    short_ctor_init(this, buf, isstd, 0, most)
}

pub(in crate::misc) unsafe extern "win64" fn char_uninitialized(
    this: *mut u8,
    _tag: i32,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Char, false, most, Init::Uninitialized)
}

pub(in crate::misc) unsafe extern "win64" fn wide_uninitialized(
    this: *mut u8,
    _tag: i32,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Wide, false, most, Init::Uninitialized)
}

pub(in crate::misc) unsafe extern "win64" fn short_uninitialized(
    this: *mut u8,
    _tag: i32,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Short, false, most, Init::Uninitialized)
}

pub(super) unsafe extern "win64" fn io_char_ctor(
    this: *mut u8,
    buf: *mut Buf,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Char, true, most, Init::Buffer(buf, 0))
}

pub(super) unsafe extern "win64" fn io_wide_ctor(
    this: *mut u8,
    buf: *mut Wide,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Wide, true, most, Init::Buffer(buf.cast(), 0))
}

pub(in crate::misc) unsafe extern "win64" fn io_short_ctor(
    this: *mut u8,
    buf: *mut Wide,
    most: i32,
) -> *mut u8 {
    construct(this, Kind::Short, true, most, Init::Buffer(buf.cast(), 0))
}

// The ordinary destructors have no resources of their own. Only the
// complete-object and deleting destructors destroy the virtual basic_ios.
pub(in crate::misc) const DTOR: unsafe extern "win64" fn(*mut u8) = super::istream_dtor;
pub(in crate::misc) const IO_DTOR: unsafe extern "win64" fn(*mut u8) = super::iostream_dtor;

unsafe fn destroy(base: *mut u8, duplex: bool) {
    if duplex {
        IO_DTOR(base);
    } else {
        DTOR(base);
    }
    ios::base_dtor(base.cast());
}

pub(in crate::misc) unsafe extern "win64" fn vbase_dtor(this: *mut u8) {
    if !this.is_null() {
        destroy(this.add(INPUT), false);
    }
}

pub(in crate::misc) unsafe extern "win64" fn io_vbase_dtor(this: *mut u8) {
    if !this.is_null() {
        destroy(this.add(DUPLEX), true);
    }
}

unsafe fn delete<const SIZE: usize>(base: *mut u8, flags: u32) -> *mut u8 {
    if base.is_null() {
        return base;
    }
    let offset = SIZE - size_of::<BasicIos>();
    let displacement = base.cast::<i32>().wrapping_sub(1).read_unaligned() as isize;
    let actual = offset as isize + displacement;
    let owner = base.wrapping_offset(-actual).cast::<[u8; SIZE]>();
    rtti::deleting_dtor(owner, flags, |obj| {
        destroy(obj.cast::<u8>().wrapping_offset(actual), offset == DUPLEX)
    })
    .cast()
}

unsafe extern "win64" fn delete_input(base: *mut u8, flags: u32) -> *mut u8 {
    delete::<INPUT_SIZE>(base, flags)
}

unsafe extern "win64" fn delete_duplex(base: *mut u8, flags: u32) -> *mut u8 {
    delete::<DUPLEX_SIZE>(base, flags)
}

unsafe fn swap_state(this: *mut u8, rhs: *mut u8, wide: bool, duplex: bool) {
    if this == rhs {
        return;
    }
    let left = base_of(this);
    let right = base_of(rhs);
    if left.is_null() || right.is_null() {
        return;
    }
    if wide {
        ios::wide_swap(left.cast(), right.cast());
    } else {
        ios::char_swap(left, right);
    }
    if !duplex {
        let old = gcount(this);
        count(this, gcount(rhs));
        count(rhs, old);
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_swap(this: *mut u8, rhs: *mut u8) {
    swap_state(this, rhs, false, false);
}
pub(in crate::misc) unsafe extern "win64" fn wide_swap(this: *mut u8, rhs: *mut u8) {
    swap_state(this, rhs, true, false);
}
pub(in crate::misc) unsafe extern "win64" fn io_char_swap(this: *mut u8, rhs: *mut u8) {
    swap_state(this, rhs, false, true);
}
pub(in crate::misc) unsafe extern "win64" fn io_wide_swap(this: *mut u8, rhs: *mut u8) {
    swap_state(this, rhs, true, true);
}

// The protected move assignment operators delegate to swap. A constructor
// has the additional hidden most-derived flag after its rvalue reference.
macro_rules! moves {
    ($ctor:ident, $assign:ident, $kind:ident, $duplex:expr) => {
        pub(in crate::misc) unsafe extern "win64" fn $ctor(
            this: *mut u8,
            rhs: *mut u8,
            most: i32,
        ) -> *mut u8 {
            construct(this, Kind::$kind, $duplex, most, Init::Move(rhs))
        }
        pub(in crate::misc) unsafe extern "win64" fn $assign(
            this: *mut u8,
            rhs: *mut u8,
        ) -> *mut u8 {
            swap_state(this, rhs, Kind::$kind != Kind::Char, $duplex);
            this
        }
    };
}
moves!(char_move, char_assign, Char, false);
moves!(wide_move, wide_assign, Wide, false);
moves!(short_move, short_assign, Short, false);
moves!(io_char_move, io_char_assign, Char, true);
moves!(io_wide_move, io_wide_assign, Wide, true);
moves!(io_short_move, io_short_assign, Short, true);

#[derive(Clone, Copy)]
struct Input {
    version: u32,
    base: *mut BasicIos,
    buf: *mut Buf,
    kind: Kind,
}

fn meta(wide: u16) -> i32 {
    if wide == u16::MAX {
        END
    } else {
        i32::from(wide)
    }
}

impl Input {
    unsafe fn peek(self) -> i32 {
        if self.version < 110 {
            return sb::legacy::input(self.version, self.buf, self.kind != Kind::Char, false);
        }
        if self.kind == Kind::Char {
            super::streambuf_sgetc(self.buf)
        } else {
            meta(sb::w_sgetc(self.buf.cast()))
        }
    }

    unsafe fn take(self) -> i32 {
        if self.version < 110 {
            return sb::legacy::input(self.version, self.buf, self.kind != Kind::Char, true);
        }
        if self.kind == Kind::Char {
            super::streambuf_sbumpc(self.buf)
        } else {
            meta(sb::w_sbumpc(self.buf.cast()))
        }
    }

    unsafe fn next(self) -> i32 {
        if self.version < 110 {
            return sb::legacy::next(self.version, self.buf, self.kind != Kind::Char);
        }
        if self.kind == Kind::Char {
            super::streambuf_snextc(self.buf)
        } else {
            meta(sb::w_snextc(self.buf.cast()))
        }
    }

    unsafe fn skip_space(self) -> i32 {
        let bits = extraction::with_space(self, SPACE_OR_BLANK, |space| self.skip_while(space))
            .unwrap_or(BAD | FAIL);
        // VC6 ipfx stops at the end without changing a good stream.
        // The following extractor performs its own EOF and fail checks.
        if self.version == 60 && bits == (EOF | FAIL) {
            0
        } else {
            bits
        }
    }

    // A facet or buffer callback can imbue another stream locale. Retain
    // the one used by getloc() until the entire extraction has finished.
    unsafe fn with_locale<R>(self, op: impl FnOnce(&[usize; 2]) -> R) -> Option<R> {
        let mut loc = [0usize; 2];
        if self.version >= 140 {
            if ios::base_getloc(self.base, &mut loc).is_null() {
                return None;
            }
        } else {
            let src = ios::legacy::raw_locale(self.version, self.base);
            ios::legacy::copy_locale(self.version, &mut loc[1], src);
        }
        let result = op(&loc);
        if self.version >= 140 {
            super::locale::locale_dtor(&mut loc);
        } else {
            ios::legacy::release_locale(self.version, &mut loc[1]);
        }
        Some(result)
    }

    unsafe fn number(self, output: Output) -> i32 {
        self.with_locale(|_| {
            if self.version < 110 {
                num_get::extract_legacy(self.version, self.base, self.kind, output)
            } else if self.version < 140 {
                num_get::extract_version(self.base, self.kind, output, true)
            } else {
                num_get::extract(self.base, self.kind, output)
            }
        })
        .unwrap_or(BAD)
    }

    unsafe fn skip_while(self, space: impl Fn(i32) -> bool) -> i32 {
        let mut ch = self.peek();
        while ch != END && space(ch) {
            ch = self.next();
        }
        if ch == END {
            EOF | FAIL
        } else {
            0
        }
    }
}

unsafe fn state(version: u32, base: *const BasicIos) -> i32 {
    if version < 140 {
        ios::legacy::rdstate(version, base)
    } else {
        ios::rdstate(base)
    }
}
unsafe fn add_state(version: u32, base: *mut BasicIos, bits: i32) {
    if version < 140 {
        ios::legacy::basic_setstate_reraise(version, base, bits, 0);
    } else {
        ios::basic_setstate_reraise(base, bits, 0);
    }
}

// Prefix is also exported directly, without the sentry lock. Its caller
// is responsible for honoring the exception mask after releasing any locks.
unsafe fn prefix(
    version: u32,
    base: *mut BasicIos,
    kind: Kind,
    noskip: bool,
) -> Result<Input, i32> {
    if base.is_null() || state(version, base) != 0 {
        return Err(FAIL);
    }
    let tie = super::ios_tie_get(base);
    if !tie.is_null() {
        if version < 140 {
            super::ostream::legacy::flush(version, tie.cast());
        } else if kind == Kind::Char {
            super::ostream_flush(tie.cast());
        } else {
            super::ostream_w_flush(tie.cast());
        }
    }
    let buf = super::ios_rdbuf_get(base);
    if buf.is_null() {
        return Err(BAD | FAIL);
    }
    let input = Input {
        version,
        base,
        buf,
        kind,
    };
    let flags: i32 = if version < 140 {
        ios::legacy::flags(version, base)
    } else {
        read_field(base, offset_of!(BasicIos, fmtfl))
    };
    if !noskip && flags & SKIPWS != 0 {
        let state = input.skip_space();
        if state != 0 {
            return Err(state);
        }
    }
    if state(version, base) != 0 {
        Err(FAIL)
    } else {
        Ok(input)
    }
}

// VC14 setstate publishes the error before sentry destruction. Defer
// throwing until both locks have been released, including the nested read
// in readsome. An _Unlock callback can inspect or change stream state.
enum Pending {
    State(i32),
    Failure(i32),
}

impl From<i32> for Pending {
    fn from(bits: i32) -> Self {
        Self::State(bits)
    }
}

unsafe fn sentry<T, S: Into<Pending>>(
    version: u32,
    this: *mut u8,
    kind: Kind,
    noskip: bool,
    rejected: T,
    op: impl FnOnce(Input) -> (T, S),
) -> T {
    let base = base_of(this);
    if base.is_null() {
        return rejected;
    }
    let (result, pending) = sentry_state(version, base, kind, noskip, rejected, op);
    finish_pending(version, base, pending);
    result
}

unsafe fn finish_pending(version: u32, base: *mut BasicIos, pending: Pending) {
    match pending {
        Pending::State(bits) => add_state(version, base, bits),
        Pending::Failure(masked) if masked != 0 => ios::throw_failure(masked),
        Pending::Failure(_) => {}
    }
}

unsafe fn sentry_state<T, S: Into<Pending>>(
    version: u32,
    base: *mut BasicIos,
    kind: Kind,
    noskip: bool,
    rejected: T,
    op: impl FnOnce(Input) -> (T, S),
) -> (T, Pending) {
    let buf = super::ios_rdbuf_get(base);
    if !buf.is_null() {
        if version < 100 {
            sb::legacy::lock(version, buf);
        } else {
            sb::lock(buf);
        }
    }
    let (result, pending) = match prefix(version, base, kind, noskip) {
        Ok(input) => {
            let (result, state) = op(input);
            (result, state.into())
        }
        Err(state) => (rejected, Pending::State(state)),
    };
    let pending = match pending {
        Pending::State(bits) if version >= 140 => {
            Pending::Failure(ios::record_stream_error(base, bits))
        }
        other => other,
    };
    if !buf.is_null() {
        if version < 100 {
            sb::legacy::unlock(version, buf);
        } else {
            sb::unlock(buf);
        }
    }
    (result, pending)
}

unsafe fn check_prefix(version: u32, this: *mut u8, kind: Kind, noskip: u8) -> u8 {
    let base = base_of(this);
    if base.is_null() {
        return 0;
    }
    match prefix(version, base, kind, noskip != 0) {
        Ok(_) => 1,
        Err(state) => {
            add_state(version, base, state);
            0
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_ipfx(this: *mut u8, noskip: u8) -> u8 {
    check_prefix(140, this, Kind::Char, noskip)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ipfx(this: *mut u8, noskip: u8) -> u8 {
    check_prefix(140, this, Kind::Wide, noskip)
}

// MSVC retains isfx for binary compatibility. It has an empty body in
// the STL and Wine. Unlock belongs to the sentry destructor alone.
pub(in crate::misc) unsafe extern "win64" fn isfx(_this: *mut u8) {}

unsafe fn single(version: u32, this: *mut u8, kind: Kind, consume: bool) -> i32 {
    count(this, 0);
    sentry(version, this, kind, true, END, |input| {
        let ch = if consume { input.take() } else { input.peek() };
        if ch == END {
            return (END, if consume { EOF | FAIL } else { EOF });
        }
        if consume {
            count(this, 1);
        }
        (ch, 0)
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_get(this: *mut u8) -> i32 {
    single(140, this, Kind::Char, true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_get(this: *mut u8) -> u16 {
    single(140, this, Kind::Wide, true) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_peek(this: *mut u8) -> i32 {
    single(140, this, Kind::Char, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_peek(this: *mut u8) -> u16 {
    single(140, this, Kind::Wide, false) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_get_ch(this: *mut u8, dst: *mut u8) -> *mut u8 {
    let ch = char_get(this);
    if ch != END && !dst.is_null() {
        dst.write_unaligned(ch as u8);
    }
    this
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_ch(this: *mut u8, dst: *mut u16) -> *mut u8 {
    let ch = wide_get(this);
    if ch != u16::MAX && !dst.is_null() {
        dst.write_unaligned(ch);
    }
    this
}

unsafe fn string(
    version: u32,
    this: *mut u8,
    kind: Kind,
    dst: *mut u8,
    capacity: i64,
    delim: i32,
    consume_delim: bool,
) -> *mut u8 {
    count(this, 0);
    let store = |idx: i64, value: i32| {
        if kind == Kind::Char {
            dst.wrapping_add(idx as usize).write_unaligned(value as u8);
        } else {
            dst.cast::<u16>()
                .wrapping_add(idx as usize)
                .write_unaligned(value as u16);
        }
    };
    // Both get and getline terminate even when the sentry rejects input.
    if capacity > 0 && !dst.is_null() {
        store(0, 0);
    }
    sentry(version, this, kind, true, (), |input| {
        if capacity <= 0 || dst.is_null() {
            return ((), FAIL);
        }
        let mut n = 0i64;
        let mut extracted = 0i64;
        let mut state = 0;
        let mut ch = input.peek();
        loop {
            if ch == END {
                state |= EOF;
                break;
            }
            if ch == delim {
                if consume_delim {
                    if input.take() == END {
                        state |= EOF;
                    } else {
                        extracted += 1;
                    }
                }
                break;
            }
            // Check the delimiter before the capacity. getline into an
            // exactly fitting buffer consumes a following delimiter too.
            if n == capacity - 1 {
                if consume_delim {
                    state |= FAIL;
                }
                break;
            }
            store(n, ch);
            n += 1;
            extracted += 1;
            ch = input.next();
        }
        store(n, 0);
        count(this, extracted);
        if extracted == 0 {
            state |= FAIL;
        }
        ((), state)
    });
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_get_str_delim(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
    delim: u8,
) -> *mut u8 {
    string(140, this, Kind::Char, dst, n, delim.into(), false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_str_delim(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
    delim: u16,
) -> *mut u8 {
    string(140, this, Kind::Wide, dst.cast(), n, delim.into(), false)
}
pub(in crate::misc) unsafe extern "win64" fn char_get_str(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
) -> *mut u8 {
    char_get_str_delim(this, dst, n, b'\n')
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_str(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
) -> *mut u8 {
    wide_get_str_delim(this, dst, n, b'\n' as u16)
}
pub(in crate::misc) unsafe extern "win64" fn char_getline_delim(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
    delim: u8,
) -> *mut u8 {
    string(140, this, Kind::Char, dst, n, delim.into(), true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_getline_delim(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
    delim: u16,
) -> *mut u8 {
    string(140, this, Kind::Wide, dst.cast(), n, delim.into(), true)
}
pub(in crate::misc) unsafe extern "win64" fn char_getline(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
) -> *mut u8 {
    char_getline_delim(this, dst, n, b'\n')
}
pub(in crate::misc) unsafe extern "win64" fn wide_getline(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
) -> *mut u8 {
    wide_getline_delim(this, dst, n, b'\n' as u16)
}

// MSVC treats operator>>(streambuf*) as unformatted input too. It has
// no delimiter and copies to EOF. Both forms leave a rejected character.
unsafe fn transfer(
    version: u32,
    this: *mut u8,
    kind: Kind,
    out: *mut Buf,
    delim: Option<i32>,
) -> *mut u8 {
    let formatted = version < 140 && delim.is_none();
    if !formatted {
        count(this, 0);
    }
    sentry(version, this, kind, !formatted, (), |input| {
        if out.is_null() {
            return ((), FAIL);
        }
        let mut n = 0i64;
        let mut ch = input.peek();
        while ch != END && Some(ch) != delim {
            let written = if version < 110 {
                if sb::legacy::write_unit(version, out.cast(), kind != Kind::Char, ch as u16) {
                    ch
                } else {
                    END
                }
            } else if kind == Kind::Char {
                super::streambuf_sputc(out, ch as u8)
            } else {
                meta(super::streambuf_w_sputc(out.cast(), ch as u16))
            };
            if written == END {
                break;
            }
            n = n.saturating_add(1);
            ch = input.next();
        }
        if !formatted {
            count(this, n);
        }
        let mut state = if n == 0 { FAIL } else { 0 };
        if ch == END {
            state |= EOF;
        }
        ((), state)
    });
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_get_streambuf_delim(
    this: *mut u8,
    out: *mut Buf,
    delim: u8,
) -> *mut u8 {
    transfer(140, this, Kind::Char, out, Some(delim.into()))
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_streambuf_delim(
    this: *mut u8,
    out: *mut Wide,
    delim: u16,
) -> *mut u8 {
    transfer(140, this, Kind::Wide, out.cast(), Some(delim.into()))
}
pub(in crate::misc) unsafe extern "win64" fn char_get_streambuf(
    this: *mut u8,
    out: *mut Buf,
) -> *mut u8 {
    char_get_streambuf_delim(this, out, b'\n')
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_streambuf(
    this: *mut u8,
    out: *mut Wide,
) -> *mut u8 {
    wide_get_streambuf_delim(this, out, b'\n' as u16)
}
pub(in crate::misc) unsafe extern "win64" fn char_read_streambuf(
    this: *mut u8,
    out: *mut Buf,
) -> *mut u8 {
    transfer(140, this, Kind::Char, out, None)
}
pub(in crate::misc) unsafe extern "win64" fn wide_read_streambuf(
    this: *mut u8,
    out: *mut Wide,
) -> *mut u8 {
    transfer(140, this, Kind::Wide, out.cast(), None)
}

unsafe fn ignore(version: u32, this: *mut u8, kind: Kind, limit: i64, delim: i32) -> *mut u8 {
    count(this, 0);
    sentry(version, this, kind, true, (), |input| {
        let mut n = 0i64;
        let mut state = 0;
        let unlimited = if version < 140 {
            i32::MAX as i64
        } else {
            i64::MAX
        };
        while limit == unlimited || n < limit {
            let ch = input.take();
            if ch == END {
                state = EOF;
                break;
            }
            if version < 140 && ch == delim {
                break;
            }
            n = n.saturating_add(1);
            if ch == delim {
                break;
            }
        }
        count(this, n);
        ((), state)
    });
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_ignore(
    this: *mut u8,
    n: i64,
    delim: i32,
) -> *mut u8 {
    ignore(140, this, Kind::Char, n, delim)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ignore(
    this: *mut u8,
    n: i64,
    delim: u16,
) -> *mut u8 {
    ignore(140, this, Kind::Wide, n, meta(delim))
}

unsafe fn read(
    version: u32,
    this: *mut u8,
    kind: Kind,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> *mut u8 {
    count(this, 0);
    sentry(version, this, kind, true, (), |input| {
        read_count(input, this, dst, capacity, n)
    });
    this
}

unsafe fn read_count(
    input: Input,
    this: *mut u8,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> ((), i32) {
    if n <= 0 {
        return ((), 0);
    }
    if dst.is_null() {
        return ((), FAIL);
    }
    let num = if input.version < 110 {
        sb::legacy::sgetn(input.version, input.buf, dst, capacity, n)
    } else {
        sb::sgetn(input.buf, dst, n)
    };
    count(this, num);
    ((), if num == n { 0 } else { EOF | FAIL })
}

pub(super) unsafe extern "win64" fn char_read(this: *mut u8, dst: *mut u8, n: i64) -> *mut u8 {
    read(140, this, Kind::Char, dst, usize::MAX, n)
}
pub(in crate::misc) unsafe extern "win64" fn wide_read(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
) -> *mut u8 {
    read(140, this, Kind::Wide, dst.cast(), usize::MAX, n)
}

unsafe fn readsome(
    version: u32,
    this: *mut u8,
    kind: Kind,
    dst: *mut u8,
    capacity: usize,
    n: i64,
) -> i64 {
    count(this, 0);
    sentry(version, this, kind, true, (), |input| {
        let available = if version < 110 {
            sb::legacy::available(version, input.buf)
        } else {
            sb::in_avail(input.buf)
        };
        // Wine's pre-VC14 implementation tests the clamped count for
        // -1. The current STL tests any negative in_avail() before clamping.
        let requested = n.min(available);
        let end = if version < 140 {
            requested == -1
        } else {
            available < 0
        };
        if end {
            return ((), Pending::State(EOF));
        }
        if requested <= 0 {
            return ((), Pending::State(0));
        }
        count(this, 0);
        sentry_state(version, input.base, kind, true, (), |nested| {
            read_count(nested, this, dst, capacity, requested)
        })
    });
    gcount(this)
}

pub(in crate::misc) unsafe extern "win64" fn char_readsome(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
) -> i64 {
    readsome(140, this, Kind::Char, dst, usize::MAX, n)
}
pub(in crate::misc) unsafe extern "win64" fn wide_readsome(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
) -> i64 {
    readsome(140, this, Kind::Wide, dst.cast(), usize::MAX, n)
}

unsafe fn clear_eof(version: u32, this: *mut u8) -> i32 {
    let base = base_of(this);
    if base.is_null() {
        return BAD;
    }
    let old = state(version, base);
    if version < 140 {
        ios::legacy::basic_clear_reraise(version, base, old & !EOF, 0);
    } else {
        ios::basic_clear_reraise(base, old & !EOF, 0);
    }
    old
}

unsafe fn push_back(version: u32, this: *mut u8, kind: Kind, ch: Option<u16>) -> *mut u8 {
    count(this, 0);
    let old = if version < 140 {
        0
    } else {
        clear_eof(version, this)
    };
    sentry(version, this, kind, true, (), |input| {
        let result = if version < 110 {
            sb::legacy::putback(version, input.buf, kind != Kind::Char, ch)
        } else {
            match (kind, ch) {
                (Kind::Char, Some(byte)) => sb::sputbackc(input.buf, byte as u8),
                (Kind::Char, None) => sb::sungetc(input.buf),
                (_, Some(wide)) => meta(sb::w_sputbackc(input.buf.cast(), wide)),
                (_, None) => meta(sb::w_sungetc(input.buf.cast())),
            }
        };
        ((), if result == END { BAD | old } else { 0 })
    });
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_putback(this: *mut u8, ch: u8) -> *mut u8 {
    push_back(140, this, Kind::Char, Some(ch.into()))
}
pub(in crate::misc) unsafe extern "win64" fn wide_putback(this: *mut u8, ch: u16) -> *mut u8 {
    push_back(140, this, Kind::Wide, Some(ch))
}
pub(in crate::misc) unsafe extern "win64" fn char_unget(this: *mut u8) -> *mut u8 {
    push_back(140, this, Kind::Char, None)
}
pub(in crate::misc) unsafe extern "win64" fn wide_unget(this: *mut u8) -> *mut u8 {
    push_back(140, this, Kind::Wide, None)
}

unsafe fn sync(version: u32, this: *mut u8, kind: Kind) -> i32 {
    if super::ios_rdbuf_get(base_of(this)).is_null() {
        return -1;
    }
    sentry(version, this, kind, true, -1, |input| {
        let status = if version < 100 {
            sb::legacy::pubsync(version, input.buf)
        } else {
            sb::pubsync(input.buf)
        };
        if status == -1 {
            (-1, BAD)
        } else {
            (0, 0)
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_sync(this: *mut u8) -> i32 {
    sync(140, this, Kind::Char)
}
pub(in crate::misc) unsafe extern "win64" fn wide_sync(this: *mut u8) -> i32 {
    sync(140, this, Kind::Wide)
}

enum Seek {
    Offset(i64, i32),
    Position(*const Fpos),
}

unsafe fn seek(version: u32, this: *mut u8, kind: Kind, how: Seek) -> *mut u8 {
    if version < 110 {
        return legacy::seek_before_vc11(version, this, how);
    }
    clear_eof(version, this);
    sentry(version, this, kind, true, (), |input| {
        let mut out = [-1, 0, 0];
        match how {
            Seek::Offset(off, way) => sb::pubseekoff(input.buf, &mut out, off, way, 1),
            Seek::Position(pos) => sb::pubseekpos(input.buf, &mut out, pos, 1),
        };
        let invalid = out[0] == -1 && out[1] == 0 && out[2] as i32 == 0;
        ((), if invalid { FAIL } else { 0 })
    });
    this
}

pub(super) unsafe extern "win64" fn char_seekg(this: *mut u8, off: i64, way: i32) -> *mut u8 {
    seek(140, this, Kind::Char, Seek::Offset(off, way))
}
pub(in crate::misc) unsafe extern "win64" fn wide_seekg(
    this: *mut u8,
    off: i64,
    way: i32,
) -> *mut u8 {
    seek(140, this, Kind::Wide, Seek::Offset(off, way))
}
pub(super) unsafe extern "win64" fn char_seekg_pos(this: *mut u8, pos: *const Fpos) -> *mut u8 {
    seek(140, this, Kind::Char, Seek::Position(pos))
}
pub(in crate::misc) unsafe extern "win64" fn wide_seekg_pos(
    this: *mut u8,
    pos: *const Fpos,
) -> *mut u8 {
    seek(140, this, Kind::Wide, Seek::Position(pos))
}

// The Win64 member's hidden result buffer is the second argument.
// fpos<_Mbstatet> occupies 24 bytes and its pointer is also returned.
unsafe fn tell(version: u32, this: *mut u8, kind: Kind, out: *mut Fpos) -> *mut Fpos {
    if !out.is_null() {
        out.write_unaligned([-1, 0, 0]);
        if version < 110 {
            let base = base_of(this);
            if ios::legacy::fail(version, base) == 0 {
                sb::legacy::pubseekoff(version, super::ios_rdbuf_get(base), out, 0, 1, 1);
            }
            return out;
        }
        sentry(version, this, kind, true, (), |input| {
            sb::pubseekoff(input.buf, out, 0, 1, 1);
            ((), 0)
        });
    }
    out
}

pub(super) unsafe extern "win64" fn char_tellg(this: *mut u8, out: *mut Fpos) -> *mut Fpos {
    tell(140, this, Kind::Char, out)
}
pub(in crate::misc) unsafe extern "win64" fn wide_tellg(
    this: *mut u8,
    out: *mut Fpos,
) -> *mut Fpos {
    tell(140, this, Kind::Wide, out)
}

// The stream manipulator returns its chosen stream. Both basic_ios and
// ios_base manipulators receive the shared virtual base and return to this.
pub(in crate::misc) unsafe extern "win64" fn read_func(this: *mut u8, func: usize) -> *mut u8 {
    if this.is_null() || func == 0 {
        return this;
    }
    crate::call_guest8(func, this as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
}
pub(in crate::misc) unsafe extern "win64" fn read_func_base(this: *mut u8, func: usize) -> *mut u8 {
    let base = base_of(this);
    if !base.is_null() && func != 0 {
        crate::call_guest8(func, base as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    this
}

unsafe fn read_short(version: u32, this: *mut u8, kind: Kind, dst: *mut i16) -> *mut u8 {
    sentry(version, this, kind, false, (), |input| {
        if dst.is_null() {
            return ((), FAIL);
        }
        // num_get has a long overload but no signed-short overload.
        let mut value = 0i32;
        let mut state = input.number(Output::Long(&mut value));
        if version >= 140 && state & BAD == 0 {
            // Microsoft STL stl/inc/istream, operator>>(short&), assigns
            // the clamped long even if the facet already set failbit.
            let narrowed = value.clamp(i16::MIN.into(), i16::MAX.into());
            dst.write_unaligned(narrowed as i16);
            if narrowed != value {
                state |= FAIL;
            }
        } else if state & (FAIL | BAD) == 0 {
            // The earlier Wine implementations preserve the destination
            // if the temporary long is outside the short range.
            if let Ok(value) = i16::try_from(value) {
                dst.write_unaligned(value);
            } else {
                state |= FAIL;
            }
        }
        ((), state)
    });
    this
}

// The same decorated number overloads are present in each version.
// DLL tables select the locale and num_get ABI at compile time.
pub(in crate::misc) struct Numbers<const V: u32>;
impl<const V: u32> Numbers<V> {
    pub(in crate::misc) unsafe extern "win64" fn char_read_short(
        this: *mut u8,
        dst: *mut i16,
    ) -> *mut u8 {
        read_short(V, this, Kind::Char, dst)
    }
    pub(in crate::misc) unsafe extern "win64" fn wide_read_short(
        this: *mut u8,
        dst: *mut i16,
    ) -> *mut u8 {
        read_short(V, this, Kind::Wide, dst)
    }
    pub(in crate::misc) unsafe extern "win64" fn short_read_short(
        this: *mut u8,
        dst: *mut i16,
    ) -> *mut u8 {
        read_short(V, this, Kind::Short, dst)
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_read_short(
    this: *mut u8,
    dst: *mut i16,
) -> *mut u8 {
    Numbers::<140>::char_read_short(this, dst)
}
pub(in crate::misc) unsafe extern "win64" fn wide_read_short(
    this: *mut u8,
    dst: *mut i16,
) -> *mut u8 {
    Numbers::<140>::wide_read_short(this, dst)
}
pub(in crate::misc) unsafe extern "win64" fn short_read_short(
    this: *mut u8,
    dst: *mut i16,
) -> *mut u8 {
    Numbers::<140>::short_read_short(this, dst)
}

// Every extraction target here is passed by reference, even float and
// double. int and long both select the 32-bit long overload on Windows.
macro_rules! extractor {
    ($name:ident, $kind:ident, $variant:ident, $ty:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            this: *mut u8,
            dst: *mut $ty,
        ) -> *mut u8 {
            Numbers::<140>::$name(this, dst)
        }
        impl<const V: u32> Numbers<V> {
            pub(in crate::misc) unsafe extern "win64" fn $name(
                this: *mut u8,
                dst: *mut $ty,
            ) -> *mut u8 {
                sentry(V, this, Kind::$kind, false, (), |input| {
                    if dst.is_null() {
                        return ((), FAIL);
                    }
                    ((), input.number(Output::$variant(dst)))
                });
                this
            }
        }
    };
}
macro_rules! extractors {
    ($narrow:ident, $wide:ident, $short:ident, $variant:ident, $ty:ty) => {
        extractor!($narrow, Char, $variant, $ty);
        extractor!($wide, Wide, $variant, $ty);
        extractor!($short, Short, $variant, $ty);
    };
}
extractors!(char_read_long, wide_read_long, short_read_long, Long, i32);
extractors!(
    char_read_ushort,
    wide_read_ushort,
    short_read_ushort,
    Ushort,
    u16
);
extractors!(char_read_uint, wide_read_uint, short_read_uint, Uint, u32);
extractors!(
    char_read_ulong,
    wide_read_ulong,
    short_read_ulong,
    Ulong,
    u32
);
extractors!(
    char_read_float,
    wide_read_float,
    short_read_float,
    Float,
    f32
);
extractors!(
    char_read_double,
    wide_read_double,
    short_read_double,
    Double,
    f64
);
extractors!(
    char_read_ldouble,
    wide_read_ldouble,
    short_read_ldouble,
    LongDouble,
    f64
);
extractors!(
    char_read_ptr,
    wide_read_ptr,
    short_read_ptr,
    Pointer,
    *mut c_void
);
extractors!(char_read_int64, wide_read_int64, short_read_int64, I64, i64);
extractors!(
    char_read_uint64,
    wide_read_uint64,
    short_read_uint64,
    U64,
    u64
);
extractors!(char_read_bool, wide_read_bool, short_read_bool, Bool, u8);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140 as mp;
    use std::mem::transmute;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DLLS: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];

    fn addr(dll: &str, symbol: &str) -> *const () {
        crate::lookup(dll, symbol).unwrap_or_else(|| panic!("missing {dll}!{symbol}"))
    }

    unsafe fn odd<T>(storage: &mut [u64]) -> *mut T {
        storage.as_mut_ptr().cast::<u8>().add(3).cast()
    }

    unsafe fn narrow(
        stream: &mut [u64; 17],
        buffer: &mut [u64; 14],
        source: &mut [u8],
    ) -> (*mut u8, *mut Buf) {
        let this = odd(stream);
        let buf = odd(buffer);
        let first = source.as_mut_ptr();
        mp::streambuf_ctor(buf);
        mp::streambuf_setg(buf, first, first, first.add(source.len()));
        mp::istream_ctor(this, buf, 0, 1);
        (this, buf)
    }

    #[test]
    fn unformatted_get_and_getline_handle_delimiters_truncation_and_eof() {
        unsafe {
            for dll in DLLS {
                let get: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z",
                    ));
                let line: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "?getline@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z",
                    ));
                let ignore: unsafe extern "win64" fn(*mut u8, i64, i32) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "?ignore@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z",
                    ));
                let total: unsafe extern "win64" fn(*const u8) -> i64 = transmute(addr(
                    dll,
                    "?gcount@?$basic_istream@DU?$char_traits@D@std@@@std@@QEBA_JXZ",
                ));
                let readsome: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> i64 =
                    transmute(addr(
                        dll,
                        "?readsome@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z",
                    ));
                let mut stream = [0u64; 17];
                let mut buffer = [0u64; 14];
                let mut source = *b"abc\nXY!$";
                let (this, buf) = narrow(&mut stream, &mut buffer, &mut source);
                let ios = base_of(this);
                let mut dst = [0xcc; 6];
                let out = dst.as_mut_ptr().add(1);
                assert_eq!(get(this, out, 4), this);
                assert_eq!(dst, [0xcc, b'a', b'b', b'c', 0, 0xcc]);
                assert_eq!(total(this), 3);
                assert_eq!(mp::streambuf_sgetc(buf), b'\n' as i32);
                assert_eq!(line(this, out, 1), this);
                assert_eq!(total(this), 1);
                assert_eq!(dst[1], 0);
                assert_eq!(ios::rdstate(ios), 0);
                assert_eq!(line(this, out, 2), this);
                assert_eq!((dst[1], dst[2]), (b'X', 0));
                assert_eq!(total(this), 1);
                assert_eq!(ios::rdstate(ios), FAIL);
                assert_eq!(mp::streambuf_sgetc(buf), b'Y' as i32);
                ios::basic_clear_reraise(ios, 0, 0);
                assert_eq!(ignore(this, i64::MAX, b'!' as i32), this);
                assert_eq!(total(this), 2);
                assert_eq!(char_peek(this), b'$' as i32);
                assert_eq!(total(this), 0);
                assert_eq!(char_get(this), b'$' as i32);
                assert_eq!(char_peek(this), END);
                assert_eq!(ios::rdstate(ios), EOF);
                assert_eq!(char_unget(this), this);
                assert_eq!(ios::rdstate(ios), 0);
                assert_eq!(char_putback(this, b'X'), this);
                assert_eq!(ios::rdstate(ios), BAD);
                ios::basic_clear_reraise(ios, 0, 0);
                assert_eq!(readsome(this, out, 4), 1);
                assert_eq!((total(this), dst[1]), (1, b'$'));
                assert_eq!(mp::istream_read(this, out, 4), this);
                assert_eq!(total(this), 0);
                assert_eq!(ios::rdstate(ios), EOF | FAIL);
                dst[1] = 0xbb;
                get(this, out, 4);
                assert_eq!(dst[1], 0);
                assert_eq!((dst[0], dst[5]), (0xcc, 0xcc));
                vbase_dtor(this);
                mp::streambuf_dtor(buf);
            }
        }
    }

    #[test]
    fn wide_input_uses_code_units_and_independent_class_tables() {
        unsafe {
            for dll in DLLS {
                for (ty, vptr) in [("G", SHORT_VTABLE), ("_W", WIDE_VTABLE)] {
                    let class = format!("?$basic_istream@{ty}U?$char_traits@{ty}@std@@@std@@");
                    let ctor:unsafe extern "win64" fn(*mut u8,*mut Wide,u8,i32)->*mut u8=transmute(addr(
                        dll,&format!("??0{class}QEAA@PEAV?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@1@_N@Z")));
                    let line: unsafe extern "win64" fn(*mut u8, *mut u16, i64, u16) -> *mut u8 =
                        transmute(addr(
                            dll,
                            &format!("?getline@{class}QEAAAEAV12@PEA{ty}_J{ty}@Z"),
                        ));
                    let read: unsafe extern "win64" fn(*mut u8, *mut u16, i64) -> *mut u8 =
                        transmute(addr(dll, &format!("?read@{class}QEAAAEAV12@PEA{ty}_J@Z")));
                    let get: unsafe extern "win64" fn(*mut u8) -> u16 =
                        transmute(addr(dll, &format!("?get@{class}QEAAGXZ")));
                    let tell: unsafe extern "win64" fn(*mut u8, *mut Fpos) -> *mut Fpos =
                        transmute(addr(
                            dll,
                            &format!("?tellg@{class}QEAA?AV?$fpos@U_Mbstatet@@@2@XZ"),
                        ));
                    let mut stream = [0u64; 17];
                    let mut buffer = [0u64; 14];
                    let mut words = [0u64; 2];
                    let mut dst = [u64::MAX; 2];
                    let this = odd(&mut stream);
                    let buf = odd(&mut buffer);
                    let src = odd::<u16>(&mut words);
                    let out = odd::<u16>(&mut dst);
                    src.cast::<[u16; 5]>()
                        .write_unaligned([0x03b1, 0x20ac, 0x4e2d, 0x7d00, 0x7777]);
                    mp::streambuf_w_ctor(buf);
                    mp::streambuf_w_setg(buf, src, src, src.add(5));
                    assert_eq!(ctor(this, buf, 0, 1), this);
                    let base = base_of(this);
                    assert_eq!(base.cast::<u8>(), this.add(INPUT));
                    assert_eq!(read_field::<_, *const Ptr>(base, 0), vptr);
                    assert_eq!(addr(dll, &format!("??_7{class}6B@")), vptr.cast());
                    assert_eq!(addr(dll, &format!("??_8{class}7B@")), read_field(this, 0));
                    assert_eq!(line(this, out, 3, 0x4e2d), this);
                    assert_eq!(
                        out.cast::<[u16; 4]>().read_unaligned(),
                        [0x03b1, 0x20ac, 0, 0xffff]
                    );
                    assert_eq!(gcount(this), 3);
                    assert_eq!(ios::rdstate(base), 0);
                    assert_eq!(read(this, out, 4), this);
                    assert_eq!(
                        out.cast::<[u16; 4]>().read_unaligned(),
                        [0x7d00, 0x7777, 0, 0xffff]
                    );
                    assert_eq!(gcount(this), 2);
                    assert_eq!(ios::rdstate(base), EOF | FAIL);
                    assert_eq!(get(this), u16::MAX);
                    assert_eq!(gcount(this), 0);
                    let mut raw_pos = [u64::MAX; 4];
                    let pos = odd::<Fpos>(&mut raw_pos);
                    assert_eq!(tell(this, pos), pos);
                    assert_eq!(pos.read_unaligned(), [-1, 0, 0]);
                    assert_eq!(pos.cast::<u8>().add(24).read_unaligned(), 0xff);
                    let delete: unsafe extern "win64" fn(*mut u8, u32) -> *mut u8 =
                        transmute(vptr.read_unaligned().0);
                    assert_eq!(delete(base.cast(), 0), this);
                    assert!(
                        read_field::<_, *mut [usize; 2]>(base, offset_of!(BasicIos, ploc))
                            .is_null()
                    );
                    mp::streambuf_w_dtor(buf);
                }
            }
        }
    }

    #[test]
    fn constructor_honors_most_derived_stack_argument_and_move_ownership() {
        unsafe {
            for dll in DLLS {
                let ctor:unsafe extern "win64" fn(*mut u8,*mut Buf,u8,u8,i32)->*mut u8=transmute(addr(dll,
                    "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z"));
                let move_ctor: unsafe extern "win64" fn(*mut u8, *mut u8, i32) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "??0?$basic_istream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z",
                    ));
                let dtor: unsafe extern "win64" fn(*mut u8) = transmute(addr(
                    dll,
                    "??_D?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAXXZ",
                ));
                let mut stream = [0u64; 20];
                let mut buffer = [0u64; 14];
                let mut moved = [0u64; 17];
                let this = odd::<u8>(&mut stream);
                let dst = odd::<u8>(&mut moved);
                let buf = odd::<Buf>(&mut buffer);
                mp::streambuf_ctor(buf);
                let vb = [0i32, 0x30];
                write_field(this, 0, vb.as_ptr());
                let custom = this.add(0x30).cast::<BasicIos>();
                mp::ios_ctor(custom);
                write_field(custom, offset_of!(BasicIos, prec), 37i64);
                assert_eq!(ctor(this, buf, 0, 1, 0), this);
                assert_eq!(base_of(this), custom);
                assert_eq!(custom.cast::<i32>().sub(1).read_unaligned(), 0x18);
                assert_eq!(read_field::<_, i64>(custom, offset_of!(BasicIos, prec)), 37);
                assert!(mp::ios_rdbuf_get(custom).is_null());
                assert_eq!(read_field::<_, *const Ptr>(custom, 0), CHAR_VTABLE);
                assert_eq!(ctor(this, buf, 0, 0, 1), this);
                let src = base_of(this);
                assert_eq!(src.cast::<u8>(), this.add(INPUT));
                assert_eq!(src.cast::<i32>().sub(1).read_unaligned(), 0);
                assert_eq!(mp::ios_rdbuf_get(src), buf);
                let loc: *mut [usize; 2] = read_field(src, offset_of!(BasicIos, ploc));
                assert!(!loc.is_null());
                count(this, 0x1_0000_0001);
                assert_eq!(move_ctor(dst, this, 1), dst);
                let base = base_of(dst);
                assert_eq!(gcount(dst), 0x1_0000_0001);
                assert_eq!(gcount(this), 0);
                assert!(mp::ios_rdbuf_get(base).is_null());
                assert_eq!(mp::ios_rdbuf_get(src), buf);
                assert_eq!(
                    read_field::<_, *mut [usize; 2]>(base, offset_of!(BasicIos, ploc)),
                    loc
                );
                assert_ne!(
                    read_field::<_, *mut [usize; 2]>(src, offset_of!(BasicIos, ploc)),
                    loc
                );
                dtor(this);
                dtor(dst);
                mp::streambuf_dtor(buf);
            }
        }
    }

    #[test]
    fn iostream_uses_two_vbptrs_and_swaps_format_but_keeps_buffers_and_counts() {
        unsafe {
            for dll in DLLS {
                let swap: unsafe extern "win64" fn(*mut u8, *mut u8) = transmute(addr(
                    dll,
                    "?swap@?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z",
                ));
                let mut left = [0u64; 17];
                let mut right = [0u64; 17];
                let mut a = [0u64; 14];
                let mut b = [0u64; 14];
                let x = odd::<u8>(&mut left);
                let y = odd::<u8>(&mut right);
                let first = odd::<Buf>(&mut a);
                let second = odd::<Buf>(&mut b);
                mp::streambuf_ctor(first);
                mp::streambuf_ctor(second);
                mp::iostream_ctor(x, first, 1);
                mp::iostream_ctor(y, second, 1);
                let xb = base_of(x);
                let yb = base_of(y);
                assert_eq!(xb.cast::<u8>(), x.add(DUPLEX));
                assert_eq!(base_of(x.add(0x10)), xb);
                assert_eq!(read_field::<_, *const Ptr>(xb, 0), IO_CHAR_VTABLE);
                count(x, 8);
                count(y, 13);
                write_field(xb, offset_of!(BasicIos, wide), 1i64);
                write_field(yb, offset_of!(BasicIos, wide), 42i64);
                swap(x, y);
                assert_eq!(read_field::<_, i64>(xb, offset_of!(BasicIos, wide)), 42);
                assert_eq!(read_field::<_, i64>(yb, offset_of!(BasicIos, wide)), 1);
                assert_eq!(mp::ios_rdbuf_get(xb), first);
                assert_eq!(mp::ios_rdbuf_get(yb), second);
                assert_eq!((gcount(x), gcount(y)), (8, 13));
                io_vbase_dtor(x);
                io_vbase_dtor(y);
                mp::streambuf_dtor(first);
                mp::streambuf_dtor(second);
            }
        }
    }

    #[test]
    fn prefix_and_numeric_extraction_retain_the_stream_locale_across_underflow() {
        const IMP: usize = size_of::<Buf>();
        const OBSERVED: usize = IMP + size_of::<usize>();
        unsafe extern "win64" fn underflow(buf: *mut Buf) -> i32 {
            let imp: *mut mp::Locimp = read_field(buf, IMP);
            let refs: u32 = read_field(imp, offset_of!(mp::Locimp, refs));
            write_field(buf, OBSERVED, refs);
            END
        }

        unsafe {
            let mut table = mp::BASIC_STREAMBUF_VTABLE;
            let function = underflow as *const ();
            crate::register_native_va(function as u64, function as usize);
            table[6] = Ptr(function);
            for dll in DLLS {
                let ipfx: unsafe extern "win64" fn(*mut u8, u8) -> u8 = transmute(addr(
                    dll,
                    "?_Ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z",
                ));
                let mut stream = [0u64; 17];
                let mut storage = [0u64; 16];
                let this = odd::<u8>(&mut stream);
                let buf = odd::<Buf>(&mut storage);
                mp::streambuf_ctor(buf);
                mp::istream_ctor(this, buf, 0, 1);
                let ios = base_of(this);
                let loc: *mut [usize; 2] = read_field(ios, offset_of!(BasicIos, ploc));
                let imp = mp::locimp_new_bool(0);
                assert!(!loc.is_null() && !imp.is_null());
                let mut owner = [0usize, imp as usize];
                assert_eq!(mp::locale::locale_assign(loc, &owner), loc);
                write_field(buf, IMP, imp);
                write_field(buf, 0, table.as_ptr());
                assert_eq!(ipfx(this, 0), 0);
                // The owner and stream each reference the implementation.
                // Prefix adds one temporary reference around underflow.
                assert_eq!(read_field::<_, u32>(buf, OBSERVED), 3);
                assert_eq!(read_field::<_, u32>(imp, offset_of!(mp::Locimp, refs)), 2);
                // Force the next underflow to occur in num_get rather than
                // the prefix, and verify the locale stays alive there too.
                ios::basic_clear_reraise(ios, 0, 0);
                write_field(ios, offset_of!(BasicIos, fmtfl), 0x200i32);
                write_field(buf, OBSERVED, 0u32);
                let number: unsafe extern "win64" fn(*mut u8, *mut i32) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAH@Z",
                    ));
                let mut out = 17;
                assert_eq!(number(this, &mut out), this);
                assert!(read_field::<_, u32>(buf, OBSERVED) >= 3);
                assert_eq!(read_field::<_, u32>(imp, offset_of!(mp::Locimp, refs)), 2);
                assert_ne!(ios::rdstate(ios) & FAIL, 0);
                vbase_dtor(this);
                mp::streambuf_dtor(buf);
                assert_eq!(read_field::<_, u32>(imp, offset_of!(mp::Locimp, refs)), 1);
                mp::locale::locale_dtor(&mut owner);
            }
        }
    }

    #[test]
    fn sentries_flush_ties_and_call_virtuals_in_order_even_on_failure() {
        static EVENTS: AtomicUsize = AtomicUsize::new(0);
        fn event(id: usize) {
            EVENTS
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| Some(n * 10 + id))
                .unwrap();
        }
        unsafe extern "win64" fn lock(_this: *mut Buf) {
            event(1);
        }
        unsafe extern "win64" fn sync(_this: *mut Buf) -> i32 {
            event(2);
            0
        }
        unsafe extern "win64" fn partial(_this: *mut Buf, dst: *mut u8, n: i64) -> i64 {
            event(3);
            if n > 0 {
                dst.write_unaligned(0x80);
                1
            } else {
                0
            }
        }
        unsafe extern "win64" fn unlock(_this: *mut Buf) {
            event(4);
        }
        unsafe extern "win64" fn fail_sync(_this: *mut Buf) -> i32 {
            event(5);
            -1
        }
        static REPORT: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn available(_this: *mut Buf) -> i64 {
            event(6);
            REPORT.load(Ordering::SeqCst) as i64
        }
        unsafe {
            let mut input = mp::BASIC_STREAMBUF_VTABLE;
            let mut tied = mp::BASIC_STREAMBUF_VTABLE;
            for (table, slot, addr) in [
                (&mut input as *mut [Ptr; 15], 1, lock as *const ()),
                (&mut input, 2, unlock as *const ()),
                (&mut input, 5, available as *const ()),
                (&mut input, 8, partial as *const ()),
                (&mut input, 13, fail_sync as *const ()),
                (&mut tied, 13, sync as *const ()),
            ] {
                crate::register_native_va(addr as u64, addr as usize);
                (*table)[slot] = Ptr(addr);
            }
            for dll in DLLS {
                let read: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "?read@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z",
                    ));
                let mut stream = [0u64; 17];
                let mut buffer = [0u64; 14];
                let mut output = [0u64; 17];
                let mut destination = [0u64; 14];
                let (this, buf) = narrow(&mut stream, &mut buffer, &mut []);
                let out = odd::<u8>(&mut output);
                let target = odd::<Buf>(&mut destination);
                mp::streambuf_ctor(target);
                mp::iostream_ctor(out, target, 1);
                write_field(buf, 0, input.as_ptr());
                write_field(target, 0, tied.as_ptr());
                let base = base_of(this);
                write_field(base, offset_of!(BasicIos, tiestr), out.add(0x10));
                EVENTS.store(0, Ordering::SeqCst);
                let mut data = [0xff; 4];
                assert_eq!(read(this, data.as_mut_ptr().add(1), 2), this);
                assert_eq!(data, [0xff, 0x80, 0xff, 0xff]);
                assert_eq!(gcount(this), 1);
                assert_eq!(ios::rdstate(base), EOF | FAIL);
                assert_eq!(EVENTS.swap(0, Ordering::SeqCst), 1234);
                assert_eq!(char_get(this), END);
                assert_eq!(EVENTS.swap(0, Ordering::SeqCst), 14);
                ios::basic_clear_reraise(base, 0, 0);
                assert_eq!(char_sync(this), -1);
                assert_eq!(ios::rdstate(base), BAD);
                assert_eq!(EVENTS.swap(0, Ordering::SeqCst), 1254);
                let readsome: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> i64 =
                    transmute(addr(
                        dll,
                        "?readsome@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z",
                    ));
                ios::basic_clear_reraise(base, 0, 0);
                REPORT.store(3, Ordering::SeqCst);
                assert_eq!(readsome(this, data.as_mut_ptr().add(1), 2), 1);
                assert_eq!(EVENTS.swap(0, Ordering::SeqCst), 12612344);
                assert_eq!(ios::rdstate(base), EOF | FAIL);
                ios::basic_clear_reraise(base, 0, 0);
                REPORT.store((-2i64) as usize, Ordering::SeqCst);
                assert_eq!(readsome(this, data.as_mut_ptr().add(1), 2), 0);
                assert_eq!(EVENTS.swap(0, Ordering::SeqCst), 1264);
                assert_eq!(ios::rdstate(base), EOF);
                vbase_dtor(this);
                io_vbase_dtor(out);
                mp::streambuf_dtor(target);
                mp::streambuf_dtor(buf);
            }
        }
    }

    #[test]
    fn rejected_output_keeps_the_character_and_manipulators_receive_the_correct_base() {
        unsafe extern "win64" fn manip_stream(this: *mut u8) -> *mut u8 {
            count(this, 64);
            this
        }
        unsafe extern "win64" fn manip_base(this: *mut BasicIos) -> *mut BasicIos {
            write_field(this, offset_of!(BasicIos, prec), 35i64);
            this
        }
        unsafe {
            for entry in [manip_stream as *const (), manip_base as *const ()] {
                crate::register_native_va(entry as u64, entry as usize);
            }
            for dll in DLLS {
                let extract:unsafe extern "win64" fn(*mut u8,*mut Buf)->*mut u8=transmute(addr(dll,
                    "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z"));
                let on_stream:unsafe extern "win64" fn(*mut u8,usize)->*mut u8=transmute(addr(dll,
                    "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z"));
                let on_base:unsafe extern "win64" fn(*mut u8,usize)->*mut u8=transmute(addr(dll,
                    "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z"));
                let mut stream = [0u64; 17];
                let mut buffer = [0u64; 14];
                let mut destination = [0u64; 14];
                let mut source = *b" ab\nc";
                let (this, buf) = narrow(&mut stream, &mut buffer, &mut source);
                let base = base_of(this);
                let target = odd::<Buf>(&mut destination);
                mp::streambuf_ctor(target);
                let mut bytes = [0x55; 6];
                let p = bytes.as_mut_ptr();
                mp::streambuf_setp2(target, p, p.add(1));
                assert_eq!(on_stream(this, manip_stream as *const () as usize), this);
                assert_eq!(gcount(this), 64);
                assert_eq!(on_base(this, manip_base as *const () as usize), this);
                assert_eq!(read_field::<_, i64>(base, offset_of!(BasicIos, prec)), 35);
                assert_eq!(char_get_streambuf(this, target), this);
                assert_eq!(gcount(this), 1);
                assert_eq!(mp::streambuf_sgetc(buf), b'a' as i32);
                assert_eq!(bytes[0], b' ');
                assert_eq!(extract(this, target), this);
                assert_eq!(ios::rdstate(base), FAIL);
                assert_eq!(gcount(this), 0);
                assert_eq!(mp::streambuf_sgetc(buf), b'a' as i32);
                ios::basic_clear_reraise(base, 0, 0);
                mp::streambuf_setp2(target, p.add(1), p.add(5));
                assert_eq!(extract(this, target), this);
                assert_eq!(gcount(this), 4);
                assert_eq!(ios::rdstate(base), EOF);
                assert_eq!(&bytes, b" ab\ncU");
                vbase_dtor(this);
                mp::streambuf_dtor(buf);
                mp::streambuf_dtor(target);
            }
        }
    }

    #[test]
    fn numeric_extraction_skips_space_preserves_gcount_and_checks_short_range() {
        unsafe {
            for dll in DLLS {
                let read_int: unsafe extern "win64" fn(*mut u8, *mut i32) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAH@Z",
                    ));
                let read_short: unsafe extern "win64" fn(*mut u8, *mut i16) -> *mut u8 =
                    transmute(addr(
                        dll,
                        "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAF@Z",
                    ));
                let mut stream = [0u64; 17];
                let mut buffer = [0u64; 14];
                let mut source = *b" \t123 -32769 32768 2134";
                let (this, buf) = narrow(&mut stream, &mut buffer, &mut source);
                let base = base_of(this);
                count(this, 9);
                let mut raw = [u64::MAX; 1];
                let dst = odd::<i32>(&mut raw);
                assert_eq!(read_int(this, dst), this);
                assert_eq!(dst.read_unaligned(), 123);
                assert_eq!(ios::rdstate(base), 0);
                assert_eq!(gcount(this), 9);
                assert_eq!(mp::streambuf_sgetc(buf), b' ' as i32);
                for value in [i16::MIN, i16::MAX] {
                    assert_eq!(read_short(this, dst.cast()), this);
                    assert_eq!(dst.cast::<i16>().read_unaligned(), value);
                    assert_eq!(dst.cast::<i16>().add(1).read_unaligned(), 0);
                    assert_eq!(ios::rdstate(base), FAIL);
                    assert_eq!(gcount(this), 9);
                    ios::basic_clear_reraise(base, 0, 0);
                }
                assert_eq!(read_short(this, dst.cast()), this);
                assert_eq!(dst.read_unaligned(), 2134);
                assert_eq!(ios::rdstate(base), EOF);
                assert_eq!(gcount(this), 9);
                assert_eq!((raw[0] >> 56, raw[0] & 0xffffff), (0xff, 0xffffff));
                vbase_dtor(this);
                mp::streambuf_dtor(buf);
            }
        }
    }
}
