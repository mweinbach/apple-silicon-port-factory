// Adapted from Wine 12.0-rc2 dlls/msvcp90/{ios.c,msvcp90.h}, using
// the Win64 msvcp140 and msvcp_win export specifications.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! MSVC basic_ostream with a virtual basic_ios base.

pub(in crate::misc) mod legacy;

use super::locale::Kind;
use super::num_put::{self, Number};
use super::rtti::{self, StreamTable};
use super::{
    ensure_vtables_registered, ios, ios_base_flags, ios_base_width_set, ios_good, ios_rdbuf_get,
    ios_tie_get, streambuf, BasicIos, BasicStreambuf as Buf, BasicStreambufW as Wide, WEOF_U16,
};
use crate::Ptr;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

const UNITBUF: i32 = 2;
const OCT: i32 = 0x400;
const HEX: i32 = 0x800;
const OCT_HEX: i32 = OCT | HEX;
const BASEFIELD: i32 = 0x200 | OCT_HEX;
const BAD: i32 = 4;
const FAIL: i32 = 2;
const OUT: i32 = 2;
const CUR: i32 = 1;
const IOS_OFFSET: usize = 0x10;
const STREAM_SIZE: usize = IOS_OFFSET + size_of::<BasicIos>();
const _: () = assert!(STREAM_SIZE == 0x70);

type Fpos = [i64; 3];

static CHAR_TABLE: StreamTable = StreamTable::stream(
    &raw const CHAR_TABLE,
    IOS_OFFSET as u32,
    [
        b".?AV?$basic_ostream@DU?$char_traits@D@std@@@std@@",
        b".?AV?$basic_ios@DU?$char_traits@D@std@@@std@@",
    ],
    [Ptr(deleting_dtor as *const ())],
);
static WIDE_TABLE: StreamTable = StreamTable::stream(
    &raw const WIDE_TABLE,
    IOS_OFFSET as u32,
    [
        b".?AV?$basic_ostream@_WU?$char_traits@_W@std@@@std@@",
        b".?AV?$basic_ios@_WU?$char_traits@_W@std@@@std@@",
    ],
    [Ptr(deleting_dtor as *const ())],
);
static SHORT_TABLE: StreamTable = StreamTable::stream(
    &raw const SHORT_TABLE,
    IOS_OFFSET as u32,
    [
        b".?AV?$basic_ostream@GU?$char_traits@G@std@@@std@@",
        b".?AV?$basic_ios@GU?$char_traits@G@std@@@std@@",
    ],
    [Ptr(deleting_dtor as *const ())],
);

pub(in crate::misc) const CHAR_VTABLE: *const Ptr = CHAR_TABLE.slots.as_ptr();
pub(in crate::misc) const WIDE_VTABLE: *const Ptr = WIDE_TABLE.slots.as_ptr();
pub(in crate::misc) const SHORT_VTABLE: *const Ptr = SHORT_TABLE.slots.as_ptr();
pub(in crate::misc) static CHAR_VBTABLE: [i32; 2] = [0, IOS_OFFSET as i32];
pub(in crate::misc) static WIDE_VBTABLE: [i32; 2] = [0, IOS_OFFSET as i32];
pub(in crate::misc) static SHORT_VBTABLE: [i32; 2] = [0, IOS_OFFSET as i32];

pub(super) fn register_static_vtables() {
    rtti::register_slots(&CHAR_TABLE.slots);
    rtti::register_slots(&WIDE_TABLE.slots);
    rtti::register_slots(&SHORT_TABLE.slots);
    legacy::register_static_vtables();
}

#[inline]
unsafe fn base(this: *mut u8) -> *mut BasicIos {
    if this.is_null() {
        ptr::null_mut()
    } else {
        super::stream_ios(this)
    }
}

// Only a most-derived constructor installs the vbptr and constructs the
// virtual base. A derived class can put basic_ios at a different offset.
unsafe fn construct_base(this: *mut u8, kind: Kind, most_derived: i32) -> *mut BasicIos {
    if this.is_null() {
        return ptr::null_mut();
    }
    ensure_vtables_registered();
    let (vbtable, vtable) = match kind {
        Kind::Char => (&CHAR_VBTABLE, CHAR_VTABLE),
        Kind::Wide => (&WIDE_VBTABLE, WIDE_VTABLE),
        Kind::Short => (&SHORT_VBTABLE, SHORT_VTABLE),
    };
    if most_derived != 0 {
        this.cast::<*const i32>().write_unaligned(vbtable.as_ptr());
    }
    let ios = base(this);
    if ios.is_null() {
        return ios;
    }
    if most_derived != 0 {
        match kind {
            Kind::Char => {
                super::ios_ctor(ios);
            }
            Kind::Wide => {
                super::ios_w_ctor(ios.cast());
            }
            Kind::Short => {
                ios::short_ctor(ios.cast());
            }
        }
    }
    let disp = (ios as usize)
        .wrapping_sub(this as usize)
        .wrapping_sub(IOS_OFFSET);
    ios.cast::<i32>().sub(1).write_unaligned(disp as i32);
    ios.cast::<*const Ptr>().write_unaligned(vtable);
    ios
}

pub(super) unsafe fn char_ctor(this: *mut u8, buf: *mut Buf, std: u8, most: i32) -> *mut u8 {
    ios::char_init(construct_base(this, Kind::Char, most), buf, std);
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor(
    this: *mut u8,
    buf: *mut Wide,
    std: u8,
    most: i32,
) -> *mut u8 {
    ios::wide_init(construct_base(this, Kind::Wide, most).cast(), buf, std);
    this
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor(
    this: *mut u8,
    buf: *mut Wide,
    std: u8,
    most: i32,
) -> *mut u8 {
    ios::short_init(construct_base(this, Kind::Short, most).cast(), buf, std);
    this
}

unsafe fn uninitialized(this: *mut u8, kind: Kind, add_std: u8, most: i32) -> *mut u8 {
    let ios = construct_base(this, kind, most);
    if !ios.is_null() && add_std != 0 {
        ios::add_std(ios);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_uninitialized(
    this: *mut u8,
    _tag: i32,
    add_std: u8,
    most: i32,
) -> *mut u8 {
    uninitialized(this, Kind::Char, add_std, most)
}

pub(in crate::misc) unsafe extern "win64" fn wide_uninitialized(
    this: *mut u8,
    _tag: i32,
    add_std: u8,
    most: i32,
) -> *mut u8 {
    uninitialized(this, Kind::Wide, add_std, most)
}

pub(in crate::misc) unsafe extern "win64" fn short_uninitialized(
    this: *mut u8,
    _tag: i32,
    add_std: u8,
    most: i32,
) -> *mut u8 {
    uninitialized(this, Kind::Short, add_std, most)
}

// Protected move construction transfers formatting and extension storage
// through basic_ios::move. The derived class supplies its new buffer later.
pub(in crate::misc) unsafe extern "win64" fn char_move(
    this: *mut u8,
    rhs: *mut u8,
    most: i32,
) -> *mut u8 {
    if this != rhs {
        let dst = construct_base(this, Kind::Char, most);
        ios::char_init(dst, std::ptr::null_mut(), 0);
        ios::char_move(dst, base(rhs));
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_move(
    this: *mut u8,
    rhs: *mut u8,
    most: i32,
) -> *mut u8 {
    if this != rhs {
        let dst = construct_base(this, Kind::Wide, most).cast();
        ios::wide_init(dst, std::ptr::null_mut(), 0);
        ios::wide_move(dst, base(rhs).cast());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn short_move(
    this: *mut u8,
    rhs: *mut u8,
    most: i32,
) -> *mut u8 {
    if this != rhs {
        let dst = construct_base(this, Kind::Short, most).cast();
        ios::short_init(dst, std::ptr::null_mut(), 0);
        ios::wide_move(dst, base(rhs).cast());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_swap(this: *mut u8, rhs: *mut u8) {
    ios::char_swap(base(this), base(rhs));
}

pub(in crate::misc) unsafe extern "win64" fn wide_swap(this: *mut u8, rhs: *mut u8) {
    ios::wide_swap(base(this).cast(), base(rhs).cast());
}

pub(in crate::misc) unsafe extern "win64" fn char_assign(this: *mut u8, rhs: *mut u8) -> *mut u8 {
    char_swap(this, rhs);
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_assign(this: *mut u8, rhs: *mut u8) -> *mut u8 {
    wide_swap(this, rhs);
    this
}

// The non-deleting member destructor takes basic_ios as its adjusted
// this pointer. The complete destructor owns the one virtual base.
pub(in crate::misc) const NON_DELETING_DTOR: unsafe extern "win64" fn(*mut u8) =
    super::ostream_dtor;

pub(in crate::misc) unsafe extern "win64" fn vbase_dtor(this: *mut u8) {
    if !this.is_null() {
        let ios = this.add(IOS_OFFSET);
        super::ostream_dtor(ios);
        ios::base_dtor(ios.cast());
    }
}

unsafe extern "win64" fn deleting_dtor(ios: *mut BasicIos, flags: u32) -> *mut u8 {
    if ios.is_null() {
        return ptr::null_mut();
    }
    let disp = ios.cast::<i32>().sub(1).read_unaligned();
    let this = ios
        .cast::<u8>()
        .wrapping_offset(-(disp as isize))
        .wrapping_sub(IOS_OFFSET);
    rtti::deleting_dtor(this.cast::<[u8; STREAM_SIZE]>(), flags, |obj| {
        vbase_dtor(obj.cast())
    })
    .cast()
}

// VC14 runs the output sentry for flush, seekp and tellp too. The
// destructor applies unitbuf only to a good stream and suppresses errors
// from its own sync. See Microsoft STL stl/inc/ostream (VS 2019 16.5)
// and stl/inc/__msvc_ostream.hpp. The older DLLs retain Wine's behavior.
unsafe fn suffix(ios: *mut BasicIos) {
    if ios_good(ios) != 0 && ios_base_flags(ios) & UNITBUF != 0 {
        let buf = ios_rdbuf_get(ios);
        if !buf.is_null() && streambuf::pubsync(buf) == -1 {
            ios::record_stream_error(ios, BAD);
        }
    }
}

struct Sentry {
    ios: *mut BasicIos,
    locked: *mut Buf,
}

impl Sentry {
    unsafe fn acquire(ios: *mut BasicIos, locked: *mut Buf) -> Self {
        if !locked.is_null() {
            streambuf::lock(locked);
        }
        Self { ios, locked }
    }

    unsafe fn release(self) {
        // A callback may have changed rdbuf. Pair _Unlock with _Lock on
        // the original buffer even when the selected output has changed.
        if !self.locked.is_null() {
            streambuf::unlock(self.locked);
        }
    }

    unsafe fn finish(self, state: i32) -> i32 {
        let masked = if state != 0 {
            ios::record_stream_error(self.ios, state)
        } else {
            if super::std_uncaught_exception() == 0 {
                suffix(self.ios);
            }
            0
        };
        self.release();
        masked
    }

    unsafe fn sync(self) -> i32 {
        let failed = ios_good(self.ios) != 0 && streambuf::pubsync(self.locked) == -1;
        self.finish(if failed { BAD } else { 0 })
    }
}

unsafe fn tied(ios: *mut BasicIos) -> *mut u8 {
    if ios_good(ios) != 0 {
        ios_tie_get(ios).cast()
    } else {
        ptr::null_mut()
    }
}

// Flush the last tied stream first. Use iteration for deep chains, skip
// self-ties, and avoid acquiring the same stream twice in a cycle. Keep
// the common untied case allocation-free. Deliver a masked error only
// after all intervening sentries have released their buffer locks.
unsafe fn flush_chain(mut stream: *mut u8, owner: *mut BasicIos) -> i32 {
    let mut outer = Vec::<Sentry>::new();
    let mut masked = 0;
    while !stream.is_null() {
        let ios = base(stream);
        let buf = ios_rdbuf_get(ios);
        if buf.is_null() || ios == owner || outer.iter().any(|s| s.ios == ios) {
            break;
        }
        let sentry = Sentry::acquire(ios, buf);
        let next = tied(ios);
        if next.is_null() || next == stream {
            masked = sentry.sync();
            break;
        }
        outer.push(sentry);
        stream = next;
    }
    while let Some(sentry) = outer.pop() {
        if masked == 0 {
            masked = sentry.sync();
        } else {
            sentry.release();
        }
    }
    masked
}

pub(in crate::misc) unsafe extern "win64" fn flush(this: *mut u8) -> *mut u8 {
    let masked = flush_chain(this, ptr::null_mut());
    if masked != 0 {
        ios::throw_failure(masked);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn osfx(this: *mut u8) {
    suffix(base(this));
}

pub(in crate::misc) unsafe extern "win64" fn opfx(this: *mut u8) -> u8 {
    let ios = base(this);
    let masked = flush_chain(tied(ios), ios);
    if masked != 0 {
        ios::throw_failure(masked);
    }
    ios_good(ios)
}

unsafe fn output(this: *mut u8, operation: impl FnOnce(*mut BasicIos, *mut Buf) -> i32) -> *mut u8 {
    let ios = base(this);
    if ios.is_null() {
        return this;
    }
    let sentry = Sentry::acquire(ios, ios_rdbuf_get(ios));
    let masked = flush_chain(tied(ios), ios);
    let masked = if masked == 0 {
        sentry.finish(operation(ios, ios_rdbuf_get(ios)))
    } else {
        sentry.release();
        masked
    };
    if masked != 0 {
        ios::throw_failure(masked);
    }
    this
}

#[derive(Clone, Copy, PartialEq)]
enum Output {
    Unformatted,
    Transfer,
    Formatted,
}

unsafe fn with_sentry(
    this: *mut u8,
    operation: Output,
    write: impl FnOnce(*mut BasicIos, *mut Buf) -> bool,
) -> *mut u8 {
    output(this, |ios, buf| {
        if ios_good(ios) == 0 {
            // A failed numeric sentry skips num_put but still calls
            // setstate(goodbit). Recheck the retained state, including
            // a masked error from a previous operation, before unlock.
            if operation == Output::Formatted {
                ios::rdstate(ios)
            } else {
                BAD
            }
        } else if !buf.is_null() && write(ios, buf) {
            0
        } else {
            BAD
        }
    })
}

pub(super) unsafe fn char_put(this: *mut u8, ch: u8) -> *mut u8 {
    with_sentry(this, Output::Unformatted, |_, buf| {
        super::streambuf_sputc(buf, ch) != -1
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_put(this: *mut u8, ch: u16) -> *mut u8 {
    with_sentry(this, Output::Unformatted, |_, buf| {
        super::streambuf_w_sputc(buf.cast(), ch) != WEOF_U16
    })
}

fn valid_span<T>(data: *const T, count: i64) -> bool {
    if count == 0 {
        return true;
    }
    !data.is_null()
        && usize::try_from(count)
            .ok()
            .and_then(|n| n.checked_mul(size_of::<T>()))
            .is_some_and(|n| n <= isize::MAX as usize && (data as usize).checked_add(n).is_some())
}

pub(super) unsafe fn char_write(this: *mut u8, data: *const u8, count: i64) -> *mut u8 {
    with_sentry(this, Output::Unformatted, |_, buf| {
        count <= 0 || valid_span(data, count) && super::streambuf_sputn(buf, data, count) == count
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_write(
    this: *mut u8,
    data: *const u16,
    count: i64,
) -> *mut u8 {
    with_sentry(this, Output::Unformatted, |_, buf| {
        count <= 0
            || valid_span(data, count) && super::streambuf_w_sputn(buf.cast(), data, count) == count
    })
}

// Microsoft STL distinguishes an empty non-null source (failbit) from a
// null source (badbit). On insertion failure, add badbit and keep the
// first unwritten input character available for a subsequent extraction.
unsafe fn transfer(this: *mut u8, src: *mut Buf, wide: bool) -> *mut u8 {
    output(this, |ios, dst| {
        let mut state = if src.is_null() { BAD } else { FAIL };
        if ios_good(ios) != 0 && !src.is_null() && !dst.is_null() {
            // Either virtual operation may redirect the output. Reload
            // rdbuf after each read, preserving the original sentry lock.
            let mut first = true;
            loop {
                let failed = if wide {
                    let ch = if first {
                        streambuf::w_sgetc(src.cast())
                    } else {
                        streambuf::w_snextc(src.cast())
                    };
                    if ch == WEOF_U16 {
                        break;
                    }
                    super::streambuf_w_sputc(ios_rdbuf_get(ios).cast(), ch) == WEOF_U16
                } else {
                    let ch = if first {
                        super::streambuf_sgetc(src)
                    } else {
                        super::streambuf_snextc(src)
                    };
                    if ch == -1 {
                        break;
                    }
                    super::streambuf_sputc(ios_rdbuf_get(ios), ch as u8) == -1
                };
                if failed {
                    state |= BAD;
                    break;
                }
                first = false;
                state = 0;
            }
        }
        ios_base_width_set(ios, 0);
        state
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_transfer(
    this: *mut u8,
    src: *mut Buf,
) -> *mut u8 {
    transfer(this, src, false)
}

pub(in crate::misc) unsafe extern "win64" fn wide_transfer(
    this: *mut u8,
    src: *mut Wide,
) -> *mut u8 {
    transfer(this, src.cast(), true)
}

pub(in crate::misc) unsafe extern "win64" fn stream_manip(
    this: *mut u8,
    callback: usize,
) -> *mut u8 {
    if this.is_null() || callback == 0 {
        return this;
    }
    // Unlike ios_base and basic_ios manipulators, this overload returns
    // the stream selected by the callback for the next chained insertion.
    crate::call_guest8(callback, this as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
}

// Both ios_base& and basic_ios& manipulators see the adjusted virtual base.
pub(in crate::misc) const IOS_MANIP: unsafe extern "win64" fn(*mut u8, usize) -> *mut u8 =
    super::ostream_shl_ios_base_manip;

unsafe fn seek(this: *mut u8, perform: impl FnOnce(*mut Buf, *mut Fpos)) -> *mut u8 {
    output(this, |ios, buf| {
        if ios::fail(ios) != 0 {
            return 0;
        }
        let mut pos = [-1, 0, 0];
        if !buf.is_null() {
            perform(buf, &mut pos);
        }
        // fpos::operator streamoff adds _Myoff and _Fpos for compatibility
        // with old object files. Conversion does not inspect the mbstate.
        if pos[0].wrapping_add(pos[1]) == -1 {
            FAIL
        } else {
            0
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn seekoff(this: *mut u8, off: i64, way: i32) -> *mut u8 {
    seek(this, |buf, out| {
        streambuf::pubseekoff(buf, out, off, way, OUT);
    })
}

// Win64 passes the entire 24-byte fpos by address, in RDX. This is true
// for wchar_t too, despite one Wine spec alias to the streamoff overload.
pub(in crate::misc) unsafe extern "win64" fn seekpos(this: *mut u8, pos: *const Fpos) -> *mut u8 {
    seek(this, |buf, out| {
        streambuf::pubseekpos(buf, out, pos, OUT);
    })
}

pub(in crate::misc) unsafe extern "win64" fn tellp(this: *mut u8, out: *mut Fpos) -> *mut Fpos {
    if out.is_null() {
        return out;
    }
    if base(this).is_null() {
        out.write_unaligned([-1, 0, 0]);
        return out;
    }
    output(this, |ios, buf| {
        if ios::fail(ios) != 0 || buf.is_null() {
            out.write_unaligned([-1, 0, 0]);
        } else {
            streambuf::pubseekoff(buf, out, 0, CUR, OUT);
        }
        0
    });
    out
}

// num_put owns the locale-specific formatting, padding, width consumption,
// and ostreambuf_iterator. Run it inside the same sentry as unformatted I/O.
pub(super) unsafe fn number(this: *mut u8, kind: Kind, value: Number) -> *mut u8 {
    with_sentry(this, Output::Formatted, |ios, _| {
        num_put::insert(ios, kind, value)
    })
}

pub(super) unsafe fn signed_short(this: *mut u8, kind: Kind, value: i16) -> *mut u8 {
    with_sentry(this, Output::Formatted, |ios, _| {
        // Only a single, unambiguous octal or hexadecimal base converts
        // through unsigned short. Mixed base flags fall back to decimal.
        let as_long = if matches!(ios_base_flags(ios) & BASEFIELD, OCT | HEX) {
            i32::from(value as u16)
        } else {
            i32::from(value)
        };
        num_put::insert(ios, kind, Number::Long(as_long))
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_i16(this: *mut u8, value: i16) -> *mut u8 {
    signed_short(this, Kind::Wide, value)
}

pub(in crate::misc) unsafe extern "win64" fn short_i16(this: *mut u8, value: i16) -> *mut u8 {
    signed_short(this, Kind::Short, value)
}

pub(in crate::misc) unsafe extern "win64" fn wide_u16(this: *mut u8, value: u16) -> *mut u8 {
    number(this, Kind::Wide, Number::Ulong(u32::from(value)))
}

pub(in crate::misc) unsafe extern "win64" fn short_u16(this: *mut u8, value: u16) -> *mut u8 {
    number(this, Kind::Short, Number::Ulong(u32::from(value)))
}

pub(in crate::misc) unsafe extern "win64" fn wide_i32(this: *mut u8, value: i32) -> *mut u8 {
    number(this, Kind::Wide, Number::Long(value))
}

pub(in crate::misc) unsafe extern "win64" fn short_i32(this: *mut u8, value: i32) -> *mut u8 {
    number(this, Kind::Short, Number::Long(value))
}

pub(in crate::misc) unsafe extern "win64" fn wide_u32(this: *mut u8, value: u32) -> *mut u8 {
    number(this, Kind::Wide, Number::Ulong(value))
}

pub(in crate::misc) unsafe extern "win64" fn short_u32(this: *mut u8, value: u32) -> *mut u8 {
    number(this, Kind::Short, Number::Ulong(value))
}

pub(in crate::misc) unsafe extern "win64" fn wide_i64(this: *mut u8, value: i64) -> *mut u8 {
    number(this, Kind::Wide, Number::I64(value))
}

pub(in crate::misc) unsafe extern "win64" fn short_i64(this: *mut u8, value: i64) -> *mut u8 {
    number(this, Kind::Short, Number::I64(value))
}

pub(in crate::misc) unsafe extern "win64" fn wide_u64(this: *mut u8, value: u64) -> *mut u8 {
    number(this, Kind::Wide, Number::U64(value))
}

pub(in crate::misc) unsafe extern "win64" fn short_u64(this: *mut u8, value: u64) -> *mut u8 {
    number(this, Kind::Short, Number::U64(value))
}

pub(in crate::misc) unsafe extern "win64" fn wide_bool(this: *mut u8, value: u8) -> *mut u8 {
    number(this, Kind::Wide, Number::Bool(value != 0))
}

pub(in crate::misc) unsafe extern "win64" fn short_bool(this: *mut u8, value: u8) -> *mut u8 {
    number(this, Kind::Short, Number::Bool(value != 0))
}

pub(in crate::misc) unsafe extern "win64" fn wide_ptr(
    this: *mut u8,
    value: *const c_void,
) -> *mut u8 {
    number(this, Kind::Wide, Number::Pointer(value))
}

pub(in crate::misc) unsafe extern "win64" fn short_ptr(
    this: *mut u8,
    value: *const c_void,
) -> *mut u8 {
    number(this, Kind::Short, Number::Pointer(value))
}

// The second argument occupies XMM1. MSVC's long double is binary64 but
// uses a distinct virtual num_put overload.
unsafe extern "win64" fn char_long_double(this: *mut u8, value: f64) -> *mut u8 {
    number(this, Kind::Char, Number::LongDouble(value))
}
crate::win64_bridge!(fn char_long_double(*mut u8, f64) -> *mut u8);
pub(in crate::misc) const CHAR_LONG_DOUBLE: *const () = crate::bridge_entry!(char_long_double);

unsafe extern "win64" fn wide_f32(this: *mut u8, value: f32) -> *mut u8 {
    number(this, Kind::Wide, Number::Double(f64::from(value)))
}
crate::win64_bridge!(fn wide_f32(*mut u8, f32) -> *mut u8);
pub(in crate::misc) const WIDE_F32: *const () = crate::bridge_entry!(wide_f32);

unsafe extern "win64" fn wide_f64(this: *mut u8, value: f64) -> *mut u8 {
    number(this, Kind::Wide, Number::Double(value))
}
crate::win64_bridge!(fn wide_f64(*mut u8, f64) -> *mut u8);
pub(in crate::misc) const WIDE_F64: *const () = crate::bridge_entry!(wide_f64);

unsafe extern "win64" fn wide_long_double(this: *mut u8, value: f64) -> *mut u8 {
    number(this, Kind::Wide, Number::LongDouble(value))
}
crate::win64_bridge!(fn wide_long_double(*mut u8, f64) -> *mut u8);
pub(in crate::misc) const WIDE_LONG_DOUBLE: *const () = crate::bridge_entry!(wide_long_double);

unsafe extern "win64" fn short_f32(this: *mut u8, value: f32) -> *mut u8 {
    number(this, Kind::Short, Number::Double(f64::from(value)))
}
crate::win64_bridge!(fn short_f32(*mut u8, f32) -> *mut u8);
pub(in crate::misc) const SHORT_F32: *const () = crate::bridge_entry!(short_f32);

unsafe extern "win64" fn short_f64(this: *mut u8, value: f64) -> *mut u8 {
    number(this, Kind::Short, Number::Double(value))
}
crate::win64_bridge!(fn short_f64(*mut u8, f64) -> *mut u8);
pub(in crate::misc) const SHORT_F64: *const () = crate::bridge_entry!(short_f64);

unsafe extern "win64" fn short_long_double(this: *mut u8, value: f64) -> *mut u8 {
    number(this, Kind::Short, Number::LongDouble(value))
}
crate::win64_bridge!(fn short_long_double(*mut u8, f64) -> *mut u8);
pub(in crate::misc) const SHORT_LONG_DOUBLE: *const () = crate::bridge_entry!(short_long_double);

#[cfg(test)]
mod tests {
    use super::super as crt;
    use super::*;
    use std::cell::RefCell;
    use std::mem::transmute;

    const DLLS: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];

    fn lookup(dll: &str, name: &str) -> *const () {
        crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    fn stream_type(kind: &str) -> String {
        format!("?$basic_ostream@{kind}U?$char_traits@{kind}@std@@@std@@")
    }

    fn native(addr: *const ()) -> usize {
        crate::register_native_va(addr as u64, addr as usize);
        addr as usize
    }

    #[test]
    fn most_derived_and_embedded_streams_use_different_virtual_base_displacements() {
        type Init = unsafe extern "win64" fn(*mut u8, i32, u8, i32) -> *mut u8;
        type Delete = unsafe extern "win64" fn(*mut BasicIos, u32) -> *mut u8;
        unsafe {
            for dll in DLLS {
                for kind in ["D", "_W", "G"] {
                    let ty = stream_type(kind);
                    let ctor: Init =
                        transmute(lookup(dll, &format!("??0{ty}QEAA@W4_Uninitialized@1@_N@Z")));
                    let table = lookup(dll, &format!("??_7{ty}6B@"));
                    let vb = lookup(dll, &format!("??_8{ty}7B@"));
                    let mut bytes = [0xabu8; STREAM_SIZE + 2];
                    let this = bytes.as_mut_ptr().add(1);
                    assert_eq!(ctor(this, 0, 0, 1), this);
                    assert_eq!(this.cast::<*const ()>().read_unaligned(), vb);
                    assert_eq!(vb.cast::<[i32; 2]>().read_unaligned(), [0, 16]);
                    let ios = base(this);
                    assert_eq!(ios.cast::<u8>(), this.add(16));
                    assert_eq!(ios.cast::<i32>().sub(1).read_unaligned(), 0);
                    assert_eq!(ios.cast::<*const ()>().read_unaligned(), table);
                    let delete: Delete = transmute(table.cast::<Ptr>().read_unaligned().0);
                    assert_eq!(delete(ios, 0), this);
                    assert_eq!([bytes[0], bytes[STREAM_SIZE + 1]], [0xab; 2]);

                    let embedded_vb = [0i32, 40];
                    let mut embedded = [0x7eu8; 40 + size_of::<BasicIos>() + 2];
                    let stream = embedded.as_mut_ptr().add(1);
                    stream
                        .cast::<*const i32>()
                        .write_unaligned(embedded_vb.as_ptr());
                    let ios = base(stream);
                    crt::ios_ctor(ios);
                    ios_base_width_set(ios, 231);
                    assert_eq!(ctor(stream, 0, 0, 0), stream);
                    assert_eq!(
                        stream.cast::<*const i32>().read_unaligned(),
                        embedded_vb.as_ptr()
                    );
                    assert_eq!(base(stream), ios);
                    assert_eq!(crt::ios_base_width_get(ios), 231);
                    assert_eq!(ios.cast::<i32>().sub(1).read_unaligned(), 24);
                    assert_eq!(ios.cast::<*const ()>().read_unaligned(), table);
                    assert!(embedded[9..37].iter().all(|&b| b == 0x7e));
                    ios::base_dtor(ios);
                }
            }
        }
    }

    #[test]
    fn registered_wide_put_and_write_observe_code_units_and_short_output() {
        type Ctor = unsafe extern "win64" fn(*mut u8, *mut Wide, u8, i32) -> *mut u8;
        type Dtor = unsafe extern "win64" fn(*mut u8);
        type Put = unsafe extern "win64" fn(*mut u8, u16) -> *mut u8;
        type Write = unsafe extern "win64" fn(*mut u8, *const u16, i64) -> *mut u8;
        unsafe {
            for dll in DLLS {
                for kind in ["_W", "G"] {
                    let ty = stream_type(kind);
                    let ctor: Ctor = transmute(lookup(dll, &format!("??0{ty}QEAA@PEAV?$basic_streambuf@{kind}U?$char_traits@{kind}@std@@@1@_N@Z")));
                    let dtor: Dtor = transmute(lookup(dll, &format!("??_D{ty}QEAAXXZ")));
                    let put: Put = transmute(lookup(dll, &format!("?put@{ty}QEAAAEAV12@{kind}@Z")));
                    let write: Write =
                        transmute(lookup(dll, &format!("?write@{ty}QEAAAEAV12@PEB{kind}_J@Z")));
                    let mut storage = [0x5au8; size_of::<Wide>() + 2];
                    let buf = storage.as_mut_ptr().add(1).cast::<Wide>();
                    crt::streambuf_w_ctor(buf);
                    let mut output = [0x5au8; 10];
                    let data = output.as_mut_ptr().add(1).cast::<u16>();
                    crt::streambuf_w_setp2(buf, data, data.add(4));
                    let mut bytes = [0xa5u8; STREAM_SIZE + 2];
                    let this = bytes.as_mut_ptr().add(1);
                    assert_eq!(ctor(this, buf, 0, 1), this);
                    assert_eq!(ios_rdbuf_get(base(this)), buf.cast());
                    assert_eq!(
                        base(this).cast::<*const ()>().read_unaligned(),
                        lookup(dll, &format!("??_7{ty}6B@"))
                    );
                    let units = [0u8, 0, 0, 0xbb, 3];
                    let input = units.as_ptr().add(1).cast::<u16>();
                    assert_eq!(write(this, ptr::null(), -4), this);
                    assert_eq!(write(this, ptr::null(), 0), this);
                    assert_eq!(ios::rdstate(base(this)), 0);
                    assert_eq!(put(this, 0x1234), this);
                    assert_eq!(write(this, input, 2), this);
                    assert_eq!(ios::rdstate(base(this)), 0);
                    assert_eq!(write(this, input, 2), this);
                    assert_eq!(ios::rdstate(base(this)), BAD);
                    assert_eq!(
                        data.cast::<[u16; 4]>().read_unaligned(),
                        [0x1234, 0, 0x03bb, 0]
                    );
                    assert_eq!([output[0], output[9]], [0x5a; 2]);
                    ios::basic_clear(base(this), 0);
                    assert_eq!(write(this, input, i64::MAX), this);
                    assert_eq!(ios::rdstate(base(this)), BAD);
                    dtor(this);
                    crt::streambuf_w_dtor(buf);
                    assert_eq!([bytes[0], bytes[STREAM_SIZE + 1]], [0xa5; 2]);
                    assert_eq!([storage[0], storage[size_of::<Wide>() + 1]], [0x5a; 2]);
                }
            }
        }
    }

    thread_local! {
        static EVENTS: RefCell<Vec<(usize, i64)>> = const { RefCell::new(Vec::new()) };
        static MANIP_RESULT: std::cell::Cell<*mut u8> = const { std::cell::Cell::new(ptr::null_mut()) };
    }

    unsafe extern "win64" fn record_lock(buf: *mut Buf) {
        EVENTS.with(|v| v.borrow_mut().push((buf as usize, 1)));
    }

    unsafe extern "win64" fn record_unlock(buf: *mut Buf) {
        EVENTS.with(|v| v.borrow_mut().push((buf as usize, 2)));
    }

    unsafe extern "win64" fn record_sync(buf: *mut Buf) -> i32 {
        EVENTS.with(|v| v.borrow_mut().push((buf as usize, 13)));
        0
    }

    unsafe extern "win64" fn bad_sync(buf: *mut Buf) -> i32 {
        record_sync(buf);
        -1
    }

    #[test]
    fn tie_and_unitbuf_run_inside_sentry_and_sync_errors_set_badbit() {
        type Prefix = unsafe extern "win64" fn(*mut u8) -> u8;
        type Suffix = unsafe extern "win64" fn(*mut u8);
        unsafe {
            let mut table = crt::BASIC_STREAMBUF_VTABLE;
            table[1] = Ptr(record_lock as *const ());
            table[2] = Ptr(record_unlock as *const ());
            table[13] = Ptr(record_sync as *const ());
            for i in [1, 2, 13] {
                native(table[i].0);
            }
            native(bad_sync as *const ());
            for dll in DLLS {
                let ty = stream_type("D");
                let prefix: Prefix = transmute(lookup(dll, &format!("?opfx@{ty}QEAA_NXZ")));
                let suffix: Suffix = transmute(lookup(dll, &format!("?osfx@{ty}QEAAXXZ")));
                let mut objects = [[0u8; STREAM_SIZE]; 2];
                let a = objects[0].as_mut_ptr();
                let b = objects[1].as_mut_ptr();
                let mut stores = [[0u8; size_of::<Buf>()]; 2];
                let buf = crt::streambuf_ctor(stores[0].as_mut_ptr().cast());
                let tied = crt::streambuf_ctor(stores[1].as_mut_ptr().cast());
                let mut data = [0u8; 2];
                crt::streambuf_setp2(buf, data.as_mut_ptr(), data.as_mut_ptr().add(2));
                buf.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                tied.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                char_ctor(a, buf, 0, 1);
                char_ctor(b, tied, 0, 1);
                ios::set_tie(base(a), b.cast());
                crt::ios_base_setf1(base(a), UNITBUF);
                EVENTS.with(|v| v.borrow_mut().clear());
                assert_eq!(prefix(a), 1);
                assert_eq!(char_put(a, 72), a);
                assert_eq!(data, [72, 0]);
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![
                        (tied as usize, 1),
                        (tied as usize, 13),
                        (tied as usize, 2),
                        (buf as usize, 1),
                        (tied as usize, 1),
                        (tied as usize, 13),
                        (tied as usize, 2),
                        (buf as usize, 13),
                        (buf as usize, 2),
                    ]
                );
                let mut bad_table = table;
                bad_table[13] = Ptr(bad_sync as *const ());
                buf.cast::<*const Ptr>().write_unaligned(bad_table.as_ptr());
                ios::set_exceptions(base(a), BAD);
                // The suffix catches its own masked sync failure.
                suffix(a);
                assert_eq!(ios::rdstate(base(a)), BAD);
                assert_eq!(prefix(a), 0);
                assert_eq!(flush(a), a);
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![(buf as usize, 13), (buf as usize, 1), (buf as usize, 2)]
                );
                ios::set_exceptions(base(a), 0);
                vbase_dtor(a);
                vbase_dtor(b);
                crt::streambuf_dtor(buf);
                crt::streambuf_dtor(tied);
            }
        }
    }

    #[test]
    fn transfer_keeps_the_failed_input_character_and_resets_width() {
        type Transfer = unsafe extern "win64" fn(*mut u8, *mut Buf) -> *mut u8;
        unsafe {
            for dll in DLLS {
                let transfer: Transfer = transmute(lookup(dll, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z"));
                let mut input = [255u8, 0, b'C'];
                let mut output = [0x7fu8; 4];
                let mut stores = [[0u8; size_of::<Buf>()]; 2];
                let buf = crt::streambuf_ctor(stores[0].as_mut_ptr().cast());
                let src = crt::streambuf_ctor(stores[1].as_mut_ptr().cast());
                let src_data = input.as_mut_ptr();
                crt::streambuf_setg(src, src_data, src_data, src_data.add(3));
                let dst = output.as_mut_ptr();
                crt::streambuf_setp2(buf, dst, dst.add(2));
                let mut stream = [0u8; STREAM_SIZE];
                let this = char_ctor(stream.as_mut_ptr(), buf, 0, 1);
                ios_base_width_set(base(this), 11);
                assert_eq!(transfer(this, src), this);
                assert_eq!(ios::rdstate(base(this)), BAD);
                assert_eq!(crt::ios_base_width_get(base(this)), 0);
                assert_eq!(crt::streambuf_sgetc(src), i32::from(b'C'));
                assert_eq!(output, [255, 0, 0x7f, 0x7f]);
                ios::basic_clear(base(this), 0);
                crt::streambuf_setp2(buf, dst.add(2), dst.add(3));
                assert_eq!(transfer(this, src), this);
                assert_eq!(ios::rdstate(base(this)), 0);
                assert_eq!(crt::streambuf_sgetc(src), -1);
                assert_eq!(output, [255, 0, b'C', 0x7f]);
                assert_eq!(transfer(this, src), this);
                assert_eq!(ios::rdstate(base(this)), FAIL);
                ios::basic_clear(base(this), 0);
                assert_eq!(transfer(this, ptr::null_mut()), this);
                assert_eq!(ios::rdstate(base(this)), BAD);
                ios::basic_clear(base(this), 0);
                crt::streambuf_setg(src, src_data, src_data, src_data.add(3));
                assert_eq!(transfer(this, src), this);
                assert_eq!(ios::rdstate(base(this)), BAD | FAIL);
                assert_eq!(crt::streambuf_sgetc(src), 255);
                vbase_dtor(this);
                crt::streambuf_dtor(buf);
                crt::streambuf_dtor(src);
            }
        }
    }

    unsafe extern "win64" fn record_seekoff(
        buf: *mut Buf,
        out: *mut Fpos,
        off: i64,
        way: i32,
        mode: i32,
    ) -> *mut Fpos {
        EVENTS.with(|v| v.borrow_mut().push((buf as usize, off)));
        out.write_unaligned([off, i64::from(way), i64::from(mode)]);
        out
    }

    unsafe extern "win64" fn record_seekpos(
        buf: *mut Buf,
        out: *mut Fpos,
        arg: *mut Fpos,
        mode: i32,
    ) -> *mut Fpos {
        let pos = arg.read_unaligned();
        EVENTS.with(|v| {
            v.borrow_mut()
                .push((buf as usize, pos[1] + i64::from(mode)))
        });
        arg.write_unaligned([99; 3]);
        out.write_unaligned(pos);
        out
    }

    #[test]
    fn wide_seekp_honors_full_offsets_by_value_positions_and_failbit() {
        type Seekoff = unsafe extern "win64" fn(*mut u8, i64, i32) -> *mut u8;
        type Seekpos = unsafe extern "win64" fn(*mut u8, *const Fpos) -> *mut u8;
        type Tellp = unsafe extern "win64" fn(*mut u8, *mut Fpos) -> *mut Fpos;
        unsafe {
            let mut table = crt::BASIC_STREAMBUF_W_VTABLE;
            table[10] = Ptr(record_seekoff as *const ());
            table[11] = Ptr(record_seekpos as *const ());
            native(table[10].0);
            native(table[11].0);
            for dll in DLLS {
                let ty = stream_type("_W");
                let by_off: Seekoff =
                    transmute(lookup(dll, &format!("?seekp@{ty}QEAAAEAV12@_JH@Z")));
                let by_pos: Seekpos = transmute(lookup(
                    dll,
                    &format!("?seekp@{ty}QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z"),
                ));
                let tell: Tellp = transmute(lookup(
                    dll,
                    &format!("?tellp@{ty}QEAA?AV?$fpos@U_Mbstatet@@@2@XZ"),
                ));
                let mut storage = [0u8; size_of::<Wide>() + 1];
                let buf = crt::streambuf_w_ctor(storage.as_mut_ptr().add(1).cast());
                buf.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                let mut stream = [0u8; STREAM_SIZE];
                let this = wide_ctor(stream.as_mut_ptr(), buf, 0, 1);
                let mut position = [0xe3u8; size_of::<Fpos>() + 2];
                let pos = position.as_mut_ptr().add(1).cast::<Fpos>();
                EVENTS.with(|v| v.borrow_mut().clear());
                let displacement = -(1i64 << 42) + 3;
                assert_eq!(by_off(this, displacement, 2), this);
                assert_eq!(tell(this, pos), pos);
                assert_eq!(pos.read_unaligned(), [0, 1, 2]);
                pos.write_unaligned([-1, 81, 0]);
                assert_eq!(by_pos(this, pos), this);
                assert_eq!(pos.read_unaligned(), [-1, 81, 0]);
                assert_eq!(ios::rdstate(base(this)), 0);
                pos.write_unaligned([-8, 7, (1i64 << 40) | 13]);
                assert_eq!(by_pos(this, pos), this);
                assert_eq!(ios::rdstate(base(this)), FAIL);
                assert_eq!(by_off(this, 77, 1), this);
                assert_eq!(tell(this, pos), pos);
                assert_eq!(pos.read_unaligned(), [-1, 0, 0]);
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![
                        (buf as usize, displacement),
                        (buf as usize, 0),
                        (buf as usize, 83),
                        (buf as usize, 9),
                    ]
                );
                assert_eq!([position[0], position[25]], [0xe3; 2]);
                vbase_dtor(this);
                crt::streambuf_w_dtor(buf);
            }
        }
    }

    unsafe extern "win64" fn record_manip(value: *mut u8) -> *mut u8 {
        EVENTS.with(|v| v.borrow_mut().push((value as usize, 0)));
        MANIP_RESULT.with(|p| p.get())
    }

    #[test]
    fn move_swap_and_manipulators_use_the_correct_subobject() {
        type Move = unsafe extern "win64" fn(*mut u8, *mut u8, i32) -> *mut u8;
        type Assign = unsafe extern "win64" fn(*mut u8, *mut u8) -> *mut u8;
        type Manip = unsafe extern "win64" fn(*mut u8, usize) -> *mut u8;
        unsafe {
            for dll in DLLS {
                let ty = stream_type("G");
                let move_ctor: Move = transmute(lookup(dll, &format!("??0{ty}IEAA@$$QEAV01@@Z")));
                let assign: Assign =
                    transmute(lookup(dll, &format!("??4{ty}IEAAAEAV01@$$QEAV01@@Z")));
                let stream_fn: Manip = transmute(lookup(
                    dll,
                    &format!("??6{ty}QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z"),
                ));
                let ios_fn:Manip=transmute(lookup(dll,&format!("??6{ty}QEAAAEAV01@P6AAEAV?$basic_ios@GU?$char_traits@G@std@@@1@AEAV21@@Z@Z")));
                let mut streams = [[0u8; STREAM_SIZE]; 2];
                let mut storage = [0u8; size_of::<Wide>()];
                let buf = crt::streambuf_w_ctor(storage.as_mut_ptr().cast());
                let src = short_ctor(streams[0].as_mut_ptr(), buf, 0, 1);
                let dst = streams[1].as_mut_ptr();
                crt::ios_w_fill_set(base(src).cast(), 0x2345);
                ios::set_tie(base(src), dst.cast());
                let original_word = ios::iword(base(src), 7);
                original_word.write_unaligned(441);
                assert_eq!(move_ctor(dst, src, 1), dst);
                assert_eq!(ios::rdstate(base(src)), BAD);
                assert_eq!(crt::ios_base_flags(base(src)), 0x201);
                assert_eq!(ios::iword(base(dst), 7), original_word);
                assert_eq!(crt::ios_w_fill_get(base(dst).cast()), 0x2345);
                assert_eq!(ios_tie_get(base(dst)), dst.cast());
                assert!(ios_tie_get(base(src)).is_null());
                assert!(ios_rdbuf_get(base(dst)).is_null());
                assert_eq!(ios_rdbuf_get(base(src)), buf.cast());
                assert_eq!(assign(src, dst), src);
                assert_eq!(ios::iword(base(src), 7).read_unaligned(), 441);
                assert_eq!(ios_rdbuf_get(base(src)), buf.cast());
                let callback = native(record_manip as *const ());
                EVENTS.with(|v| v.borrow_mut().clear());
                MANIP_RESULT.with(|p| p.set(dst));
                assert_eq!(stream_fn(src, callback), dst);
                assert_eq!(ios_fn(src, callback), src);
                MANIP_RESULT.with(|p| p.set(ptr::null_mut()));
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![(src as usize, 0), (base(src) as usize, 0)]
                );
                vbase_dtor(src);
                vbase_dtor(dst);
                crt::streambuf_w_dtor(buf);
            }
        }
    }

    pub(super) unsafe fn fp_insert(
        addr: *const (),
        stream: *mut u8,
        value: f64,
        single: bool,
    ) -> *mut u8 {
        #[cfg(target_arch = "aarch64")]
        {
            type Bridge = unsafe extern "C" fn(
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                u64,
                f64,
                f64,
                f64,
                f64,
            ) -> *mut u8;
            let entry: Bridge = transmute(addr);
            let xmm1 = if single {
                f64::from_bits((value as f32).to_bits() as u64)
            } else {
                value
            };
            entry(
                stream as u64,
                0xdead,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                99.0,
                xmm1,
                98.0,
                97.0,
            )
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            if single {
                let entry: unsafe extern "win64" fn(*mut u8, f32) -> *mut u8 = transmute(addr);
                entry(stream, value as f32)
            } else {
                let entry: unsafe extern "win64" fn(*mut u8, f64) -> *mut u8 = transmute(addr);
                entry(stream, value)
            }
        }
    }

    #[test]
    fn signed_short_radix_and_floating_point_slots_reach_wide_num_put() {
        type Short = unsafe extern "win64" fn(*mut u8, i16) -> *mut u8;
        unsafe {
            for dll in DLLS {
                for kind in ["_W", "G"] {
                    let ty = stream_type(kind);
                    let short: Short = transmute(lookup(dll, &format!("??6{ty}QEAAAEAV01@F@Z")));
                    let mut storage = [0u8; size_of::<Wide>()];
                    let buf = crt::streambuf_w_ctor(storage.as_mut_ptr().cast());
                    let mut output = [0u16; 32];
                    let data = output.as_mut_ptr();
                    crt::streambuf_w_setp2(buf, data, data.add(output.len()));
                    let mut stream = [0u8; STREAM_SIZE];
                    let this = if kind == "_W" {
                        wide_ctor(stream.as_mut_ptr(), buf, 0, 1)
                    } else {
                        short_ctor(stream.as_mut_ptr(), buf, 0, 1)
                    };
                    ios::set_flags(base(this), 0x801);
                    ios_base_width_set(base(this), 6);
                    assert_eq!(short(this, -1), this);
                    assert_eq!(crt::ios_base_width_get(base(this)), 0);
                    for (flags, value) in [(0x401, -1), (0x601, -1), (0xa01, -2), (0xc01, -3)] {
                        ios::set_flags(base(this), flags);
                        assert_eq!(short(this, value), this);
                    }
                    ios::set_flags(base(this), 0x201);
                    for (arg, value) in [("M", -2.5), ("N", 1.25), ("O", 0.5)] {
                        let entry = lookup(dll, &format!("??6{ty}QEAAAEAV01@{arg}@Z"));
                        assert_eq!(fp_insert(entry, this, value, arg == "M"), this);
                    }
                    let expected: Vec<u16> =
                        "  ffff177777-1-2-3-2.51.250.5".encode_utf16().collect();
                    assert_eq!(&output[..expected.len()], expected);
                    assert_eq!(crt::streambuf_w_pptr(buf), data.add(expected.len()));
                    assert_eq!(ios::rdstate(base(this)), 0);
                    // A failed sentry skips formatting and leaves width
                    // pending. setstate(0) still notices a detached buffer.
                    ios_base_width_set(base(this), 17);
                    ios::clear(base(this), FAIL);
                    ios::replace_buffer(base(this), ptr::null_mut());
                    assert_eq!(short(this, -7), this);
                    assert_eq!(ios::rdstate(base(this)), FAIL | BAD);
                    assert_eq!(crt::ios_base_width_get(base(this)), 17);
                    assert_eq!(crt::streambuf_w_pptr(buf), data.add(expected.len()));
                    vbase_dtor(this);
                    crt::streambuf_w_dtor(buf);
                }
            }
        }
    }

    #[test]
    fn flush_chain_releases_every_lock_before_a_masked_error_and_skips_self_ties() {
        type Flush = unsafe extern "win64" fn(*mut u8) -> *mut u8;
        unsafe {
            let mut table = crt::BASIC_STREAMBUF_VTABLE;
            table[1] = Ptr(record_lock as *const ());
            table[2] = Ptr(record_unlock as *const ());
            table[13] = Ptr(record_sync as *const ());
            let mut failing = table;
            failing[13] = Ptr(bad_sync as *const ());
            for i in [1, 2, 13] {
                native(table[i].0);
            }
            native(failing[13].0);
            for dll in DLLS {
                let flush: Flush = transmute(lookup(
                    dll,
                    &format!("?flush@{}QEAAAEAV12@XZ", stream_type("D")),
                ));
                let mut streams = [[0u8; STREAM_SIZE + 1]; 3];
                let mut stores = [[0u8; size_of::<Buf>() + 1]; 3];
                let [a, b, c] = streams.each_mut().map(|s| s.as_mut_ptr().add(1));
                let buffers = stores
                    .each_mut()
                    .map(|s| crt::streambuf_ctor(s.as_mut_ptr().add(1).cast()));
                for (stream, buf) in [a, b, c].into_iter().zip(buffers) {
                    buf.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                    char_ctor(stream, buf, 0, 1);
                }
                let [x, y, z] = buffers.map(|p| p as usize);
                ios::set_tie(base(a), b.cast());
                ios::set_tie(base(b), c.cast());
                ios::set_tie(base(c), c.cast());
                crt::ios_base_setf1(base(b), UNITBUF);
                EVENTS.with(|v| v.borrow_mut().clear());
                assert_eq!(flush(a), a);
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![
                        (x, 1),
                        (y, 1),
                        (z, 1),
                        (z, 13),
                        (z, 2),
                        (y, 13),
                        (y, 13),
                        (y, 2),
                        (x, 13),
                        (x, 2),
                    ]
                );
                // Check the failure before throwing through the guest boundary.
                buffers[2]
                    .cast::<*const Ptr>()
                    .write_unaligned(failing.as_ptr());
                ios::set_exceptions(base(c), BAD);
                assert_eq!(flush_chain(a, ptr::null_mut()), BAD);
                assert_eq!(
                    EVENTS.with(|v| v.take()),
                    vec![(x, 1), (y, 1), (z, 1), (z, 13), (z, 2), (y, 2), (x, 2),]
                );
                assert_eq!(ios::rdstate(base(a)), 0);
                assert_eq!(ios::rdstate(base(b)), 0);
                assert_eq!(ios::rdstate(base(c)), BAD);
                ios::set_exceptions(base(c), 0);
                for (stream, buf) in [a, b, c].into_iter().zip(buffers) {
                    vbase_dtor(stream);
                    crt::streambuf_dtor(buf);
                }
            }
        }
    }

    thread_local! {
        static REBIND: std::cell::Cell<(*mut BasicIos, *mut Buf)> =
            const { std::cell::Cell::new((ptr::null_mut(), ptr::null_mut())) };
    }

    unsafe extern "win64" fn redirect_after_character(buf: *mut Buf, ch: i32) -> i32 {
        EVENTS.with(|v| v.borrow_mut().push((buf as usize, ch as i64)));
        let (ios, replacement) = REBIND.with(|cell| cell.get());
        ios::replace_buffer(ios, replacement.cast());
        ch
    }

    #[test]
    fn transfer_reloads_the_destination_after_each_virtual_write() {
        type Transfer = unsafe extern "win64" fn(*mut u8, *mut Buf) -> *mut u8;
        unsafe {
            let mut table = crt::BASIC_STREAMBUF_VTABLE;
            table[1] = Ptr(record_lock as *const ());
            table[2] = Ptr(record_unlock as *const ());
            table[3] = Ptr(redirect_after_character as *const ());
            for i in 1..=3 {
                native(table[i].0);
            }
            for dll in DLLS {
                let insert: Transfer = transmute(lookup(dll, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z"));
                for detach in [false, true] {
                    let mut stores = [[0u8; size_of::<Buf>() + 2]; 3];
                    let [src, first, second] = stores
                        .each_mut()
                        .map(|s| crt::streambuf_ctor(s.as_mut_ptr().add(1).cast()));
                    let mut data = *b"abc";
                    let start = data.as_mut_ptr();
                    crt::streambuf_setg(src, start, start, start.add(3));
                    let mut output = *b"!...!";
                    let put = output.as_mut_ptr().add(1);
                    crt::streambuf_setp2(second, put, put.add(2));
                    first.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                    let mut object = [0x5au8; STREAM_SIZE + 2];
                    let stream = char_ctor(object.as_mut_ptr().add(1), first, 0, 1);
                    let ios = base(stream);
                    let destination = if detach { ptr::null_mut() } else { second };
                    EVENTS.with(|v| v.borrow_mut().clear());
                    REBIND.with(|v| v.set((ios, destination)));
                    assert_eq!(insert(stream, src), stream);
                    REBIND.with(|v| v.set((ptr::null_mut(), ptr::null_mut())));
                    assert_eq!(
                        EVENTS.with(|v| v.take()),
                        [
                            (first as usize, 1),
                            (first as usize, 97),
                            (first as usize, 2)
                        ]
                    );
                    assert_eq!(ios_rdbuf_get(ios), destination);
                    if detach {
                        assert_eq!(crt::streambuf_sgetc(src), i32::from(b'b'));
                        assert_eq!(ios::rdstate(ios), BAD);
                        assert_eq!(&output, b"!...!");
                    } else {
                        assert_eq!(crt::streambuf_sgetc(src), -1);
                        assert_eq!(ios::rdstate(ios), 0);
                        assert_eq!(&output, b"!bc.!");
                    }
                    vbase_dtor(stream);
                    for buf in [src, first, second] {
                        crt::streambuf_dtor(buf);
                    }
                    assert_eq!((object[0], object[STREAM_SIZE + 1]), (0x5a, 0x5a));
                }
            }
        }
    }
}
