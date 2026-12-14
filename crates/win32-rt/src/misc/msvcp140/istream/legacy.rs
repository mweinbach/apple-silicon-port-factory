// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c, dlls/msvcp90/{ios.c,msvcp90.h}
// and dlls/msvcp{60,80,90,100,110,120}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Earlier input streams share unformatted operations but have versioned
//! virtual-base layouts, stream state, locale ownership and seek rules.

use super::{
    base_of, count, gcount, ios::legacy as ios, rtti, sb::legacy as buffers, BasicIos, Buf, Fpos,
    Init, IostreamTable, Kind, Ptr, Seek, StreamTable, Wide, CHAR_NAMES, DUPLEX, END, FAIL, INPUT,
    SHORT_NAMES, WIDE_NAMES,
};
use crate::misc::msvcp140 as mp;
use std::mem::size_of;
use std::ptr;

const OLD_INPUT: usize = 0x10;
const OLD_DUPLEX: usize = 0x18;

macro_rules! table {
    ($v:literal,$count:literal,$inst:ident,$io:ident,$ctor:ident,$both:ident,
        $offset:expr,$names:ident,$iptr:ident,$ioptr:ident $(,$extra:expr)*) => {
        static $inst: StreamTable<$count> = StreamTable::$ctor(
            &raw const $inst, $offset, [$names[1],$names[3]],
            [Ptr(delete_input::<$v> as *const ()) $(,Ptr($extra as *const ()))*],
        );
        static $io: IostreamTable<$count> = IostreamTable::$both(
            &raw const $io,$names,
            [Ptr(delete_duplex::<$v> as *const ()) $(,Ptr($extra as *const ()))*],
        );
        pub(in crate::misc) const $iptr: *const Ptr = $inst.slots.as_ptr();
        pub(in crate::misc) const $ioptr: *const Ptr = $io.slots.as_ptr();
    };
}

macro_rules! old_table {
    ($v:literal,$inst:ident,$io:ident,$names:ident,$iptr:ident,$ioptr:ident) => {
        table!(
            $v,
            1,
            $inst,
            $io,
            legacy_stream,
            legacy_iostream,
            OLD_INPUT as u32,
            $names,
            $iptr,
            $ioptr
        );
    };
}
macro_rules! vc11 {
    ($inst:ident,$io:ident,$names:ident,$iptr:ident,$ioptr:ident) => {
        table!(
            110,
            3,
            $inst,
            $io,
            stream,
            iostream,
            INPUT as u32,
            $names,
            $iptr,
            $ioptr,
            ios::add_vtordisp1,
            ios::add_vtordisp2
        );
    };
}
macro_rules! vc12 {
    ($inst:ident,$io:ident,$names:ident,$iptr:ident,$ioptr:ident) => {
        table!(
            120,
            1,
            $inst,
            $io,
            stream,
            iostream,
            INPUT as u32,
            $names,
            $iptr,
            $ioptr
        );
    };
}
old_table!(60, C60, IO_C60, CHAR_NAMES, CHAR60, IO_CHAR60);
old_table!(60, S60, IO_S60, SHORT_NAMES, SHORT60, IO_SHORT60);
old_table!(80, C80, IO_C80, CHAR_NAMES, CHAR80, IO_CHAR80);
old_table!(80, W80, IO_W80, WIDE_NAMES, WIDE80, IO_WIDE80);
old_table!(80, S80, IO_S80, SHORT_NAMES, SHORT80, IO_SHORT80);
old_table!(90, C90, IO_C90, CHAR_NAMES, CHAR90, IO_CHAR90);
old_table!(90, W90, IO_W90, WIDE_NAMES, WIDE90, IO_WIDE90);
old_table!(90, S90, IO_S90, SHORT_NAMES, SHORT90, IO_SHORT90);
old_table!(100, C100, IO_C100, CHAR_NAMES, CHAR100, IO_CHAR100);
old_table!(100, W100, IO_W100, WIDE_NAMES, WIDE100, IO_WIDE100);
old_table!(100, S100, IO_S100, SHORT_NAMES, SHORT100, IO_SHORT100);
vc11!(C110, IO_C110, CHAR_NAMES, CHAR110, IO_CHAR110);
vc11!(W110, IO_W110, WIDE_NAMES, WIDE110, IO_WIDE110);
vc11!(S110, IO_S110, SHORT_NAMES, SHORT110, IO_SHORT110);
vc12!(C120, IO_C120, CHAR_NAMES, CHAR120, IO_CHAR120);
vc12!(W120, IO_W120, WIDE_NAMES, WIDE120, IO_WIDE120);
vc12!(S120, IO_S120, SHORT_NAMES, SHORT120, IO_SHORT120);

pub(super) fn register_static_vtables() {
    macro_rules! register {
        ($($id:ident),*) => {$(rtti::register_slots(&$id.slots);)*};
    }
    register!(C60, S60, IO_C60, IO_S60);
    register!(C80, S80, W80, IO_C80, IO_S80, IO_W80);
    register!(C90, S90, W90, IO_C90, IO_S90, IO_W90);
    register!(C100, S100, W100, IO_C100, IO_S100, IO_W100);
    register!(C110, S110, W110, IO_C110, IO_S110, IO_W110);
    register!(C120, S120, W120, IO_C120, IO_S120, IO_W120);
}

pub(in crate::misc) const fn vtable(version: u32, kind: Kind, duplex: bool) -> *const Ptr {
    let (ch, wide, short) = match (version, duplex) {
        (60, false) => (CHAR60, SHORT60, SHORT60),
        (80, false) => (CHAR80, WIDE80, SHORT80),
        (90, false) => (CHAR90, WIDE90, SHORT90),
        (100, false) => (CHAR100, WIDE100, SHORT100),
        (110, false) => (CHAR110, WIDE110, SHORT110),
        (120, false) => (CHAR120, WIDE120, SHORT120),
        (60, true) => (IO_CHAR60, IO_SHORT60, IO_SHORT60),
        (80, true) => (IO_CHAR80, IO_WIDE80, IO_SHORT80),
        (90, true) => (IO_CHAR90, IO_WIDE90, IO_SHORT90),
        (100, true) => (IO_CHAR100, IO_WIDE100, IO_SHORT100),
        (110, true) => (IO_CHAR110, IO_WIDE110, IO_SHORT110),
        (120, true) => (IO_CHAR120, IO_WIDE120, IO_SHORT120),
        _ => return ptr::null(),
    };
    match kind {
        Kind::Char => ch,
        Kind::Wide => wide,
        Kind::Short => short,
    }
}

static CHAR_VB_TABLE: [i32; 2] = [0, OLD_INPUT as i32];
static WIDE_VB_TABLE: [i32; 2] = [0, OLD_INPUT as i32];
static SHORT_VB_TABLE: [i32; 2] = [0, OLD_INPUT as i32];
static IO_CHAR_IN: [i32; 2] = [0, OLD_DUPLEX as i32];
static IO_CHAR_OUT: [i32; 2] = [0, 8];
static IO_WIDE_IN: [i32; 2] = [0, OLD_DUPLEX as i32];
static IO_WIDE_OUT: [i32; 2] = [0, 8];
pub(in crate::misc) const CHAR_VB: *const i32 = CHAR_VB_TABLE.as_ptr();
pub(in crate::misc) const WIDE_VB: *const i32 = WIDE_VB_TABLE.as_ptr();
pub(in crate::misc) const SHORT_VB: *const i32 = SHORT_VB_TABLE.as_ptr();
pub(in crate::misc) const IO_CHAR_VB1: *const i32 = IO_CHAR_IN.as_ptr();
pub(in crate::misc) const IO_CHAR_VB2: *const i32 = IO_CHAR_OUT.as_ptr();
pub(in crate::misc) const IO_WIDE_VB1: *const i32 = IO_WIDE_IN.as_ptr();
pub(in crate::misc) const IO_WIDE_VB2: *const i32 = IO_WIDE_OUT.as_ptr();

pub(in crate::misc) const fn vbtable(version: u32, kind: Kind) -> *const i32 {
    match (version >= 110, kind) {
        (false, Kind::Char) => CHAR_VB,
        (false, Kind::Wide) => WIDE_VB,
        (false, Kind::Short) => SHORT_VB,
        (true, Kind::Char) => super::CHAR_VB,
        (true, Kind::Wide) => super::WIDE_VB,
        (true, Kind::Short) => super::SHORT_VB,
    }
}

fn offset(version: u32, duplex: bool) -> usize {
    match (version >= 110, duplex) {
        (false, false) => OLD_INPUT,
        (false, true) => OLD_DUPLEX,
        (true, false) => INPUT,
        (true, true) => DUPLEX,
    }
}

unsafe fn construct(
    version: u32,
    this: *mut u8,
    kind: Kind,
    duplex: bool,
    most: i32,
    init: Init,
) -> *mut u8 {
    if this.is_null() {
        return this;
    }
    mp::ensure_vtables_registered();
    if most != 0 {
        if duplex {
            let (a, b) = match (version >= 110, kind == Kind::Char) {
                (false, true) => (IO_CHAR_VB1, IO_CHAR_VB2),
                (false, false) => (IO_WIDE_VB1, IO_WIDE_VB2),
                (true, true) => (super::IO_CHAR_VB1, super::IO_CHAR_VB2),
                (true, false) => (super::IO_WIDE_VB1, super::IO_WIDE_VB2),
            };
            mp::write_field(this, 0, a);
            mp::write_field(this, 0x10, b);
        } else {
            mp::write_field(this, 0, vbtable(version, kind));
        }
    }
    let base = base_of(this);
    if base.is_null() {
        return this;
    }
    if most != 0 {
        ios::basic_ctor(version, base, kind);
    }
    // Before VC11 the last four bytes before basic_ios are part of the
    // stream count or a vbptr, so there is no displacement write.
    if version >= 110 {
        let actual = (base as usize).wrapping_sub(this as usize);
        base.cast::<i32>()
            .wrapping_sub(1)
            .write_unaligned(actual.wrapping_sub(offset(version, duplex)) as i32);
    }
    mp::write_field(base, 0, vtable(version, kind, duplex));
    count(this, 0);
    match init {
        Init::Buffer(buf, std) if kind == Kind::Char => ios::char_init(version, base, buf, std),
        Init::Buffer(buf, std) => ios::wide_init(version, base.cast(), buf.cast(), std),
        Init::Uninitialized => ios::register_standard(version, base),
        Init::NoInit => {}
        Init::Move(rhs) => {
            // basic_ios::move exchanges formatting and locale ownership.
            // Initialize the destination so the source receives valid defaults.
            if kind == Kind::Char {
                ios::char_init(version, base, ptr::null_mut(), 0);
            } else {
                ios::wide_init(version, base.cast(), ptr::null_mut(), 0);
            }
            let src = base_of(rhs);
            if src.is_null() {
                return this;
            }
            if kind == Kind::Char {
                ios::char_move(version, base, src);
            } else {
                ios::wide_move(version, base.cast(), src.cast());
            }
            if !duplex {
                count(this, gcount(rhs));
                count(rhs, 0);
            }
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_init<const V: u32>(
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
    construct(V, this, Kind::Char, false, most, init)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ctor_init<const V: u32>(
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
    construct(V, this, Kind::Wide, false, most, init)
}
pub(in crate::misc) unsafe extern "win64" fn short_ctor_init<const V: u32>(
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
    construct(V, this, Kind::Short, false, most, init)
}
pub(in crate::misc) unsafe extern "win64" fn char_ctor<const V: u32>(
    this: *mut u8,
    buf: *mut Buf,
    isstd: u8,
    most: i32,
) -> *mut u8 {
    char_ctor_init::<V>(this, buf, isstd, 0, most)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ctor<const V: u32>(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    most: i32,
) -> *mut u8 {
    wide_ctor_init::<V>(this, buf, isstd, 0, most)
}
pub(in crate::misc) unsafe extern "win64" fn short_ctor<const V: u32>(
    this: *mut u8,
    buf: *mut Wide,
    isstd: u8,
    most: i32,
) -> *mut u8 {
    short_ctor_init::<V>(this, buf, isstd, 0, most)
}

macro_rules! constructors {
    ($kind:ident,$ty:ty,$uninit:ident,$io:ident,$move:ident,$io_move:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $uninit<const V: u32>(
            this: *mut u8,
            _tag: i32,
            most: i32,
        ) -> *mut u8 {
            construct(V, this, Kind::$kind, false, most, Init::Uninitialized)
        }
        pub(in crate::misc) unsafe extern "win64" fn $io<const V: u32>(
            this: *mut u8,
            buf: *mut $ty,
            most: i32,
        ) -> *mut u8 {
            construct(
                V,
                this,
                Kind::$kind,
                true,
                most,
                Init::Buffer(buf.cast(), 0),
            )
        }
        pub(in crate::misc) unsafe extern "win64" fn $move<const V: u32>(
            this: *mut u8,
            rhs: *mut u8,
            most: i32,
        ) -> *mut u8 {
            construct(V, this, Kind::$kind, false, most, Init::Move(rhs))
        }
        pub(in crate::misc) unsafe extern "win64" fn $io_move<const V: u32>(
            this: *mut u8,
            rhs: *mut u8,
            most: i32,
        ) -> *mut u8 {
            construct(V, this, Kind::$kind, true, most, Init::Move(rhs))
        }
    };
}
constructors!(
    Char,
    Buf,
    char_uninitialized,
    io_char_ctor,
    char_move,
    io_char_move
);
constructors!(
    Wide,
    Wide,
    wide_uninitialized,
    io_wide_ctor,
    wide_move,
    io_wide_move
);
constructors!(
    Short,
    Wide,
    short_uninitialized,
    io_short_ctor,
    short_move,
    io_short_move
);

pub(in crate::misc) unsafe fn copy_gcount(dst: *mut u8, src: *const u8) {
    count(dst, gcount(src));
}

// VC6 basic_istream and basic_iostream implicitly export a copy constructor
// (taking the MSVC virtual-base hidden `most` parameter) and a copy
// assignment operator. When `most != 0`, this installs the vbtable(s) and
// copy-constructs the shared virtual basic_ios base; when `most == 0`, the
// enclosing derived class owns the vbtable(s) and virtual basic_ios base.
unsafe fn copy_stream60(
    this: *mut u8,
    rhs: *const u8,
    short: bool,
    duplex: bool,
    most: i32,
) -> *mut u8 {
    if this.is_null() || rhs.is_null() {
        return ptr::null_mut();
    }
    if ptr::eq(this, rhs) {
        return this;
    }
    mp::ensure_vtables_registered();
    let kind = if short { Kind::Short } else { Kind::Char };
    if most != 0 {
        let src_base = base_of(rhs.cast_mut());
        if src_base.is_null() {
            return ptr::null_mut();
        }
        if duplex {
            let (a, b) = if short {
                (IO_WIDE_VB1, IO_WIDE_VB2)
            } else {
                (IO_CHAR_VB1, IO_CHAR_VB2)
            };
            mp::write_field(this, 0, a);
            mp::write_field(this, 0x10, b);
        } else {
            mp::write_field(this, 0, vbtable(60, kind));
        }
        let dst_base = base_of(this);
        if dst_base.is_null() || ios::basic_copy60(dst_base, src_base, short).is_null() {
            return ptr::null_mut();
        }
    }
    let dst_base = base_of(this);
    if !dst_base.is_null() {
        mp::write_field(dst_base, 0, vtable(60, kind, duplex));
    }
    count(this, gcount(rhs));
    this
}

// C++98 [class.copy]/13 leaves virtual-base assignment count unspecified;
// assigning the shared basic_ios once avoids duplicating copyfmt callbacks.
unsafe fn assign_stream60(this: *mut u8, rhs: *const u8, short: bool) -> *mut u8 {
    if this.is_null() {
        return ptr::null_mut();
    }
    if rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    let dst_base = base_of(this);
    let src_base = base_of(rhs.cast_mut());
    if !dst_base.is_null() && !src_base.is_null() {
        if ios::basic_assign_inner60(dst_base, src_base, short).is_null() {
            return ptr::null_mut();
        }
    }
    count(this, gcount(rhs));
    this
}

pub(in crate::misc) unsafe extern "win64" fn copy60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
    most: i32,
) -> *mut u8 {
    copy_stream60(this, rhs, SHORT, false, most)
}

pub(in crate::misc) unsafe extern "win64" fn io_copy60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
    most: i32,
) -> *mut u8 {
    copy_stream60(this, rhs, SHORT, true, most)
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    assign_stream60(this, rhs, SHORT)
}

pub(in crate::misc) unsafe extern "win64" fn io_assign60<const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    assign_stream60(this, rhs, SHORT)
}

unsafe fn destroy(version: u32, base: *mut u8, duplex: bool) {
    if duplex {
        super::IO_DTOR(base);
    } else {
        super::DTOR(base);
    }
    ios::base_dtor(version, base.cast());
}

pub(in crate::misc) unsafe extern "win64" fn vbase_dtor<const V: u32>(this: *mut u8) {
    if !this.is_null() {
        destroy(V, this.add(offset(V, false)), false);
    }
}
pub(in crate::misc) unsafe extern "win64" fn io_vbase_dtor<const V: u32>(this: *mut u8) {
    if !this.is_null() {
        destroy(V, this.add(offset(V, true)), true);
    }
}

unsafe fn delete<const SIZE: usize>(
    version: u32,
    base: *mut u8,
    flags: u32,
    duplex: bool,
) -> *mut u8 {
    if base.is_null() {
        return base;
    }
    let disp = if version >= 110 {
        base.cast::<i32>().wrapping_sub(1).read_unaligned() as isize
    } else {
        0
    };
    let actual = offset(version, duplex) as isize + disp;
    let obj = base.wrapping_offset(-actual).cast::<[u8; SIZE]>();
    rtti::deleting_dtor(obj, flags, |p| {
        destroy(version, p.cast::<u8>().wrapping_offset(actual), duplex)
    })
    .cast()
}
unsafe extern "win64" fn delete_input<const V: u32>(base: *mut u8, flags: u32) -> *mut u8 {
    if V >= 110 {
        delete::<{ INPUT + size_of::<BasicIos>() }>(V, base, flags, false)
    } else {
        delete::<{ OLD_INPUT + size_of::<BasicIos>() }>(V, base, flags, false)
    }
}
unsafe extern "win64" fn delete_duplex<const V: u32>(base: *mut u8, flags: u32) -> *mut u8 {
    if V >= 110 {
        delete::<{ DUPLEX + size_of::<BasicIos>() }>(V, base, flags, true)
    } else {
        delete::<{ OLD_DUPLEX + size_of::<BasicIos>() }>(V, base, flags, true)
    }
}

pub(super) unsafe fn seek_before_vc11(version: u32, this: *mut u8, how: Seek) -> *mut u8 {
    let base = base_of(this);
    if base.is_null() {
        return this;
    }
    // VC6–VC10 perform these calls directly without a sentry. They clear
    // existing failure state without dispatching, or clear it after success.
    if ios::fail(version, base) == 0 {
        let buf = mp::ios_rdbuf_get(base);
        let mut out = [-1, 0, 0];
        match how {
            Seek::Offset(off, way) => buffers::pubseekoff(version, buf, &mut out, off, way, 1),
            Seek::Position(pos) => buffers::pubseekpos(version, buf, &mut out, pos, 1),
        };
        if out[0] == -1 && out[1] == 0 && out[2] as i32 == 0 {
            ios::basic_setstate_reraise(version, base, FAIL, 0);
            return this;
        }
    }
    ios::basic_clear_reraise(version, base, 0, 0);
    this
}

// The Win64 member ABI uses byte and 16-bit arguments in registers. Keep
// explicit signatures for the ABI adapter rather than a machine-word thunk.
pub(in crate::misc) unsafe extern "win64" fn char_ipfx<const V: u32>(
    this: *mut u8,
    noskip: u8,
) -> u8 {
    super::check_prefix(V, this, Kind::Char, noskip)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ipfx<const V: u32>(
    this: *mut u8,
    noskip: u8,
) -> u8 {
    super::check_prefix(V, this, Kind::Wide, noskip)
}
pub(in crate::misc) unsafe extern "win64" fn short_ipfx<const V: u32>(
    this: *mut u8,
    noskip: u8,
) -> u8 {
    super::check_prefix(V, this, Kind::Short, noskip)
}
pub(in crate::misc) unsafe extern "win64" fn char_get<const V: u32>(this: *mut u8) -> i32 {
    super::single(V, this, Kind::Char, true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_get<const V: u32>(this: *mut u8) -> u16 {
    super::single(V, this, Kind::Wide, true) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_peek<const V: u32>(this: *mut u8) -> i32 {
    super::single(V, this, Kind::Char, false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_peek<const V: u32>(this: *mut u8) -> u16 {
    super::single(V, this, Kind::Wide, false) as u16
}
pub(in crate::misc) unsafe extern "win64" fn char_get_ch<const V: u32>(
    this: *mut u8,
    dst: *mut u8,
) -> *mut u8 {
    let ch = char_get::<V>(this);
    if ch != END && !dst.is_null() {
        dst.write_unaligned(ch as u8);
    }
    this
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_ch<const V: u32>(
    this: *mut u8,
    dst: *mut u16,
) -> *mut u8 {
    let ch = wide_get::<V>(this);
    if ch != u16::MAX && !dst.is_null() {
        dst.write_unaligned(ch);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_get_str_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
    delim: u8,
) -> *mut u8 {
    super::string(V, this, Kind::Char, dst, n, delim.into(), false)
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_str_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
    delim: u16,
) -> *mut u8 {
    super::string(V, this, Kind::Wide, dst.cast(), n, delim.into(), false)
}
pub(in crate::misc) unsafe extern "win64" fn char_getline_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u8,
    n: i64,
    delim: u8,
) -> *mut u8 {
    super::string(V, this, Kind::Char, dst, n, delim.into(), true)
}
pub(in crate::misc) unsafe extern "win64" fn wide_getline_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u16,
    n: i64,
    delim: u16,
) -> *mut u8 {
    super::string(V, this, Kind::Wide, dst.cast(), n, delim.into(), true)
}
pub(in crate::misc) unsafe extern "win64" fn char_get_streambuf_delim<const V: u32>(
    this: *mut u8,
    out: *mut Buf,
    delim: u8,
) -> *mut u8 {
    super::transfer(V, this, Kind::Char, out, Some(delim.into()))
}
pub(in crate::misc) unsafe extern "win64" fn wide_get_streambuf_delim<const V: u32>(
    this: *mut u8,
    out: *mut Wide,
    delim: u16,
) -> *mut u8 {
    super::transfer(V, this, Kind::Wide, out.cast(), Some(delim.into()))
}
pub(in crate::misc) unsafe extern "win64" fn char_ignore<const V: u32>(
    this: *mut u8,
    n: i64,
    delim: i32,
) -> *mut u8 {
    super::ignore(V, this, Kind::Char, n, delim)
}
pub(in crate::misc) unsafe extern "win64" fn wide_ignore<const V: u32>(
    this: *mut u8,
    n: i64,
    delim: u16,
) -> *mut u8 {
    super::ignore(V, this, Kind::Wide, n, super::meta(delim))
}
pub(in crate::misc) unsafe extern "win64" fn char_putback<const V: u32>(
    this: *mut u8,
    ch: u8,
) -> *mut u8 {
    super::push_back(V, this, Kind::Char, Some(ch.into()))
}
pub(in crate::misc) unsafe extern "win64" fn wide_putback<const V: u32>(
    this: *mut u8,
    ch: u16,
) -> *mut u8 {
    super::push_back(V, this, Kind::Wide, Some(ch))
}

// Versions 80 and 90 additionally expose checked block extraction. The
// extra capacity argument passes through unchanged to _Sgetn_s.
macro_rules! block_methods {
    ($kind:ident,$unit:ty,$get:ident,$line:ident,$read:ident,$some:ident,$read_s:ident,$some_s:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $get<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            n: i64,
        ) -> *mut u8 {
            super::string(V, this, Kind::$kind, dst.cast(), n, b'\n' as i32, false)
        }
        pub(in crate::misc) unsafe extern "win64" fn $line<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            n: i64,
        ) -> *mut u8 {
            super::string(V, this, Kind::$kind, dst.cast(), n, b'\n' as i32, true)
        }
        pub(in crate::misc) unsafe extern "win64" fn $read<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            n: i64,
        ) -> *mut u8 {
            super::read(V, this, Kind::$kind, dst.cast(), usize::MAX, n)
        }
        pub(in crate::misc) unsafe extern "win64" fn $some<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            n: i64,
        ) -> i64 {
            super::readsome(V, this, Kind::$kind, dst.cast(), usize::MAX, n)
        }
        pub(in crate::misc) unsafe extern "win64" fn $read_s<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            capacity: usize,
            n: i64,
        ) -> *mut u8 {
            super::read(V, this, Kind::$kind, dst.cast(), capacity, n)
        }
        pub(in crate::misc) unsafe extern "win64" fn $some_s<const V: u32>(
            this: *mut u8,
            dst: *mut $unit,
            capacity: usize,
            n: i64,
        ) -> i64 {
            super::readsome(V, this, Kind::$kind, dst.cast(), capacity, n)
        }
    };
}
block_methods!(
    Char,
    u8,
    char_get_str,
    char_getline,
    char_read,
    char_readsome,
    char_read_s,
    char_readsome_s
);
block_methods!(
    Wide,
    u16,
    wide_get_str,
    wide_getline,
    wide_read,
    wide_readsome,
    wide_read_s,
    wide_readsome_s
);

macro_rules! stream_methods {
    ($kind:ident,$ty:ty,$get:ident,$read:ident,$unget:ident,$sync:ident,$seek:ident,$pos:ident,$tell:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $get<const V: u32>(
            this: *mut u8,
            out: *mut $ty,
        ) -> *mut u8 {
            super::transfer(V, this, Kind::$kind, out.cast(), Some(b'\n' as i32))
        }
        pub(in crate::misc) unsafe extern "win64" fn $read<const V: u32>(
            this: *mut u8,
            out: *mut $ty,
        ) -> *mut u8 {
            super::transfer(V, this, Kind::$kind, out.cast(), None)
        }
        pub(in crate::misc) unsafe extern "win64" fn $unget<const V: u32>(
            this: *mut u8,
        ) -> *mut u8 {
            super::push_back(V, this, Kind::$kind, None)
        }
        pub(in crate::misc) unsafe extern "win64" fn $sync<const V: u32>(this: *mut u8) -> i32 {
            super::sync(V, this, Kind::$kind)
        }
        pub(in crate::misc) unsafe extern "win64" fn $seek<const V: u32>(
            this: *mut u8,
            off: i64,
            way: i32,
        ) -> *mut u8 {
            super::seek(V, this, Kind::$kind, Seek::Offset(off, way))
        }
        pub(in crate::misc) unsafe extern "win64" fn $pos<const V: u32>(
            this: *mut u8,
            pos: *const Fpos,
        ) -> *mut u8 {
            super::seek(V, this, Kind::$kind, Seek::Position(pos))
        }
        pub(in crate::misc) unsafe extern "win64" fn $tell<const V: u32>(
            this: *mut u8,
            out: *mut Fpos,
        ) -> *mut Fpos {
            super::tell(V, this, Kind::$kind, out)
        }
    };
}
stream_methods!(
    Char,
    Buf,
    char_get_streambuf,
    char_read_streambuf,
    char_unget,
    char_sync,
    char_seekg,
    char_seekg_pos,
    char_tellg
);
stream_methods!(
    Wide,
    Wide,
    wide_get_streambuf,
    wide_read_streambuf,
    wide_unget,
    wide_sync,
    wide_seekg,
    wide_seekg_pos,
    wide_tellg
);
pub(in crate::misc) unsafe extern "win64" fn short_read_streambuf<const V: u32>(
    this: *mut u8,
    out: *mut Wide,
) -> *mut u8 {
    super::transfer(V, this, Kind::Short, out.cast(), None)
}
// File and string streams have the same inheritance tree in VC6–VC9.
// Their embedded buffer follows the nonvirtual part, and the shared
// basic_ios virtual base follows that buffer in a complete object.
pub(in crate::misc) const fn derived_offset(mode: u8) -> usize {
    match mode {
        1 => 16,
        2 => 8,
        3 => 24,
        _ => panic!("invalid stream class"),
    }
}

#[repr(C)]
pub(in crate::misc) struct DerivedTables {
    pub(in crate::misc) input: rtti::DerivedStreamTable,
    pub(in crate::misc) output: rtti::DerivedStreamTable,
    pub(in crate::misc) duplex: rtti::DerivedIostreamTable,
    pub(in crate::misc) vb_in: [i32; 2],
    pub(in crate::misc) vb_out: [i32; 2],
    pub(in crate::misc) vb_first: [i32; 2],
    pub(in crate::misc) vb_second: [i32; 2],
}

impl DerivedTables {
    /// Children and deleting destructors are ordered input, output, duplex.
    /// Parents are ordered basic_iostream, basic_istream, basic_ostream, basic_ios.
    pub(in crate::misc) const fn new(
        base: *const Self,
        buffer_size: usize,
        children: [&[u8]; 3],
        parents: [&[u8]; 4],
        deleters: [Ptr; 3],
    ) -> Self {
        assert!(buffer_size % 8 == 0 && buffer_size <= i32::MAX as usize - 24);
        let input = (derived_offset(1) + buffer_size) as u32;
        let output = (derived_offset(2) + buffer_size) as u32;
        let duplex = (derived_offset(3) + buffer_size) as u32;
        // Form raw pointers only. The containing static is being initialized.
        unsafe {
            Self {
                input: rtti::DerivedStreamTable::legacy_derived_stream(
                    &raw const (*base).input,
                    input,
                    [children[0], parents[1], parents[3]],
                    [deleters[0]],
                ),
                output: rtti::DerivedStreamTable::legacy_derived_stream(
                    &raw const (*base).output,
                    output,
                    [children[1], parents[2], parents[3]],
                    [deleters[1]],
                ),
                duplex: rtti::DerivedIostreamTable::legacy_derived_iostream(
                    &raw const (*base).duplex,
                    duplex,
                    [children[2], parents[0], parents[1], parents[2], parents[3]],
                    [deleters[2]],
                ),
                vb_in: [0, input as i32],
                vb_out: [0, output as i32],
                vb_first: [0, duplex as i32],
                vb_second: [0, duplex as i32 - 16],
            }
        }
    }

    pub(in crate::misc) fn register(&self) {
        rtti::register_slots(&self.input.slots);
        rtti::register_slots(&self.output.slots);
        rtti::register_slots(&self.duplex.slots);
    }

    pub(in crate::misc) fn vbptrs(&self, mode: u8) -> (*const i32, *const i32) {
        match mode {
            1 => (self.vb_in.as_ptr(), ptr::null()),
            2 => (self.vb_out.as_ptr(), ptr::null()),
            3 => (self.vb_first.as_ptr(), self.vb_second.as_ptr()),
            _ => unreachable!("invalid derived stream class"),
        }
    }

    pub(in crate::misc) fn vtable(&self, mode: u8) -> *const Ptr {
        match mode {
            1 => self.input.slots.as_ptr(),
            2 => self.output.slots.as_ptr(),
            3 => self.duplex.slots.as_ptr(),
            _ => unreachable!("invalid derived stream class"),
        }
    }
}

pub(in crate::misc) unsafe fn initialize_derived(
    version: u32,
    this: *mut u8,
    kind: Kind,
    ctor_mode: u8,
    most: i32,
    vb1: *const i32,
    vb2: *const i32,
) -> *mut BasicIos {
    if this.is_null() {
        return ptr::null_mut();
    }
    mp::ensure_vtables_registered();
    if most != 0 {
        mp::write_field(this, 0, vb1);
        if ctor_mode == 3 {
            mp::write_field(this, 16, vb2);
        }
    }
    let base = base_of(this);
    if most != 0 && !base.is_null() {
        ios::basic_ctor(version, base, kind);
    }
    base
}

pub(in crate::misc) unsafe fn finish_derived(
    version: u32,
    this: *mut u8,
    base: *mut BasicIos,
    kind: Kind,
    ctor_mode: u8,
    buf: *mut Buf,
    vtable: *const Ptr,
) {
    if base.is_null() {
        return;
    }
    if ctor_mode != 2 {
        count(this, 0);
    }
    if kind == Kind::Char {
        ios::char_init(version, base, buf, 0);
    } else {
        ios::wide_init(version, base.cast(), buf.cast(), 0);
    }
    mp::write_field(base, 0, vtable);
}

pub(in crate::misc) unsafe fn destroy_derived(
    version: u32,
    base: *mut BasicIos,
    ctor_mode: u8,
    owns_virtual_base: bool,
) {
    if base.is_null() {
        return;
    }
    match ctor_mode {
        1 => super::DTOR(base.cast()),
        2 => mp::ostream_dtor(base.cast()),
        3 => super::IO_DTOR(base.cast()),
        _ => unreachable!("invalid derived stream class"),
    }
    if owns_virtual_base {
        ios::base_dtor(version, base);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::misc::msvcp140::{read_field, write_field};
    use std::mem::transmute;

    const VERSIONS: [u32; 6] = [60, 80, 90, 100, 110, 120];

    #[derive(Clone, Copy)]
    struct Class(u32, &'static str);
    impl Class {
        fn entry(self, class: &str, method: &str, tail: &str) -> *const () {
            let Self(version, ty) = self;
            let dll = format!("msvcp{version}.dll");
            let symbol =
                format!("{method}?$basic_{class}@{ty}U?$char_traits@{ty}@std@@@std@@{tail}");
            crate::lookup(&dll, &symbol).unwrap_or_else(|| panic!("missing {dll}!{symbol}"))
        }
        fn input(self, method: &str, tail: &str) -> *const () {
            self.entry("istream", method, tail)
        }

        unsafe fn start(self, this: *mut u8, buf: *mut Buf, source: &mut [u8], units: usize) {
            let ty = self.1;
            let buffer = |method, tail: &str| self.entry("streambuf", method, tail);
            let init: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                transmute(buffer("??0", "IEAA@XZ"));
            let setg: unsafe extern "win64" fn(*mut Buf, *mut u8, *mut u8, *mut u8) =
                transmute(buffer("?setg@", &format!("IEAAXPEA{ty}00@Z")));
            let ctor: unsafe extern "win64" fn(*mut u8, *mut Buf, u8, i32) -> *mut u8 =
                transmute(self.input(
                    "??0",
                    &format!("QEAA@PEAV?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@1@_N@Z"),
                ));
            assert_eq!(init(buf), buf);
            let width = if ty == "D" { 1 } else { 2 };
            let start = source.as_mut_ptr().add(1);
            assert!(1 + units * width <= source.len());
            setg(buf, start, start, start.add(units * width));
            assert_eq!(ctor(this, buf, 0, 1), this);
        }

        unsafe fn finish(self, this: *mut u8, buf: *mut Buf) {
            let dtor: unsafe extern "win64" fn(*mut u8) = transmute(self.input("??_D", "QEAAXXZ"));
            let release: unsafe extern "win64" fn(*mut Buf) =
                transmute(self.entry("streambuf", "??1", "UEAA@XZ"));
            dtor(this);
            release(buf);
        }
    }

    fn classes() -> impl Iterator<Item = Class> {
        VERSIONS.into_iter().flat_map(|v| {
            ["D", "G", "_W"]
                .into_iter()
                .filter(move |ty| v != 60 || *ty != "_W")
                .map(move |ty| Class(v, ty))
        })
    }

    unsafe fn odd<T>(storage: &mut [u64]) -> *mut T {
        storage.as_mut_ptr().cast::<u8>().add(3).cast()
    }

    pub(in super::super) unsafe fn with_streams(
        text: &[u8],
        max_version: u32,
        mut test: impl FnMut(u32, &'static str, *mut u8),
    ) {
        for class @ Class(version, ty) in classes().filter(|class| class.0 <= max_version) {
            let mut stream = [u64::MAX; 18];
            let mut storage = [u64::MAX; 15];
            let (this, buf) = (odd::<u8>(&mut stream), odd::<Buf>(&mut storage));
            let width = if ty == "D" { 1 } else { 2 };
            let mut source = vec![0u8; text.len() * width + 1];
            for (i, byte) in text.iter().enumerate() {
                source[1 + i * width] = *byte;
            }
            class.start(this, buf, &mut source, text.len());
            test(version, ty, this);
            class.finish(this, buf);
        }
    }

    #[test]
    fn earlier_streams_use_their_own_virtual_base_and_number_facet() {
        unsafe {
            for class @ Class(version, ty) in classes() {
                let mut stream = [u64::MAX; 18];
                let mut storage = [u64::MAX; 15];
                let (this, buf) = (odd::<u8>(&mut stream), odd::<Buf>(&mut storage));
                let mut source = [0u8; 24];
                let text = b"X  123!";
                let width = if ty == "D" { 1 } else { 2 };
                for (n, unit) in text.iter().enumerate() {
                    source[1 + n * width] = *unit;
                }
                class.start(this, buf, &mut source, text.len());
                let base = base_of(this);
                let expected = if version >= 110 { 24 } else { 16 };
                assert_eq!(base.cast::<u8>(), this.add(expected));
                assert_eq!(
                    read_field::<_, *const ()>(this, 0),
                    class.input("??_8", "7B@")
                );
                assert_eq!(
                    read_field::<_, *const ()>(base, 0),
                    class.input("??_7", "6B@")
                );
                assert_eq!(mp::ios_rdbuf_get(base), buf);
                assert_eq!(ios::rdstate(version, base), 0);
                assert_eq!(gcount(this), 0);

                let read: unsafe extern "win64" fn(*mut u8, *mut u8, i64) -> *mut u8 =
                    transmute(class.input("?read@", &format!("QEAAAEAV12@PEA{ty}_J@Z")));
                let prefix: unsafe extern "win64" fn(*mut u8, u8) -> u8 = transmute(class.input(
                    if version == 60 { "?ipfx@" } else { "?_Ipfx@" },
                    "QEAA_N_N@Z",
                ));
                let number: unsafe extern "win64" fn(*mut u8, *mut i32) -> *mut u8 =
                    transmute(class.input("??5", "QEAAAEAV01@AEAH@Z"));
                let mut output = [0xcc; 8];
                let dst = output.as_mut_ptr().add(1);
                assert_eq!(read(this, dst, 1), this);
                assert_eq!(gcount(this), 1);
                assert_eq!(output[1], b'X');
                assert_eq!(output[1 + width], 0xcc);
                assert_eq!(prefix(this, 0), 1);
                assert_eq!(buffers::input(version, buf, width == 2, false), b'1' as i32);
                let value = dst.cast::<i32>();
                assert_eq!(number(this, value), this);
                assert_eq!(value.read_unaligned(), 123);
                assert_eq!(gcount(this), 1);
                assert_eq!(ios::rdstate(version, base), 0);
                assert_eq!(read(this, dst, 2), this);
                assert_eq!(output[1], b'!');
                assert_eq!(gcount(this), 1);
                assert_eq!(ios::rdstate(version, base), super::super::EOF | FAIL);
                let seek: unsafe extern "win64" fn(*mut u8, i64, i32) -> *mut u8 =
                    transmute(class.input(
                        "?seekg@",
                        if version == 60 {
                            "QEAAAEAV12@_JW4seekdir@ios_base@2@@Z"
                        } else {
                            "QEAAAEAV12@_JH@Z"
                        },
                    ));
                assert_eq!(seek(this, 0, 0), this);
                assert_eq!(
                    ios::rdstate(version, base),
                    if version < 110 { 0 } else { FAIL }
                );
                class.finish(this, buf);
                assert_eq!(
                    this.add(expected + size_of::<BasicIos>()).read_unaligned(),
                    0xff
                );
                assert_eq!((output[0], output[5]), (0xcc, 0xcc));
            }
        }
    }

    #[test]
    fn vc6_prefix_leaves_eof_detection_to_the_extractor() {
        unsafe {
            with_streams(b"  ", 120, |version, ty, this| {
                let name = if version == 60 { "?ipfx@" } else { "?_Ipfx@" };
                let prefix: unsafe extern "win64" fn(*mut u8, u8) -> u8 =
                    transmute(Class(version, ty).input(name, "QEAA_N_N@Z"));
                let base = base_of(this);
                assert_eq!(prefix(this, 0), u8::from(version == 60));
                assert_eq!(
                    ios::rdstate(version, base),
                    if version == 60 {
                        0
                    } else {
                        super::super::EOF | FAIL
                    },
                );
                assert_eq!(gcount(this), 0);
            });
        }
    }

    // The member function and the non-member character extractor take
    // identical explicit operands on x64. Only the member uses num_get.
    #[test]
    fn old_signed_short_extractors_leave_the_value_untouched_out_of_range() {
        unsafe {
            with_streams(b" -32769 32768 2134", 120, |v, ty, this| {
                let read_short: unsafe extern "win64" fn(*mut u8, *mut i16) -> *mut u8 =
                    transmute(Class(v, ty).input("??5", "QEAAAEAV01@AEAF@Z"));
                let mut raw = [0x59u8; 4];
                let dst = raw.as_mut_ptr().add(1).cast::<i16>();
                let base = base_of(this);
                for _ in 0..2 {
                    assert_eq!(read_short(this, dst), this);
                    assert_eq!(raw, [0x59; 4]);
                    assert_eq!(ios::rdstate(v, base), FAIL);
                    ios::basic_clear_reraise(v, base, 0, 0);
                }
                assert_eq!(read_short(this, dst), this);
                assert_eq!(dst.read_unaligned(), 2134);
                assert_eq!((raw[0], raw[3]), (0x59, 0x59));
                assert_eq!(ios::rdstate(v, base), super::super::EOF);
            });
        }
    }

    #[test]
    fn unsigned_short_member_reads_a_number_and_free_operator_reads_one_unit() {
        unsafe {
            with_streams(b" 65535 123!", 90, |version, ty, this| {
                if ty != "G" {
                    return;
                }
                type Reader = unsafe extern "win64" fn(*mut u8, *mut u16) -> *mut u8;
                let number: Reader =
                    transmute(Class(version, "G").input("??5", "QEAAAEAV01@AEAG@Z"));
                let dll = format!("msvcp{version}.dll");
                let unit: Reader = transmute(
                    crate::lookup(&dll, "??$?5GU?$char_traits@G@std@@@std@@YAAEAV?$basic_istream@GU?$char_traits@G@std@@@0@AEAV10@AEAG@Z").unwrap(),
                );
                let mut storage = [0x5au8; 4];
                let dst = storage.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(number(this, dst), this);
                assert_eq!(dst.read_unaligned(), u16::MAX);
                assert_eq!(unit(this, dst), this);
                assert_eq!(dst.read_unaligned(), b'1' as u16);
                assert_eq!(number(this, dst), this);
                assert_eq!(dst.read_unaligned(), 23);
                assert_eq!(unit(this, dst), this);
                assert_eq!(dst.read_unaligned(), b'!' as u16);
                assert_eq!(gcount(this), 0);
                assert_eq!((storage[0], storage[3]), (0x5a, 0x5a));
            });
        }
    }

    #[test]
    fn duplex_streams_reach_one_shared_ios_from_both_vbptrs() {
        unsafe {
            for class @ Class(version, ty) in classes() {
                let entry = |method, tail: &str| class.entry("iostream", method, tail);
                let ctor: unsafe extern "win64" fn(*mut u8, *mut Buf, i32) -> *mut u8 =
                    transmute(entry(
                        "??0",
                        &format!("QEAA@PEAV?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@1@@Z"),
                    ));
                let mut stream = [u64::MAX; 18];
                let this = odd::<u8>(&mut stream);
                assert_eq!(ctor(this, ptr::null_mut(), 1), this);
                let base = base_of(this);
                let expected = if version < 110 { 24 } else { 32 };
                assert_eq!(base.cast::<u8>(), this.add(expected));
                assert_eq!(base_of(this.add(16)), base);
                for (offset, part) in [(0, "istream"), (16, "ostream")] {
                    let symbol = format!("7B?$basic_{part}@{ty}U?$char_traits@{ty}@std@@@1@@");
                    assert_eq!(
                        read_field::<_, *const ()>(this, offset),
                        entry("??_8", &symbol)
                    );
                }
                assert_eq!(ios::rdstate(version, base), super::super::BAD);
                assert_eq!(gcount(this), 0);
                let vt: *const Ptr = read_field(base, 0);
                assert_eq!(vt.cast::<()>(), entry("??_7", "6B@"));
                let delete: unsafe extern "win64" fn(*mut u8, u32) -> *mut u8 =
                    transmute(vt.read_unaligned().0);
                assert_eq!(delete(base.cast(), 0), this);
                assert_eq!(
                    this.add(expected + size_of::<BasicIos>()).read_unaligned(),
                    0xff
                );
            }
        }
    }

    unsafe extern "win64" fn checked(
        _this: *mut Buf,
        dst: *mut u8,
        capacity: usize,
        n: i64,
    ) -> i64 {
        if capacity == 3 && n == 6 {
            dst.write_unaligned(b'#');
            1
        } else {
            0
        }
    }

    #[test]
    fn checked_reads_forward_capacity_through_the_extra_vc8_slot() {
        unsafe {
            for v in [80, 90] {
                let class = Class(v, "D");
                let mut stream = [u64::MAX; 18];
                let mut buffer = [u64::MAX; 15];
                let (this, buf) = (odd(&mut stream), odd(&mut buffer));
                let mut bytes = *b"01234567";
                class.start(this, buf, &mut bytes, 7);
                let original: *const Ptr = read_field(buf, 0);
                let mut table = [Ptr(ptr::null()); 14];
                ptr::copy_nonoverlapping(original, table.as_mut_ptr(), 14);
                table[7] = Ptr(checked as *const ());
                rtti::register_slots(&table);
                write_field(buf, 0, table.as_ptr());
                let read: unsafe extern "win64" fn(*mut u8, *mut u8, usize, i64) -> *mut u8 =
                    transmute(class.input("?_Read_s@", "QEAAAEAV12@PEAD_K_J@Z"));
                let mut dst = [0xcc; 5];
                assert_eq!(read(this, dst.as_mut_ptr().add(1), 3, 6), this);
                assert_eq!(dst, [0xcc, b'#', 0xcc, 0xcc, 0xcc]);
                assert_eq!(gcount(this), 1);
                assert_eq!(ios::rdstate(v, base_of(this)), FAIL | super::super::EOF);
                write_field(buf, 0, original);
                ios::basic_clear_reraise(v, base_of(this), 0, 0);
                let some: unsafe extern "win64" fn(*mut u8, *mut u8, usize, i64) -> i64 =
                    transmute(class.input("?_Readsome_s@", "QEAA_JPEAD_K_J@Z"));
                assert_eq!(some(this, dst.as_mut_ptr().add(1), 3, 3), 3);
                assert_eq!(dst, [0xcc, b'1', b'2', b'3', 0xcc]);
                assert_eq!(ios::rdstate(v, base_of(this)), 0);
                class.finish(this, buf);
            }
        }
    }

    #[test]
    fn vc6_istream_and_iostream_copy_ctor_and_assign_handle_vbase_and_gcount() {
        unsafe {
            type CopyCtor = unsafe extern "win64" fn(*mut u8, *const u8, i32) -> *mut u8;
            type Assign = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
            type Dtor = unsafe extern "win64" fn(*mut u8);
            for (ty, short) in [("D", false), ("G", true)] {
                let class = Class(60, ty);
                for (name, duplex) in [("istream", false), ("iostream", true)] {
                    let copy_ctor: CopyCtor =
                        transmute(class.entry(name, "??0", "QEAA@AEBV01@@Z"));
                    let copy_assign: Assign =
                        transmute(class.entry(name, "??4", "QEAAAEAV01@AEBV01@@Z"));
                    let vbase_dtor: Dtor = transmute(class.entry(name, "??_D", "QEAAXXZ"));
                    let expected_vt = class.entry(name, "??_7", "6B@");
                    assert!(copy_ctor(ptr::null_mut(), ptr::null(), 1).is_null());
                    assert!(copy_assign(ptr::null_mut(), ptr::null()).is_null());

                    let mut buf_mem = [0u64; 16];
                    let buf = odd::<Buf>(&mut buf_mem);
                    let init_buf: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                        transmute(class.entry("streambuf", "??0", "IEAA@XZ"));
                    let dtor_buf: unsafe extern "win64" fn(*mut Buf) =
                        transmute(class.entry("streambuf", "??1", "UEAA@XZ"));
                    assert_eq!(init_buf(buf), buf);

                    let mut src_mem = [0xeeu8; 160];
                    let mut dst_mem = [0xddu8; 160];
                    let mut sub_mem = [0xccu8; 200];
                    let src = src_mem.as_mut_ptr().add(1);
                    let dst = dst_mem.as_mut_ptr().add(1);
                    let sub = sub_mem.as_mut_ptr().add(1);
                    if duplex {
                        let io_ctor: unsafe extern "win64" fn(*mut u8, *mut Buf, i32) -> *mut u8 =
                            transmute(class.entry(
                                "iostream",
                                "??0",
                                &format!(
                                    "QEAA@PEAV?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@1@@Z"
                                ),
                            ));
                        assert_eq!(io_ctor(src, buf, 1), src);
                    } else {
                        let in_ctor: unsafe extern "win64" fn(
                            *mut u8,
                            *mut Buf,
                            u8,
                            i32,
                        ) -> *mut u8 = transmute(class.input(
                            "??0",
                            &format!(
                                "QEAA@PEAV?$basic_streambuf@{ty}U?$char_traits@{ty}@std@@@1@_N@Z"
                            ),
                        ));
                        assert_eq!(in_ctor(src, buf, 0, 1), src);
                    }
                    count(src, 37);
                    ios::set_width(60, base_of(src), 13);
                    ios::basic_setstate_reraise(60, base_of(src), FAIL, 0);
                    *ios::iword60(base_of(src), 3) = 777;

                    assert_eq!(copy_ctor(dst, src, 1), dst);
                    assert_eq!(gcount(dst), 37);
                    assert_eq!(read_field::<_, *const ()>(base_of(dst), 0), expected_vt);
                    assert_eq!(ios::width(60, base_of(dst)), 13);
                    assert_eq!(ios::rdstate(60, base_of(dst)), FAIL);
                    assert_eq!(mp::ios_rdbuf_get(base_of(dst)), buf);
                    if duplex {
                        assert_eq!(base_of(dst), base_of(dst.add(0x10)));
                    }

                    // most == 0 preserves caller's vbtable and pre-initialized virtual basic_ios.
                    let custom_vb = [0i32, 64];
                    write_field(sub, 0, custom_vb.as_ptr());
                    let sub_ios = sub.add(64).cast::<BasicIos>();
                    let kind = if short { Kind::Short } else { Kind::Char };
                    ios::basic_ctor(60, sub_ios, kind);
                    ios::set_width(60, sub_ios, 99);
                    assert_eq!(copy_ctor(sub, src, 0), sub);
                    assert_eq!(gcount(sub), 37);
                    assert_eq!(base_of(sub), sub_ios);
                    assert_eq!(ios::width(60, sub_ios), 99);
                    assert_eq!(read_field::<_, *const ()>(sub_ios, 0), expected_vt);

                    // Copy assignment updates virtual basic_ios and gcount without clobbering vbtable.
                    assert_eq!(copy_assign(sub, ptr::null()), sub);
                    assert_eq!(copy_assign(sub, sub), sub);
                    count(src, 88);
                    ios::set_width(60, base_of(src), 21);
                    assert_eq!(copy_assign(sub, src), sub);
                    assert_eq!(base_of(sub), sub_ios);
                    assert_eq!(gcount(sub), 88);
                    assert_eq!(ios::width(60, sub_ios), 21);
                    assert_eq!(*ios::iword60(sub_ios, 3), 777);

                    vbase_dtor(src);
                    vbase_dtor(dst);
                    ios::base_dtor(60, sub_ios);
                    dtor_buf(buf);
                }
            }
        }
    }
}
