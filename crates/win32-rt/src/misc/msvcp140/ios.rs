// Adapted from Wine 12.0-rc2 dlls/msvcp90/{ios.c,msvcp90.h,exception.c,misc.c},
// using the Win64 exports of dlls/{msvcp140,msvcp_win}.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! MSVC stream state, formatting, and ios_base extension storage.

pub(in crate::misc) mod legacy;

use super::rtti::{deleting_dtor, Table};
use super::{
    ensure_vtables_registered, field_ptr, read_field, write_field, BasicIos, BasicIosW,
    BasicStreambufW, StdErrorCategory, StdErrorCode, StdException, StdSystemError,
};
use crate::misc::vcruntime140;
use crate::ucrt::heap;
use crate::Ptr;
use std::ffi::{c_char, c_void, CStr};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};

// Only the first 0x48 bytes belong to ios_base. Both basic_ios specializations
// add the buffer and tie pointers, then either an 8- or 16-bit fill character.
const BASE_SIZE: usize = offset_of!(BasicIos, mystrbuf);
const _: () = {
    assert!(BASE_SIZE == 0x48 && BASE_SIZE == offset_of!(BasicIosW, mystrbuf));
    assert!(offset_of!(BasicIos, stdstr) == 8);
    assert!(offset_of!(BasicIos, mystate) == 0x10);
    assert!(offset_of!(BasicIos, except) == 0x14);
    assert!(offset_of!(BasicIos, fmtfl) == 0x18);
    assert!(offset_of!(BasicIos, prec) == 0x20);
    assert!(offset_of!(BasicIos, arr) == 0x30);
    assert!(offset_of!(BasicIos, calls) == 0x38);
    assert!(offset_of!(BasicIos, ploc) == 0x40);
    assert!(offset_of!(BasicIos, tiestr) == offset_of!(BasicIosW, tiestr));
    assert!(offset_of!(BasicIos, fillch) == 0x58);
    assert!(offset_of!(BasicIos, fillch) == offset_of!(BasicIosW, fillch));
};

const EOF: i32 = 1;
const FAIL: i32 = 2;
const BAD: i32 = 4;
const HARD_FAIL: i32 = 0x10;
const STATE_MASK: i32 = EOF | FAIL | BAD | HARD_FAIL;
const FMT_MASK: i32 = 0xffff;
const DEC: i32 = 0x200;
const OCT: i32 = 0x400;
const HEX: i32 = 0x800;

pub(in crate::misc) unsafe extern "win64" fn rdstate(this: *const BasicIos) -> i32 {
    if this.is_null() {
        return BAD;
    }
    read_field(this, offset_of!(BasicIos, mystate))
}

pub(in crate::misc) unsafe extern "win64" fn bad(this: *const BasicIos) -> u8 {
    (rdstate(this) & BAD != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn fail(this: *const BasicIos) -> u8 {
    (rdstate(this) & (FAIL | BAD) != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn eof(this: *const BasicIos) -> u8 {
    (rdstate(this) & EOF != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn exceptions(this: *const BasicIos) -> i32 {
    if this.is_null() {
        return 0;
    }
    read_field(this, offset_of!(BasicIos, except))
}

pub(in crate::misc) unsafe extern "win64" fn set_exceptions(this: *mut BasicIos, mask: i32) {
    if !this.is_null() {
        write_field(this, offset_of!(BasicIos, except), mask & STATE_MASK);
        clear(this, rdstate(this));
    }
}

unsafe fn store_state(this: *mut BasicIos, state: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let state = state & STATE_MASK;
    write_field(this, offset_of!(BasicIos, mystate), state);
    state & exceptions(this)
}

pub(in crate::misc) unsafe extern "win64" fn clear_reraise(
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    let masked = store_state(this, state);
    if masked != 0 {
        if reraise != 0 {
            vcruntime140::_CxxThrowException(ptr::null_mut(), ptr::null());
        } else {
            throw_failure(masked);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn clear(this: *mut BasicIos, state: i32) {
    clear_reraise(this, state, 0);
}

pub(in crate::misc) unsafe extern "win64" fn setstate_reraise(
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    clear_reraise(this, rdstate(this) | state, reraise);
}

pub(in crate::misc) unsafe extern "win64" fn setstate(this: *mut BasicIos, state: i32) {
    setstate_reraise(this, state, 0);
}

unsafe fn stream_state(this: *mut BasicIos, state: i32) -> i32 {
    if super::ios_rdbuf_get(this).is_null() {
        state | BAD
    } else {
        state
    }
}

// A sentry must publish the new state before _Unlock, but cannot
// let an exception cross that callback without first releasing the lock.
pub(super) unsafe fn record_stream_error(this: *mut BasicIos, state: i32) -> i32 {
    store_state(this, stream_state(this, rdstate(this) | state))
}

pub(in crate::misc) unsafe extern "win64" fn basic_clear_reraise(
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    clear_reraise(this, stream_state(this, state), reraise);
}

pub(in crate::misc) unsafe extern "win64" fn basic_clear(this: *mut BasicIos, state: u32) {
    basic_clear_reraise(this, state as i32, 0);
}

pub(in crate::misc) unsafe extern "win64" fn basic_setstate_reraise(
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    basic_clear_reraise(this, rdstate(this) | state, reraise);
}

pub(in crate::misc) unsafe extern "win64" fn basic_setstate(this: *mut BasicIos, state: u32) {
    basic_setstate_reraise(this, state as i32, 0);
}

pub(in crate::misc) unsafe extern "win64" fn set_flags(this: *mut BasicIos, flags: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old = super::ios_base_flags(this);
    write_field(this, offset_of!(BasicIos, fmtfl), flags & FMT_MASK);
    old
}

pub(in crate::misc) unsafe extern "win64" fn unsetf(this: *mut BasicIos, mask: i32) {
    if !this.is_null() {
        write_field(
            this,
            offset_of!(BasicIos, fmtfl),
            super::ios_base_flags(this) & !mask,
        );
    }
}

// MSVC's "_J" is a signed 64-bit streamsize even though Wine's .spec
// annotates this particular argument as "long".
pub(in crate::misc) unsafe extern "win64" fn precision(this: *const BasicIos) -> i64 {
    if this.is_null() {
        return 0;
    }
    read_field(this, offset_of!(BasicIos, prec))
}

pub(in crate::misc) unsafe extern "win64" fn set_precision(this: *mut BasicIos, value: i64) -> i64 {
    if this.is_null() {
        return 0;
    }
    let old = precision(this);
    write_field(this, offset_of!(BasicIos, prec), value);
    old
}

pub(in crate::misc) unsafe extern "win64" fn set_tie(
    this: *mut BasicIos,
    stream: *mut c_void,
) -> *mut c_void {
    if this.is_null() {
        return ptr::null_mut();
    }
    let old = super::ios_tie_get(this);
    write_field(this, offset_of!(BasicIos, tiestr), stream);
    old
}

pub(in crate::misc) unsafe extern "win64" fn wide_set_rdbuf(
    this: *mut BasicIosW,
    buffer: *mut BasicStreambufW,
) -> *mut BasicStreambufW {
    if this.is_null() {
        return ptr::null_mut();
    }
    let old = super::ios_w_rdbuf_get(this);
    write_field(this, offset_of!(BasicIosW, mystrbuf), buffer);
    basic_clear(this.cast(), 0);
    old
}

pub(in crate::misc) unsafe extern "win64" fn swap(this: *mut BasicIos, other: *mut BasicIos) {
    if this.is_null() || other.is_null() || this == other {
        return;
    }
    // Keep the vptr and standard stream registration with this object.
    let start = offset_of!(BasicIos, mystate);
    ptr::swap_nonoverlapping(
        this.cast::<u8>().add(start),
        other.cast::<u8>().add(start),
        BASE_SIZE - start,
    );
}

unsafe fn basic_swap(this: *mut BasicIos, other: *mut BasicIos, fill_size: usize) {
    if this.is_null() || other.is_null() || this == other {
        return;
    }
    swap(this, other);
    // The buffer belongs to the stream, while the tie and fill move with its formatting.
    let start = offset_of!(BasicIos, tiestr);
    ptr::swap_nonoverlapping(
        this.cast::<u8>().add(start),
        other.cast::<u8>().add(start),
        size_of::<usize>() + fill_size,
    );
}

pub(in crate::misc) unsafe extern "win64" fn char_swap(this: *mut BasicIos, other: *mut BasicIos) {
    basic_swap(this, other, size_of::<u8>());
}

pub(in crate::misc) unsafe extern "win64" fn wide_swap(
    this: *mut BasicIosW,
    other: *mut BasicIosW,
) {
    basic_swap(this.cast(), other.cast(), size_of::<u16>());
}

// Both value categories transfer the same state. Move construction leaves the
// destination without a buffer. The source keeps its own buffer, has no tie,
// and remains independently destructible. No copyfmt event is generated.
// The two delegating overloads are in Wine's include/msvcrt/ios.
unsafe fn move_ios(this: *mut BasicIos, rhs: *mut BasicIos, wide: bool) {
    if this.is_null() || rhs.is_null() || this == rhs {
        return;
    }
    // MSVC stl/inc/ios transfers formatting by swap. Even an initialized
    // destination must keep both objects' own destructor registrations.
    replace_buffer(this, ptr::null_mut());
    write_field(
        this,
        offset_of!(BasicIos, tiestr),
        ptr::null_mut::<c_void>(),
    );
    basic_swap(this, rhs, if wide { 2 } else { 1 });
}

pub(in crate::misc) unsafe extern "win64" fn char_move(this: *mut BasicIos, rhs: *mut BasicIos) {
    move_ios(this, rhs, false);
}

pub(in crate::misc) unsafe extern "win64" fn wide_move(this: *mut BasicIosW, rhs: *mut BasicIosW) {
    move_ios(this.cast(), rhs.cast(), true);
}

// _Smanip<int> has an eight-byte callable address followed by a 32-bit argument.
// The guest invokes the returned callback after the free function returns its sret.
type Manip = unsafe extern "win64" fn(*mut BasicIos, i32);

unsafe extern "win64" fn apply_setbase(this: *mut BasicIos, base: i32) {
    let flags = match base {
        8 => OCT,
        10 => DEC,
        16 => HEX,
        _ => 0,
    };
    super::ios_base_setf2(this, flags, DEC | OCT | HEX);
}

unsafe extern "win64" fn apply_setiosflags(this: *mut BasicIos, mask: i32) {
    super::ios_base_setf2(this, FMT_MASK, mask);
}

unsafe extern "win64" fn apply_resetiosflags(this: *mut BasicIos, mask: i32) {
    super::ios_base_setf2(this, 0, mask);
}

unsafe fn manip(out: *mut [usize; 2], func: Manip, arg: i32) -> *mut [usize; 2] {
    if !out.is_null() {
        ensure_vtables_registered();
        write_field(out, 0, func as *const ());
        write_field(out, size_of::<usize>(), arg);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn setbase(
    out: *mut [usize; 2],
    base: i32,
) -> *mut [usize; 2] {
    manip(out, apply_setbase, base)
}

pub(in crate::misc) unsafe extern "win64" fn setiosflags(
    out: *mut [usize; 2],
    mask: i32,
) -> *mut [usize; 2] {
    manip(out, apply_setiosflags, mask)
}

pub(in crate::misc) unsafe extern "win64" fn resetiosflags(
    out: *mut [usize; 2],
    mask: i32,
) -> *mut [usize; 2] {
    manip(out, apply_resetiosflags, mask)
}

// Both DLLs forward to the same storage, including the data exports used by
// inline MSVC code. MSVC starts with C and C++ streams synchronized.
pub(in crate::misc) static INDEX: AtomicI32 = AtomicI32::new(0);
pub(in crate::misc) static SYNC: AtomicU8 = AtomicU8::new(1);
pub(in crate::misc) static INIT_COUNT: AtomicI32 = AtomicI32::new(-1);
pub(in crate::misc) static WIDE_INIT_COUNT: AtomicI32 = AtomicI32::new(-1);

pub(in crate::misc) unsafe extern "win64" fn xalloc() -> i32 {
    INDEX.fetch_add(1, Ordering::SeqCst)
}

pub(in crate::misc) unsafe extern "win64" fn sync_with_stdio(sync: u8) -> u8 {
    SYNC.swap((sync != 0) as u8, Ordering::SeqCst)
}

pub(in crate::misc) unsafe extern "win64" fn init_count() -> *mut i32 {
    INIT_COUNT.as_ptr()
}

fn acquire_streams(counter: &AtomicI32) {
    let _ = counter.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
        Some(value.max(0).wrapping_add(1))
    });
}

pub(in crate::misc) unsafe extern "win64" fn init_acquire(_this: *mut c_void) {
    acquire_streams(&INIT_COUNT);
}

pub(in crate::misc) unsafe extern "win64" fn init_ctor(this: *mut c_void) -> *mut c_void {
    init_acquire(this);
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_init_ctor(this: *mut c_void) -> *mut c_void {
    acquire_streams(&WIDE_INIT_COUNT);
    this
}

// VC14 iostream.cpp and wiostrea.cpp use different flush order and read
// the exported _Ptr_* cells immediately before each individual flush.
fn release_streams(counter: &AtomicI32, wide: bool, mut flush: impl FnMut(usize)) {
    if counter.fetch_sub(1, Ordering::SeqCst) == 1 {
        let order = if wide { [1, 2, 3] } else { [2, 3, 1] };
        for which in order {
            flush(which);
        }
    }
}

unsafe fn flush_standard(kind: super::locale::Kind, which: usize) {
    ensure_vtables_registered();
    super::standard::initialize();
    let stream = super::standard::pointer(140, kind, which).read_unaligned();
    if !stream.is_null() {
        super::ostream::flush(stream);
    }
}

pub(in crate::misc) unsafe extern "win64" fn init_dtor(_this: *mut c_void) {
    release_streams(&INIT_COUNT, false, |which| {
        flush_standard(super::locale::Kind::Char, which)
    });
}

pub(in crate::misc) unsafe extern "win64" fn wide_init_dtor(_this: *mut c_void) {
    release_streams(&WIDE_INIT_COUNT, true, |which| {
        flush_standard(super::locale::Kind::Wide, which)
    });
}

// _UShinit owns the compatibility unsigned-short standard streams.
// It never changes the wchar_t initialization count. msvcp_win shares
// its 14.x streams and the corresponding counter with msvcp140.
static SHORT_INIT_COUNTS: [AtomicI32; 6] = [const { AtomicI32::new(-1) }; 6];

pub(in crate::misc) const fn short_count(version: u32) -> &'static AtomicI32 {
    &SHORT_INIT_COUNTS[match version {
        80 => 0,
        90 => 1,
        100 => 2,
        110 => 3,
        120 => 4,
        140 => 5,
        _ => panic!("invalid _UShinit version"),
    }]
}

pub(in crate::misc) unsafe extern "win64" fn ushort_ctor<const V: u32>(
    this: *mut c_void,
) -> *mut c_void {
    acquire_streams(short_count(V));
    this
}

pub(in crate::misc) unsafe extern "win64" fn ushort_dtor<const V: u32>(_this: *mut c_void) {
    release_streams(short_count(V), true, |which| {
        if V == 140 {
            flush_standard(super::locale::Kind::Short, which);
        } else {
            ensure_vtables_registered();
            super::standard::initialize();
            let stream =
                super::standard::pointer(V, super::locale::Kind::Short, which).read_unaligned();
            if !stream.is_null() {
                super::ostream::legacy::flush(V, stream);
            }
        }
    });
}

// The stream initialization classes are empty. Assignment gives back the left-hand object and
// does not acquire a new reference to the standard streams.
pub(in crate::misc) unsafe extern "win64" fn init_assign(
    this: *mut c_void,
    _rhs: *const c_void,
) -> *mut c_void {
    this
}

// The complete object locator is reached via vftable[-1]. The pinned Wine
// ios.c repeats _Iosb's RTTI name for ios_base. Use the class's own decorated
// name, as emitted by the MSVC ABI for std::ios_base, in that descriptor.
const BASE_NAME: &[u8] = b".?AVios_base@std@@";
const IOSB_NAME: &[u8] = b".?AV?$_Iosb@H@std@@";

pub(in crate::misc) static BASE_TABLE: Table<1, 2> = Table::new(
    &raw const BASE_TABLE,
    [BASE_NAME, IOSB_NAME],
    [Ptr(base_delete as *const ())],
);
pub(in crate::misc) static CHAR_TABLE: Table<1, 3> = Table::new(
    &raw const CHAR_TABLE,
    [
        b".?AV?$basic_ios@DU?$char_traits@D@std@@@std@@",
        BASE_NAME,
        IOSB_NAME,
    ],
    [Ptr(super::ios_deleting_dtor as *const ())],
);
pub(in crate::misc) static WIDE_TABLE: Table<1, 3> = Table::new(
    &raw const WIDE_TABLE,
    [
        b".?AV?$basic_ios@_WU?$char_traits@_W@std@@@std@@",
        BASE_NAME,
        IOSB_NAME,
    ],
    [Ptr(super::ios_w_deleting_dtor as *const ())],
);
pub(in crate::misc) static SHORT_TABLE: Table<1, 3> = Table::new(
    &raw const SHORT_TABLE,
    [
        b".?AV?$basic_ios@GU?$char_traits@G@std@@@std@@",
        BASE_NAME,
        IOSB_NAME,
    ],
    [Ptr(super::ios_w_deleting_dtor as *const ())],
);

unsafe extern "win64" fn base_delete(this: *mut BasicIos, flags: u32) -> *mut BasicIos {
    deleting_dtor(this.cast::<[u8; BASE_SIZE]>(), flags, |base| {
        base_dtor(base.cast())
    })
    .cast()
}

pub(in crate::misc) unsafe extern "win64" fn base_ctor(this: *mut BasicIos) -> *mut BasicIos {
    if !this.is_null() {
        ensure_vtables_registered();
        write_field(
            this,
            offset_of!(BasicIos, vtable),
            BASE_TABLE.slots.as_ptr(),
        );
        // The protected default ctor may be followed by destruction
        // without _Init. No word, callback or locale is owned yet.
        write_field(this, offset_of!(BasicIos, stdstr), 0usize);
        write_field(this, offset_of!(BasicIos, arr), ptr::null_mut::<Word>());
        write_field(
            this,
            offset_of!(BasicIos, calls),
            ptr::null_mut::<Callback>(),
        );
        write_field(
            this,
            offset_of!(BasicIos, ploc),
            ptr::null_mut::<[usize; 2]>(),
        );
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_init(this: *mut BasicIos) {
    if this.is_null() {
        return;
    }
    write_field(this, offset_of!(BasicIos, stdstr), 0usize);
    write_field(this, offset_of!(BasicIos, mystate), 0i32);
    write_field(this, offset_of!(BasicIos, except), 0i32);
    write_field(this, offset_of!(BasicIos, fmtfl), DEC | 1);
    write_field(this, offset_of!(BasicIos, prec), 6i64);
    write_field(this, offset_of!(BasicIos, wide), 0i64);
    write_field(this, offset_of!(BasicIos, arr), ptr::null_mut::<c_void>());
    write_field(this, offset_of!(BasicIos, calls), ptr::null_mut::<c_void>());
    let loc = heap::calloc(1, size_of::<[usize; 2]>()).cast::<[usize; 2]>();
    write_field(this, offset_of!(BasicIos, ploc), loc);
    if loc.is_null() {
        super::xbad_alloc();
        return;
    }
    super::locale::locale_ctor(loc);
}

pub(in crate::misc) unsafe extern "win64" fn base_dtor(this: *mut BasicIos) {
    if !this.is_null() && !STANDARD.still_open(this, offset_of!(BasicIos, stdstr)) {
        // Erase callbacks may still inspect the stream's locale and words.
        tidy(this);
        let loc = stream_locale(this);
        if !loc.is_null() {
            write_field(
                this,
                offset_of!(BasicIos, ploc),
                ptr::null_mut::<[usize; 2]>(),
            );
            super::locale::locale_dtor(loc);
            heap::free(loc.cast());
        }
    }
}

// Wine leaves _Addstd unimplemented. The MSVC ABI assigns the eight
// standard streams one-based indices, with duplicate registrations
// sharing the same index. See microsoft/STL stl/src/ios.cpp and
// stl/inc/xiosbase. The count belongs to the physical ios_base object,
// never to formatting state copied or swapped between two objects.
struct StandardEntry {
    address: usize,
    index: usize,
    open: usize,
}

struct StandardStreams(std::sync::Mutex<Vec<StandardEntry>>);

impl StandardStreams {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    unsafe fn register(&self, this: *mut BasicIos, offset: usize) {
        if this.is_null() {
            return;
        }
        let mut streams = crate::thread::defer_lock(&self.0);
        let address = this as usize;
        let index = if let Some(s) = streams.iter_mut().find(|s| s.address == address) {
            s.open = s.open.saturating_add(1);
            s.index
        } else {
            // MSVC caps the index at eight. Keeping the address as well
            // prevents a nonstandard extra stream from affecting teardown
            // of whichever object already owns the last slot.
            let index = (1..8)
                .find(|&i| streams.iter().all(|s| s.index != i))
                .unwrap_or(8);
            streams.push(StandardEntry {
                address,
                index,
                open: 1,
            });
            index
        };
        write_field(this, offset, index);
    }

    /// Return true while there is another matching registration. Drop
    /// the lock before running erase callbacks or destroying a locale.
    unsafe fn still_open(&self, this: *mut BasicIos, offset: usize) -> bool {
        let index: usize = read_field(this, offset);
        if index == 0 {
            return false;
        }
        let mut streams = crate::thread::defer_lock(&self.0);
        let Some(i) = streams
            .iter()
            .position(|s| s.address == this as usize && s.index == index)
        else {
            return false;
        };
        streams[i].open -= 1;
        if streams[i].open != 0 {
            return true;
        }
        streams.swap_remove(i);
        false
    }
}

static STANDARD: StandardStreams = StandardStreams::new();

pub(in crate::misc) unsafe extern "win64" fn add_std(this: *mut BasicIos) {
    STANDARD.register(this, offset_of!(BasicIos, stdstr));
}

// basic_ios::init obtains its fill from widen(' '). In the classic
// locale this is exactly a space. Detect that shared _Locimp before
// looking up ctype so constructing the static streams needs no guest
// dispatcher or virtual callback during runtime initialization.
unsafe fn classic_locale(this: *const BasicIos) -> bool {
    let loc = stream_locale(this);
    let classic = super::locale::locale_classic();
    loc.is_null() || (!classic.is_null() && loc.read_unaligned()[1] == classic.read_unaligned()[1])
}

pub(super) unsafe fn char_init(
    this: *mut BasicIos,
    buffer: *mut super::BasicStreambuf,
    is_std: u8,
) {
    if this.is_null() {
        return;
    }
    base_init(this);
    write_field(this, offset_of!(BasicIos, mystrbuf), buffer);
    write_field(
        this,
        offset_of!(BasicIos, tiestr),
        ptr::null_mut::<c_void>(),
    );
    let fill = if classic_locale(this) {
        b' '
    } else {
        char_widen(this, b' ')
    };
    write_field(this, offset_of!(BasicIos, fillch), fill);
    basic_clear(this, 0);
    if is_std != 0 {
        add_std(this);
    }
}

unsafe fn init_wide(this: *mut BasicIosW, buffer: *mut BasicStreambufW, is_std: u8, short: bool) {
    if this.is_null() {
        return;
    }
    base_init(this.cast());
    write_field(this, offset_of!(BasicIosW, mystrbuf), buffer);
    write_field(
        this,
        offset_of!(BasicIosW, tiestr),
        ptr::null_mut::<c_void>(),
    );
    let fill = if classic_locale(this.cast()) {
        u16::from(b' ')
    } else {
        widen(this, b' ', short)
    };
    write_field(this, offset_of!(BasicIosW, fillch), fill);
    basic_clear(this.cast(), 0);
    if is_std != 0 {
        add_std(this.cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn wide_init(
    this: *mut BasicIosW,
    buffer: *mut BasicStreambufW,
    is_std: u8,
) {
    init_wide(this, buffer, is_std, false)
}

pub(in crate::misc) unsafe extern "win64" fn short_init(
    this: *mut BasicIosW,
    buffer: *mut BasicStreambufW,
    is_std: u8,
) {
    init_wide(this, buffer, is_std, true)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_buf(
    this: *mut BasicIosW,
    buffer: *mut BasicStreambufW,
) -> *mut BasicIosW {
    super::ios_w_ctor(this);
    wide_init(this, buffer, 0);
    this
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor(this: *mut BasicIosW) -> *mut BasicIosW {
    super::ios_w_ctor(this);
    if !this.is_null() {
        write_field(
            this,
            offset_of!(BasicIosW, vtable),
            SHORT_TABLE.slots.as_ptr(),
        );
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor_buf(
    this: *mut BasicIosW,
    buffer: *mut BasicStreambufW,
) -> *mut BasicIosW {
    short_ctor(this);
    short_init(this, buffer, 0);
    this
}

// These unsigned-short specializations share the Win64 wchar_t operations.
pub(in crate::misc) unsafe extern "win64" fn short_dtor(this: *mut BasicIosW) {
    super::ios_w_dtor(this);
}

pub(in crate::misc) unsafe extern "win64" fn short_fill(this: *const BasicIosW) -> u16 {
    super::ios_w_fill_get(this)
}

pub(in crate::misc) unsafe extern "win64" fn short_set_fill(this: *mut BasicIosW, ch: u16) -> u16 {
    super::ios_w_fill_set(this, ch)
}

pub(in crate::misc) unsafe extern "win64" fn short_tie(this: *const BasicIosW) -> *mut c_void {
    super::ios_w_tie_get(this)
}

pub(in crate::misc) unsafe extern "win64" fn short_rdbuf(
    this: *const BasicIosW,
) -> *mut BasicStreambufW {
    super::ios_w_rdbuf_get(this)
}

// Protected set_rdbuf only changes the buffer. Unlike public rdbuf(sb) it
// cannot clear the current error state. See Wine include/msvcrt/ios.
pub(in crate::misc) unsafe extern "win64" fn replace_buffer(
    this: *mut BasicIos,
    buffer: *mut c_void,
) {
    if !this.is_null() {
        write_field(this, offset_of!(BasicIos, mystrbuf), buffer);
    }
}

// The extension slots use Win32 LONG, even in a 64-bit process. Each node
// stores both kinds of slot so iword(i) and pword(i) survive each other's writes.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc) struct Word {
    next: *mut Word,
    index: i32,
    integer: i32,
    pointer: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Callback {
    next: *mut Callback,
    index: i32,
    handler: usize,
}

const _: () = {
    assert!(size_of::<Word>() == 24 && size_of::<Callback>() == 24);
    assert!(offset_of!(Word, integer) == 12 && offset_of!(Word, pointer) == 16);
    assert!(offset_of!(Callback, handler) == 16);
};

const ERASE: i32 = 0;
const IMBUE: i32 = 1;
const COPYFMT: i32 = 2;

pub(in crate::misc) unsafe extern "win64" fn find_word(
    this: *mut BasicIos,
    index: i32,
) -> *mut Word {
    find_word_at(this, index, 140)
}

unsafe fn find_word_at(this: *mut BasicIos, index: i32, version: u32) -> *mut Word {
    let words = legacy::field(version, offset_of!(BasicIos, arr));
    if this.is_null() {
        return ptr::null_mut();
    }
    let head: *mut Word = read_field(this, words);
    let mut reusable: *mut Word = ptr::null_mut();
    let mut node = head;
    while !node.is_null() {
        let word = node.read_unaligned();
        if word.index == index {
            return node;
        }
        if reusable.is_null() && word.integer == 0 && word.pointer.is_null() {
            reusable = node;
        }
        node = word.next;
    }
    if !reusable.is_null() {
        write_field(reusable, offset_of!(Word, index), index);
        return reusable;
    }
    let node = heap::malloc(size_of::<Word>()).cast::<Word>();
    if node.is_null() {
        legacy::allocation_failure(version);
    }
    node.write_unaligned(Word {
        next: head,
        index,
        integer: 0,
        pointer: ptr::null_mut(),
    });
    write_field(this, words, node);
    node
}

pub(in crate::misc) unsafe extern "win64" fn iword(this: *mut BasicIos, index: i32) -> *mut i32 {
    let node = find_word(this, index);
    if node.is_null() {
        return ptr::null_mut();
    }
    field_ptr(node, offset_of!(Word, integer))
}

pub(in crate::misc) unsafe extern "win64" fn pword(
    this: *mut BasicIos,
    index: i32,
) -> *mut *mut c_void {
    let node = find_word(this, index);
    if node.is_null() {
        return ptr::null_mut();
    }
    field_ptr(node, offset_of!(Word, pointer))
}

pub(in crate::misc) unsafe extern "win64" fn register_callback(
    this: *mut BasicIos,
    handler: usize,
    index: i32,
) {
    register_callback_at(this, handler, index, 140)
}

unsafe fn register_callback_at(this: *mut BasicIos, handler: usize, index: i32, version: u32) {
    let calls = legacy::field(version, offset_of!(BasicIos, calls));
    if this.is_null() || handler == 0 {
        return;
    }
    let node = heap::malloc(size_of::<Callback>()).cast::<Callback>();
    if node.is_null() {
        legacy::allocation_failure(version);
    }
    let next = read_field(this, calls);
    node.write_unaligned(Callback {
        next,
        handler,
        index,
    });
    write_field(this, calls, node);
}

pub(in crate::misc) unsafe extern "win64" fn call_callbacks(this: *mut BasicIos, event: i32) {
    call_callbacks_at(this, event, offset_of!(BasicIos, calls))
}

unsafe fn call_callbacks_at(this: *mut BasicIos, event: i32, calls: usize) {
    if this.is_null() {
        return;
    }
    let mut node: *mut Callback = read_field(this, calls);
    // Callbacks may register additional callbacks. Snapshot addresses and
    // arguments before entering guest code, so additions start on the next event.
    let mut pending = Vec::new();
    while !node.is_null() {
        let cb = node.read_unaligned();
        pending.push((cb.handler, cb.index));
        node = cb.next;
    }
    for (handler, index) in pending {
        if handler != 0 {
            let _ = crate::call_guest8(
                handler,
                event as u32 as u64,
                this as u64,
                index as u32 as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn tidy(this: *mut BasicIos) {
    tidy_at(this, offset_of!(BasicIos, arr), offset_of!(BasicIos, calls))
}

unsafe fn tidy_at(this: *mut BasicIos, words: usize, calls: usize) {
    if this.is_null() {
        return;
    }
    call_callbacks_at(this, ERASE, calls);
    let mut word: *mut Word = read_field(this, words);
    let mut cb: *mut Callback = read_field(this, calls);
    write_field(this, words, ptr::null_mut::<Word>());
    write_field(this, calls, ptr::null_mut::<Callback>());
    while !word.is_null() && !legacy::still_shared(word) {
        let next = read_field(word, offset_of!(Word, next));
        heap::free(word.cast());
        word = next;
    }
    while !cb.is_null() && !legacy::still_shared(cb) {
        let next = read_field(cb, offset_of!(Callback, next));
        heap::free(cb.cast());
        cb = next;
    }
}

unsafe fn stream_locale(this: *const BasicIos) -> *mut [usize; 2] {
    if this.is_null() {
        return ptr::null_mut();
    }
    read_field(this, offset_of!(BasicIos, ploc))
}

pub(in crate::misc) unsafe extern "win64" fn base_getloc(
    this: *const BasicIos,
    out: *mut [usize; 2],
) -> *mut [usize; 2] {
    if this.is_null() || out.is_null() {
        return ptr::null_mut();
    }
    let src = stream_locale(this);
    if src.is_null() {
        // Statically initialized standard streams acquire a locale lazily.
        super::locale::locale_ctor(out)
    } else {
        super::locale::locale_copy_ctor(out, src)
    }
}

unsafe fn assign_locale(this: *mut BasicIos, loc: *const [usize; 2]) -> bool {
    let cur = stream_locale(this);
    if cur.is_null() {
        if loc.is_null() {
            return true;
        }
        let dst = heap::calloc(1, size_of::<[usize; 2]>()).cast::<[usize; 2]>();
        if dst.is_null() {
            return false;
        }
        super::locale::locale_copy_ctor(dst, loc);
        write_field(this, offset_of!(BasicIos, ploc), dst);
    } else if loc.is_null() {
        let mut default = [0usize; 2];
        super::locale::locale_ctor(&mut default);
        super::locale::locale_assign(cur, &default);
        super::locale::locale_dtor(&mut default);
    } else {
        super::locale::locale_assign(cur, loc);
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn base_imbue(
    this: *mut BasicIos,
    out: *mut [usize; 2],
    loc: *const [usize; 2],
) -> *mut [usize; 2] {
    if this.is_null() || out.is_null() || loc.is_null() {
        return ptr::null_mut();
    }
    if base_getloc(this, out).is_null() {
        return ptr::null_mut();
    }
    if !assign_locale(this, loc) {
        super::locale::locale_dtor(out);
        super::xbad_alloc();
        return ptr::null_mut();
    }
    call_callbacks(this, IMBUE);
    out
}

pub(in crate::misc) unsafe extern "win64" fn char_imbue(
    this: *mut BasicIos,
    out: *mut [usize; 2],
    loc: *const [usize; 2],
) -> *mut [usize; 2] {
    // MSVC stl/inc/ios performs ios_base::imbue before consulting rdbuf.
    // An imbue_event callback can replace the buffer observed below.
    if base_imbue(this, out, loc).is_null() {
        return ptr::null_mut();
    }
    let buffer = super::ios_rdbuf_get(this);
    if !buffer.is_null() {
        let mut old = [0usize; 2];
        if super::streambuf::try_pubimbue(buffer, &mut old, loc).is_null() {
            // The streambuf has released its temporary. No result reaches
            // the caller, so release the earlier ios_base result as well.
            super::locale::locale_dtor(out);
            crate::ucrt::cxx::throw_bad_alloc();
        }
        super::locale::locale_dtor(&mut old);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn wide_imbue(
    this: *mut BasicIosW,
    out: *mut [usize; 2],
    loc: *const [usize; 2],
) -> *mut [usize; 2] {
    // The locale pointer and virtual imbue slot are identical for all
    // three character types. The operation reads no character cells.
    char_imbue(this.cast(), out, loc)
}

unsafe fn copy_words_at(this: *mut BasicIos, rhs: *const BasicIos, version: u32) -> bool {
    let words = legacy::field(version, offset_of!(BasicIos, arr));
    let mut src: *mut Word = read_field(rhs, words);
    while !src.is_null() {
        let word = src.read_unaligned();
        if word.integer != 0 || !word.pointer.is_null() {
            let dst = find_word_at(this, word.index, version);
            if dst.is_null() {
                return false;
            }
            write_field(dst, offset_of!(Word, integer), word.integer);
            write_field(dst, offset_of!(Word, pointer), word.pointer);
        }
        src = word.next;
    }
    true
}

unsafe fn copy_callbacks_at(this: *mut BasicIos, rhs: *const BasicIos, version: u32) {
    let calls = legacy::field(version, offset_of!(BasicIos, calls));
    let mut node: *mut Callback = read_field(rhs, calls);
    while !node.is_null() {
        let cb = node.read_unaligned();
        register_callback_at(this, cb.handler, cb.index, version);
        node = cb.next;
    }
}

pub(in crate::misc) unsafe extern "win64" fn base_copyfmt(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    if this.is_null() || rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    tidy(this);
    // In MSVC 14.x the old locale is released before the new format
    // fields and words are copied. A facet can observe this in _Decref.
    if !assign_locale(this, stream_locale(rhs)) {
        super::xbad_alloc();
        return ptr::null_mut();
    }
    write_field(
        this,
        offset_of!(BasicIos, fmtfl),
        super::ios_base_flags(rhs),
    );
    write_field(this, offset_of!(BasicIos, prec), precision(rhs));
    write_field(
        this,
        offset_of!(BasicIos, wide),
        super::ios_base_width_get(rhs),
    );
    if !copy_words_at(this, rhs, 140) {
        return ptr::null_mut();
    }
    copy_callbacks_at(this, rhs, 140);
    // Callbacks observe the destination's original exception mask. Setting the
    // new mask last can raise ios_base::failure against the retained rdstate.
    call_callbacks(this, COPYFMT);
    set_exceptions(this, exceptions(rhs));
    this
}

pub(super) unsafe fn char_copyfmt(this: *mut BasicIos, rhs: *const BasicIos) -> *mut BasicIos {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        set_tie(this, super::ios_tie_get(rhs));
        super::ios_fill_set(this, super::ios_fill_get(rhs));
    }
    base_copyfmt(this, rhs)
}

pub(in crate::misc) unsafe extern "win64" fn wide_copyfmt(
    this: *mut BasicIosW,
    rhs: *const BasicIosW,
) -> *mut BasicIosW {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        set_tie(this.cast(), super::ios_w_tie_get(rhs));
        super::ios_w_fill_set(this, super::ios_w_fill_get(rhs));
    }
    base_copyfmt(this.cast(), rhs.cast()).cast()
}

// ios_base::failure inherits system_error. The thrown object has a 16-byte
// error_code following the exception data. Its category must remain distinct
// from both system_category() and generic_category().
static CATEGORY_TABLE: Table<6, 3> = Table::new(
    &raw const CATEGORY_TABLE,
    [
        b".?AV_Iostream_error_category@std@@",
        b".?AV_Generic_error_category@std@@",
        b".?AVerror_category@std@@",
    ],
    [
        Ptr(super::error_category_deleting_dtor as *const ()),
        Ptr(category_name as *const ()),
        Ptr(category_message as *const ()),
        Ptr(super::generic_category_default_error_condition as *const ()),
        Ptr(super::error_category_equiv_code_int as *const ()),
        Ptr(super::error_category_equiv_int_cond as *const ()),
    ],
);
static CATEGORY: [Ptr; 2] = [
    Ptr(CATEGORY_TABLE.slots.as_ptr().cast()),
    Ptr((&raw const CATEGORY).cast()),
];
const _: () = assert!(size_of::<[Ptr; 2]>() == size_of::<StdErrorCategory>());

unsafe extern "win64" fn category_name(_this: *const StdErrorCategory) -> *const c_char {
    c"iostream".as_ptr()
}

unsafe extern "win64" fn category_message(
    this: *const StdErrorCategory,
    out: *mut [u8; 32],
    code: i32,
) -> *mut [u8; 32] {
    if code == 1 {
        super::write_msvc_string(out, "iostream error");
        out
    } else {
        super::generic_category_message(this, out, code)
    }
}

// The system_error family adds a 16-byte error_code to std::exception.
// Each element owns just its exception message, but an array destructor
// must validate its cookie and advance by the whole 40-byte object.
pub(super) unsafe extern "win64" fn system_deleting_dtor(
    this: *mut StdSystemError,
    flags: u32,
) -> *mut StdSystemError {
    deleting_dtor(this, flags, |item| {
        super::exception_deleting_dtor(item.cast(), 0);
    })
}

static SYSTEM_BASE_TABLE: Table<2, 3> = Table::new(
    &raw const SYSTEM_BASE_TABLE,
    [
        b".?AV_System_error@std@@",
        b".?AVruntime_error@std@@",
        b".?AVexception@std@@",
    ],
    [
        Ptr(system_deleting_dtor as *const ()),
        Ptr(super::exception_what as *const ()),
    ],
);

pub(super) unsafe extern "win64" fn system_base_copy_ctor(
    dst: *mut StdSystemError,
    src: *const StdSystemError,
) -> *mut StdSystemError {
    super::system_error_copy_ctor(dst, src);
    if !dst.is_null() && !src.is_null() {
        write_field(
            dst,
            offset_of!(StdException, vtable),
            SYSTEM_BASE_TABLE.slots.as_ptr(),
        );
    }
    dst
}

static FAILURE_TABLE: Table<2, 5> = Table::new(
    &raw const FAILURE_TABLE,
    [
        b".?AVfailure@ios_base@std@@",
        b".?AVsystem_error@std@@",
        b".?AV_System_error@std@@",
        b".?AVruntime_error@std@@",
        b".?AVexception@std@@",
    ],
    [
        Ptr(system_deleting_dtor as *const ()),
        Ptr(super::exception_what as *const ()),
    ],
);

unsafe extern "win64" fn failure_copy_ctor(
    dst: *mut StdSystemError,
    src: *const StdSystemError,
) -> *mut StdSystemError {
    super::system_error_copy_ctor(dst, src);
    if !dst.is_null() && !src.is_null() {
        write_field(
            dst,
            offset_of!(StdException, vtable),
            FAILURE_TABLE.slots.as_ptr(),
        );
    }
    dst
}

// A generic copy constructor can have more than one native address across
// codegen units. Register the actual pointers captured by each ThrowInfo.
fn registered_metadata<const N: usize>(
    slab: &'static crate::ucrt::cxx::ThrowSlab<N>,
    entries: [(*const u8, usize, *const ()); N],
    dtor: *const (),
) -> Option<(*const u8, usize)> {
    for addr in entries.iter().map(|entry| entry.2).chain([dtor]) {
        crate::register_native_va(addr as u64, addr as usize);
    }
    slab.metadata(entries, dtor)
}

fn failure_metadata() -> Option<(*const u8, usize)> {
    use crate::ucrt::cxx::ThrowSlab;
    static SLAB: ThrowSlab<5> = ThrowSlab::new();
    const SYSTEM_SIZE: usize = size_of::<StdSystemError>();
    const BASE_SIZE: usize = size_of::<StdException>();
    registered_metadata(
        &SLAB,
        [
            (
                FAILURE_TABLE.descriptor(0),
                SYSTEM_SIZE,
                failure_copy_ctor as *const (),
            ),
            (
                FAILURE_TABLE.descriptor(1),
                SYSTEM_SIZE,
                super::system_error_copy_ctor as *const (),
            ),
            (
                FAILURE_TABLE.descriptor(2),
                SYSTEM_SIZE,
                system_base_copy_ctor as *const (),
            ),
            (
                FAILURE_TABLE.descriptor(3),
                BASE_SIZE,
                super::runtime_error_copy_ctor as *const (),
            ),
            (
                FAILURE_TABLE.descriptor(4),
                BASE_SIZE,
                super::exception_copy_ctor as *const (),
            ),
        ],
        super::system_error_unwind_dtor as *const (),
    )
}

fn failure_message(masked: i32) -> &'static CStr {
    if masked & EOF != 0 {
        c"eofbit is set"
    } else if masked & FAIL != 0 {
        c"failbit is set"
    } else if masked & BAD != 0 {
        c"badbit is set"
    } else {
        c"_Hardfail is set"
    }
}

unsafe fn failure_object(masked: i32) -> StdSystemError {
    let message = failure_message(masked);
    let len = message.to_bytes_with_nul().len();
    let buf = heap::malloc(len).cast::<c_char>();
    let data = if buf.is_null() {
        vcruntime140::StdExceptionData {
            what: message.as_ptr(),
            do_free: 0,
        }
    } else {
        ptr::copy_nonoverlapping(message.as_ptr(), buf, len);
        vcruntime140::StdExceptionData {
            what: buf,
            do_free: 1,
        }
    };
    StdSystemError {
        base: StdException {
            vtable: FAILURE_TABLE.slots.as_ptr(),
            data,
        },
        code: StdErrorCode {
            val: 1,
            _pad: 0,
            cat: CATEGORY.as_ptr().cast(),
        },
    }
}

pub(super) unsafe fn throw_failure(masked: i32) {
    ensure_vtables_registered();
    let Some((info, base)) = failure_metadata() else {
        log::error!("msvcp140: ios_base::failure metadata is outside the Win64 RVA range");
        crate::ucrt::runtime::terminate();
    };
    let obj = heap::malloc(size_of::<StdSystemError>()).cast::<StdSystemError>();
    if obj.is_null() {
        super::xbad_alloc();
        return;
    }
    obj.write_unaligned(failure_object(masked));
    vcruntime140::throw_cxx_exception_with_base(obj.cast(), info, base);
}

pub(super) fn register_static_vtables() {
    use super::rtti::register_slots;

    register_slots(&BASE_TABLE.slots);
    register_slots(&CHAR_TABLE.slots);
    register_slots(&WIDE_TABLE.slots);
    register_slots(&SHORT_TABLE.slots);
    register_slots(&CATEGORY_TABLE.slots);
    register_slots(&FAILURE_TABLE.slots);
    register_slots(&SYSTEM_BASE_TABLE.slots);
    legacy::register_static_vtables();
    for addr in [
        apply_setbase as *const (),
        apply_setiosflags as *const (),
        apply_resetiosflags as *const (),
        failure_copy_ctor as *const (),
        system_base_copy_ctor as *const (),
    ] {
        crate::register_native_va(addr as u64, addr as usize);
    }
}

// MSVC evaluates use_facet(getloc()).narrow/widen in one expression.
// A user facet may replace the stream locale from its override. Retain
// the selected implementation through the end of the virtual call.
unsafe fn convert<T>(this: *const BasicIos, operation: impl FnOnce(*const [usize; 2]) -> T) -> T {
    let mut temporary = [0usize; 2];
    base_getloc(this, &mut temporary);
    let result = operation(&temporary);
    super::locale::locale_dtor(&mut temporary);
    result
}

// Keep character conversion on the locale's ctype facet, including custom
// virtual overrides. unsigned short and wchar_t have different facet IDs.
pub(super) unsafe fn char_widen(this: *const BasicIos, ch: u8) -> u8 {
    if this.is_null() {
        return ch;
    }
    convert(this, |loc| {
        let facet = super::ctype::use_char_facet(loc);
        super::ctype::char_widen_ch(facet, ch)
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_narrow(
    this: *const BasicIos,
    ch: u8,
    default: u8,
) -> u8 {
    if this.is_null() {
        return default;
    }
    convert(this, |loc| {
        let facet = super::ctype::use_char_facet(loc);
        super::ctype::char_narrow_ch(facet, ch, default)
    })
}

unsafe fn narrow(this: *const BasicIosW, ch: u16, default: u8, short: bool) -> u8 {
    if this.is_null() {
        return default;
    }
    convert(this.cast(), |loc| {
        let facet = super::ctype::use_wide_facet(loc, short);
        super::ctype::wide_narrow_ch(facet, ch, default)
    })
}

unsafe fn widen(this: *const BasicIosW, ch: u8, short: bool) -> u16 {
    if this.is_null() {
        return 0;
    }
    convert(this.cast(), |loc| {
        let facet = super::ctype::use_wide_facet(loc, short);
        super::ctype::wide_widen_ch(facet, ch)
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_narrow(
    this: *const BasicIosW,
    ch: u16,
    default: u8,
) -> u8 {
    narrow(this, ch, default, false)
}

pub(in crate::misc) unsafe extern "win64" fn short_narrow(
    this: *const BasicIosW,
    ch: u16,
    default: u8,
) -> u8 {
    narrow(this, ch, default, true)
}

pub(in crate::misc) unsafe extern "win64" fn wide_widen(this: *const BasicIosW, ch: u8) -> u16 {
    widen(this, ch, false)
}

pub(in crate::misc) unsafe extern "win64" fn short_widen(this: *const BasicIosW, ch: u8) -> u16 {
    widen(this, ch, true)
}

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

    #[test]
    fn unaligned_base_fields_and_state_masks_through_both_dlls() {
        unsafe {
            for dll in DLLS {
                type SetPrecision = unsafe extern "win64" fn(*mut BasicIos, i64) -> i64;
                type SetMask = unsafe extern "win64" fn(*mut BasicIos, i32);
                type Status = unsafe extern "win64" fn(*const BasicIos) -> u8;
                let set: SetPrecision =
                    transmute(lookup(dll, "?precision@ios_base@std@@QEAA_J_J@Z"));
                let set_mask: SetMask =
                    transmute(lookup(dll, "?exceptions@ios_base@std@@QEAAXH@Z"));
                let not: Status = transmute(lookup(dll, "??7ios_base@std@@QEBA_NXZ"));
                let mut bytes = [0xa5u8; BASE_SIZE + 8];
                let ios = bytes.as_mut_ptr().add(1).cast::<BasicIos>();
                assert_eq!(base_ctor(ios), ios);
                base_init(ios);
                assert_eq!(
                    read_field::<_, *const ()>(ios, 0),
                    lookup(dll, "??_7ios_base@std@@6B@")
                );
                assert_eq!(rdstate(ios), 0);
                assert_eq!(set(ios, (1i64 << 45) + 7), 6);
                assert_eq!(set(ios, -9), (1i64 << 45) + 7);
                assert_eq!(precision(ios), -9);
                assert_eq!(set_flags(ios, 0x512_0345), 0x201);
                unsetf(ios, 0x300);
                assert_eq!(crt::ios_base_flags(ios), 0x45);

                set_mask(ios, -1);
                assert_eq!(exceptions(ios), STATE_MASK);
                set_mask(ios, 0);
                clear(ios, 0x108 | EOF | HARD_FAIL);
                assert_eq!(rdstate(ios), EOF | HARD_FAIL);
                assert_eq!((not(ios), bad(ios), eof(ios)), (0, 0, 1));
                setstate(ios, FAIL);
                assert_eq!((not(ios), bad(ios), eof(ios)), (1, 0, 1));
                setstate(ios, BAD);
                assert_eq!(rdstate(ios), STATE_MASK);
                assert_eq!(bad(ios), 1);
                clear_reraise(ios, 0, 1);
                assert_eq!(rdstate(ios), 0);
                base_dtor(ios);
                assert_eq!(bytes[0], 0xa5);
                assert_eq!(&bytes[BASE_SIZE + 1..], &[0xa5; 7]);
            }
            assert!(iword(ptr::null_mut(), 0).is_null());
            assert!(pword(ptr::null_mut(), 0).is_null());
            assert_eq!(bad(ptr::null()), 1);
        }
    }

    #[test]
    fn manipulator_sret_and_callable_omit_padding() {
        unsafe {
            type Build = unsafe extern "win64" fn(*mut [usize; 2], i32) -> *mut [usize; 2];
            for dll in DLLS {
                let mut raw = [0u8; size_of::<BasicIos>() + 8];
                let ios = raw.as_mut_ptr().add(3).cast::<BasicIos>();
                set_flags(ios, 0x201);
                for (name, arg, flags) in [
                    ("?setiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", 0x1000c, 0x20d),
                    ("?resetiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", 8, 0x205),
                    ("?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", 16, 0x805),
                    ("?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", 8, 0x405),
                    ("?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", 10, 0x205),
                    ("?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", -1, 5),
                ] {
                    let build: Build = transmute(lookup(dll, name));
                    let mut bytes = [0xcdu8; 21];
                    let out = bytes.as_mut_ptr().add(3).cast::<[usize; 2]>();
                    assert_eq!(build(out, arg), out);
                    assert!(build(ptr::null_mut(), arg).is_null());
                    assert_eq!(&bytes[..3], &[0xcd; 3]);
                    assert_eq!(&bytes[15..], &[0xcd; 6]);
                    let callback: Manip = transmute(read_field::<_, *const ()>(out, 0));
                    let actual: i32 = read_field(out, 8);
                    assert_eq!(actual, arg);
                    callback(ios, actual);
                    assert_eq!(crt::ios_base_flags(ios), flags);
                }
            }
        }
    }

    #[test]
    fn wide_and_short_buffer_replacement_and_swap() {
        unsafe {
            type Ctor =
                unsafe extern "win64" fn(*mut BasicIosW, *mut BasicStreambufW) -> *mut BasicIosW;
            type Replace = unsafe extern "win64" fn(*mut BasicIosW, *mut BasicStreambufW);
            for dll in DLLS {
                let ctor: Ctor = transmute(lookup(dll, "??0?$basic_ios@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z"));
                let replace: Replace = transmute(lookup(dll, "?set_rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@@Z"));
                let mut a = [0xadu8; size_of::<BasicIosW>() + 8];
                let mut b = [0xceu8; size_of::<BasicIosW>() + 8];
                let x = a.as_mut_ptr().add(1).cast::<BasicIosW>();
                let y = b.as_mut_ptr().add(3).cast::<BasicIosW>();
                let mut left: BasicStreambufW = std::mem::zeroed();
                let mut right: BasicStreambufW = std::mem::zeroed();
                assert_eq!(ctor(x, ptr::null_mut()), x);
                wide_ctor_buf(y, &mut right);
                x.cast::<u8>().add(0x5a).write(0xad);
                assert_eq!(rdstate(x.cast()), BAD);
                replace(x, &mut left);
                assert_eq!(rdstate(x.cast()), BAD);
                assert_eq!(short_rdbuf(x), &mut left as *mut _);
                assert_eq!(wide_set_rdbuf(x, ptr::null_mut()), &mut left as *mut _);
                basic_clear(x.cast(), 0);
                assert_eq!(rdstate(x.cast()), BAD);
                assert!(wide_set_rdbuf(x, &mut left).is_null());
                assert_eq!(rdstate(x.cast()), 0);
                basic_setstate(x.cast(), EOF as u32);
                assert_eq!(short_set_fill(x, 0x1234), 32);
                assert!(set_tie(x.cast(), y.cast()).is_null());
                wide_swap(x, y);
                assert_eq!(short_rdbuf(x), &mut left as *mut _);
                assert_eq!(short_rdbuf(y), &mut right as *mut _);
                assert_eq!((short_fill(x), short_fill(y)), (32, 0x1234));
                assert_eq!(short_tie(y), y.cast());
                assert_eq!(rdstate(y.cast()), EOF);
                assert_eq!(
                    read_field::<_, *const ()>(x, 0),
                    SHORT_TABLE.slots.as_ptr().cast()
                );
                assert_eq!(
                    read_field::<_, *const ()>(y, 0),
                    WIDE_TABLE.slots.as_ptr().cast()
                );
                wide_swap(y, y);
                assert_eq!(wide_copyfmt(x, y), x);
                assert_eq!(short_fill(x), 0x1234);
                assert_eq!(rdstate(x.cast()), 0);
                assert_eq!(short_rdbuf(x), &mut left as *mut _);
                assert_eq!(a[1 + 0x5a], 0xad);
                short_dtor(x);
                crt::ios_w_dtor(y);
            }
        }
    }

    thread_local! {
        static EVENTS: RefCell<Vec<(i32, i32, i32)>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn observe(
        event: u64,
        stream: u64,
        index: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ios = stream as *mut BasicIos;
        EVENTS.with(|list| {
            list.borrow_mut()
                .push((event as i32, index as i32, exceptions(ios)))
        });
        if event as i32 == IMBUE && index as i32 == -7 {
            register_callback(ios, observe as *const () as usize, 11);
        }
        0
    }

    #[test]
    fn extension_slots_callbacks_copy_and_cleanup() {
        unsafe {
            type Register = unsafe extern "win64" fn(*mut BasicIos, usize, i32);
            type Pword = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut *mut c_void;
            let cb = observe as *const () as usize;
            crate::register_native_va(cb as u64, cb);
            for dll in DLLS {
                let register: Register = transmute(lookup(
                    dll,
                    "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z",
                ));
                let slot: Pword = transmute(lookup(dll, "?pword@ios_base@std@@QEAAAEAPEAXH@Z"));
                EVENTS.with(|list| list.borrow_mut().clear());
                let mut a = [0u8; size_of::<BasicIos>() + 8];
                let mut b = [0u8; size_of::<BasicIos>() + 8];
                let x = a.as_mut_ptr().add(5).cast::<BasicIos>();
                let y = b.as_mut_ptr().add(1).cast::<BasicIos>();
                base_init(x);
                base_init(y);
                let key = xalloc();
                let ix = iword(x, key);
                let px = slot(x, key);
                assert_eq!(ix.read_unaligned(), 0);
                assert!(px.read_unaligned().is_null());
                ix.write_unaligned(-41);
                px.write_unaligned(x.cast());
                assert_eq!(iword(x, key).read_unaligned(), -41);
                let empty = find_word(x, key.wrapping_add(1));
                assert_eq!(find_word(x, key), ix.cast::<u8>().sub(12).cast());
                assert_eq!(find_word(x, key.wrapping_add(2)), empty);
                register(x, cb, -7);
                register(y, cb, 12);
                register(y, cb, 13);
                set_exceptions(x, FAIL);
                clear(y, EOF);
                let mut loc = [0usize; 2];
                let mut old = [0usize; 2];
                base_getloc(x, &mut loc);
                assert_eq!(base_imbue(x, &mut old, &loc), &mut old as *mut _);
                crt::locale::locale_dtor(&mut old);
                crt::locale::locale_dtor(&mut loc);
                assert_eq!(EVENTS.with(|list| list.take()), [(IMBUE, -7, FAIL)]);
                assert_eq!(base_copyfmt(y, x), y);
                assert_eq!(base_copyfmt(y, y), y);
                assert_eq!(
                    EVENTS.with(|list| list.take()),
                    [
                        (ERASE, 13, 0),
                        (ERASE, 12, 0),
                        (COPYFMT, -7, 0),
                        (COPYFMT, 11, 0)
                    ]
                );
                assert_eq!((exceptions(y), rdstate(y)), (FAIL, EOF));
                assert_ne!(iword(y, key), ix);
                assert_ne!(slot(y, key), px);
                assert_eq!(iword(y, key).read_unaligned(), -41);
                assert_eq!(slot(y, key).read_unaligned(), x.cast());
                iword(y, key).write_unaligned(5);
                assert_eq!(ix.read_unaligned(), -41);
                base_dtor(x);
                assert_eq!(iword(y, key).read_unaligned(), 5);
                tidy(y);
                assert!(read_field::<_, *mut Word>(y, offset_of!(BasicIos, arr)).is_null());
                assert!(read_field::<_, *mut Callback>(y, offset_of!(BasicIos, calls)).is_null());
                base_dtor(y);
                assert_eq!(
                    EVENTS.with(|list| list.take()),
                    [
                        (ERASE, 11, FAIL),
                        (ERASE, -7, FAIL),
                        (ERASE, -7, FAIL),
                        (ERASE, 11, FAIL)
                    ]
                );
            }
        }
    }

    #[test]
    fn shared_counter_storage_and_typed_init_entry_points() {
        unsafe {
            type Acquire = unsafe extern "win64" fn(*mut c_void) -> *mut c_void;
            type Release = unsafe extern "win64" fn(*mut c_void);
            type Toggle = unsafe extern "win64" fn(u8) -> u8;
            let previous = INIT_COUNT.swap(5, Ordering::SeqCst);
            let previous_wide = WIDE_INIT_COUNT.swap(6, Ordering::SeqCst);
            for dll in DLLS {
                assert_eq!(
                    lookup(dll, "?_Init_cnt@Init@ios_base@std@@0HA"),
                    init_count().cast()
                );
                assert_eq!(
                    lookup(dll, "?_Index@ios_base@std@@0HA"),
                    INDEX.as_ptr().cast()
                );
                assert_eq!(
                    lookup(dll, "?_Sync@ios_base@std@@0_NA"),
                    SYNC.as_ptr().cast()
                );
                let toggle: Toggle =
                    transmute(lookup(dll, "?sync_with_stdio@ios_base@std@@SA_N_N@Z"));
                let before = toggle(1);
                assert_eq!(toggle(0), 1);
                assert_eq!(toggle(before), 0);
                let ctor: Acquire = transmute(lookup(dll, "??0Init@ios_base@std@@QEAA@XZ"));
                let dtor: Release = transmute(lookup(dll, "??1Init@ios_base@std@@QEAA@XZ"));
                let wctor: Acquire = transmute(lookup(dll, "??0_Winit@std@@QEAA@XZ"));
                let wdtor: Release = transmute(lookup(dll, "??1_Winit@std@@QEAA@XZ"));
                let mut byte = 7u8;
                let object = ptr::addr_of_mut!(byte).cast();
                assert_eq!(ctor(object), object);
                assert_eq!(wctor(object), object);
                assert_eq!(INIT_COUNT.load(Ordering::SeqCst), 6);
                assert_eq!(WIDE_INIT_COUNT.load(Ordering::SeqCst), 7);
                dtor(object);
                wdtor(object);
                assert_eq!(INIT_COUNT.load(Ordering::SeqCst), 5);
                assert_eq!(WIDE_INIT_COUNT.load(Ordering::SeqCst), 6);
                assert_eq!(byte, 7);
            }
            INIT_COUNT.store(previous, Ordering::SeqCst);
            WIDE_INIT_COUNT.store(previous_wide, Ordering::SeqCst);
        }
    }

    #[test]
    fn typed_failure_keeps_category_message_and_all_catch_bases() {
        unsafe {
            let (info, base) = failure_metadata().unwrap();
            let resolve =
                |p: *const u8, off| (base + read_field::<_, u32>(p, off) as usize) as *const u8;
            assert_eq!(
                resolve(info, 4),
                (crt::system_error_unwind_dtor as *const ()).cast()
            );
            let arr = resolve(info, 12);
            assert_eq!(read_field::<_, u32>(arr, 0), 5);
            for (i, size) in [40, 40, 40, 24, 24].into_iter().enumerate() {
                let ty = resolve(arr, 4 * (i + 1));
                assert_eq!(resolve(ty, 4), FAILURE_TABLE.descriptor(i));
                assert_eq!(read_field::<_, i32>(ty, 20), size);
                assert_ne!(read_field::<_, u32>(ty, 24), 0);
            }
            let mut out = [0u8; size_of::<StdSystemError>() + 8];
            let copied = out.as_mut_ptr().add(3).cast::<StdSystemError>();
            let mut original = failure_object(BAD | FAIL);
            assert_eq!(failure_copy_ctor(copied, &original), copied);
            assert_eq!(
                CStr::from_ptr(crt::exception_what(copied.cast())),
                c"failbit is set"
            );
            let code: StdErrorCode = read_field(copied, offset_of!(StdSystemError, code));
            assert_eq!(code.val, 1);
            assert_eq!(CStr::from_ptr(category_name(code.cat)), c"iostream");
            let mut text = [0u8; 32];
            category_message(code.cat, &mut text, 1);
            assert_eq!(&text[..15], b"iostream error\0");
            assert_ne!(original.base.data.what, crt::exception_what(copied.cast()));
            crt::exception_deleting_dtor(copied.cast(), 0);
            assert_eq!(CStr::from_ptr(original.base.data.what), c"failbit is set");
            crt::exception_deleting_dtor(&mut original.base, 0);
        }
    }

    #[test]
    fn move_transfers_extension_ownership_without_changing_source_buffer() {
        unsafe {
            type Move = unsafe extern "win64" fn(*mut BasicIos, *mut BasicIos);
            for dll in DLLS {
                let transfer: Move = transmute(lookup(
                    dll,
                    "?move@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAX$$QEAV12@@Z",
                ));
                let mut a = [0xadu8; size_of::<BasicIos>() + 8];
                let mut b = [0xceu8; size_of::<BasicIos>() + 8];
                let dst = a.as_mut_ptr().add(1).cast::<BasicIos>();
                let src = b.as_mut_ptr().add(3).cast::<BasicIos>();
                let mut buffer: crt::BasicStreambuf = std::mem::zeroed();
                crt::ios_ctor(dst);
                crt::ios_ctor_sb(src, &mut buffer);
                let word = iword(src, 14);
                word.write_unaligned(-37);
                set_tie(src, dst.cast());
                crt::ios_fill_set(src, b'#');
                transfer(dst, src);
                assert_eq!(iword(dst, 14), word);
                assert!(crt::ios_rdbuf_get(dst).is_null());
                assert_eq!(crt::ios_rdbuf_get(src), &mut buffer as *mut _);
                assert_eq!(crt::ios_fill_get(dst), b'#');
                assert_eq!(crt::ios_tie_get(dst), dst.cast());
                assert!(crt::ios_tie_get(src).is_null());
                transfer(dst, dst);
                assert_eq!(iword(src, 14).read_unaligned(), 0);
                crt::ios_dtor(src);
                assert_eq!(iword(dst, 14).read_unaligned(), -37);
                crt::ios_dtor(dst);
            }
        }
    }

    #[test]
    fn standard_stream_registration_is_physical_and_suppresses_only_matching_destructors() {
        unsafe {
            type Add = unsafe extern "win64" fn(*mut BasicIos);
            let add: Add = transmute(lookup(DLLS[0], "?_Addstd@ios_base@std@@SAXPEAV12@@Z"));
            let again: Add = transmute(lookup(DLLS[1], "?_Addstd@ios_base@std@@SAXPEAV12@@Z"));
            let mut a = [0xceu8; BASE_SIZE + 2];
            let mut b = [0xcdu8; BASE_SIZE + 2];
            let x = a.as_mut_ptr().add(1).cast::<BasicIos>();
            let y = b.as_mut_ptr().add(1).cast::<BasicIos>();
            base_init(x);
            base_init(y);
            add(x);
            let std_index = read_field::<_, usize>(x, 8);
            assert!((1..=8).contains(&std_index));
            again(x);
            assert_eq!(read_field::<_, usize>(x, 8), std_index);
            base_copyfmt(y, x);
            assert_eq!(read_field::<_, usize>(y, 8), 0);
            swap(y, x);
            assert_eq!(read_field::<_, usize>(x, 8), std_index);
            assert_eq!(read_field::<_, usize>(y, 8), 0);
            let key = xalloc();
            let slot = iword(x, key);
            slot.write_unaligned(-21);
            let locale = stream_locale(x);
            assert!(!locale.is_null());
            base_dtor(x);
            assert_eq!(stream_locale(x), locale);
            assert_eq!(iword(x, key), slot);
            assert_eq!(slot.read_unaligned(), -21);
            base_dtor(y);
            assert!(stream_locale(y).is_null());
            base_dtor(x);
            assert!(stream_locale(x).is_null());
            assert_eq!((a[0], a[BASE_SIZE + 1]), (0xce, 0xce));
            assert_eq!((b[0], b[BASE_SIZE + 1]), (0xcd, 0xcd));
        }
    }

    thread_local! {
        static REBOUND: std::cell::Cell<*mut c_void> = const { std::cell::Cell::new(ptr::null_mut()) };
        static IMBUE_ORDER: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn rebind(event: i32, ios: *mut BasicIos, _: i32) {
        if event == IMBUE {
            IMBUE_ORDER.with(|events| events.borrow_mut().push(ios as usize));
            REBOUND.with(|cell| replace_buffer(ios, cell.get()));
        }
    }

    unsafe extern "win64" fn observe_buffer(buf: *mut crt::BasicStreambuf, _: *const [usize; 2]) {
        IMBUE_ORDER.with(|events| events.borrow_mut().push(buf as usize));
    }

    #[test]
    fn imbue_event_can_replace_the_buffer_before_its_virtual_imbue() {
        type Imbue = unsafe extern "win64" fn(
            *mut BasicIos,
            *mut [usize; 2],
            *const [usize; 2],
        ) -> *mut [usize; 2];
        unsafe {
            for callback in [rebind as *const (), observe_buffer as *const ()] {
                crate::register_native_va(callback as u64, callback as usize);
            }
            let mut table = crt::BASIC_STREAMBUF_VTABLE;
            table[14] = Ptr(observe_buffer as *const ());
            for dll in DLLS {
                let imbue: Imbue = transmute(lookup(
                    dll,
                    "?imbue@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z",
                ));
                let mut stores = [[0u8; size_of::<crt::BasicStreambuf>() + 1]; 2];
                let [before, after] = stores.each_mut().map(|storage| {
                    let buf = crt::streambuf_ctor(storage.as_mut_ptr().add(1).cast());
                    buf.cast::<*const Ptr>().write_unaligned(table.as_ptr());
                    buf
                });
                let mut object = [0xceu8; size_of::<BasicIos>() + 2];
                let ios = object.as_mut_ptr().add(1).cast::<BasicIos>();
                crt::ios_ctor(ios);
                char_init(ios, ptr::null_mut(), 0);
                clear(ios, 0);
                assert_eq!(rdstate(ios), 0);
                basic_setstate(ios, 0);
                assert_eq!(rdstate(ios), BAD);
                crt::ios_rdbuf_set(ios, before);
                assert_eq!(rdstate(ios), 0);
                REBOUND.with(|cell| cell.set(after.cast()));
                IMBUE_ORDER.with(|events| events.borrow_mut().clear());
                register_callback(ios, rebind as *const () as usize, 77);
                let mut locale = [0usize; 2];
                crt::locale::locale_ctor(&mut locale);
                let mut raw = [0xfdu8; 18];
                let old = raw.as_mut_ptr().add(1).cast::<[usize; 2]>();
                assert!(imbue(ios, old, ptr::null()).is_null());
                assert_eq!(imbue(ios, old, &locale), old);
                assert_eq!(
                    IMBUE_ORDER.with(|events| events.take()),
                    [ios as usize, after as usize]
                );
                assert_eq!(crt::ios_rdbuf_get(ios), after);
                assert_eq!((raw[0], raw[17]), (0xfd, 0xfd));
                crt::locale::locale_dtor(old);
                crt::locale::locale_dtor(&mut locale);
                crt::ios_dtor(ios);
                crt::streambuf_dtor(before);
                crt::streambuf_dtor(after);
                REBOUND.with(|cell| cell.set(ptr::null_mut()));
                assert_eq!((object[0], object[size_of::<BasicIos>() + 1]), (0xce, 0xce));
            }
        }
    }

    #[test]
    fn final_initializer_release_flushes_outputs_in_abi_order() {
        for (wide, order) in [(false, [2, 3, 1]), (true, [1, 2, 3])] {
            let count = AtomicI32::new(-1);
            acquire_streams(&count);
            acquire_streams(&count);
            let mut slots = Vec::new();
            release_streams(&count, wide, |slot| slots.push(slot));
            assert!(slots.is_empty());
            release_streams(&count, wide, |slot| slots.push(slot));
            assert_eq!(slots, order);
            assert_eq!(count.load(Ordering::SeqCst), 0);
        }
    }

    // A user facet can observe the destination during replacement of its
    // old locale. Emulate a borrowed _Locimp overriding _Decref only.
    unsafe extern "win64" fn observe_locale_release(
        object: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ios: *mut BasicIos = read_field(object as *const u8, 0x38);
        let words: *mut Word = read_field(ios, offset_of!(BasicIos, arr));
        EVENTS.with(|list| {
            list.borrow_mut().push((
                crt::ios_base_flags(ios),
                precision(ios) as i32,
                words.is_null() as i32,
            ))
        });
        0
    }

    #[test]
    fn copyfmt_releases_old_locale_after_erase_and_before_copying_format_fields() {
        unsafe {
            type Copy = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;
            let release = observe_locale_release as *const () as usize;
            crate::register_native_va(release as u64, release);
            for dll in DLLS {
                let copy: Copy =
                    transmute(lookup(dll, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z"));
                let mut a = [0xa5u8; BASE_SIZE + 2];
                let mut b = [0x5au8; BASE_SIZE + 2];
                let dst = a.as_mut_ptr().add(1).cast::<BasicIos>();
                let src = b.as_mut_ptr().add(1).cast::<BasicIos>();
                base_init(dst);
                base_init(src);
                set_flags(dst, OCT);
                set_flags(src, HEX);
                set_precision(dst, 17);
                set_precision(src, 31);
                iword(dst, 9).write_unaligned(-1);
                iword(src, 9).write_unaligned(45);

                let table = [0usize, 0, release];
                let mut imp = [0usize; 8];
                imp[0] = table.as_ptr() as usize;
                imp[1] = 1;
                imp[7] = dst as usize;
                let loc = stream_locale(dst);
                crt::locale::locale_dtor(loc);
                loc.write_unaligned([0, imp.as_mut_ptr() as usize]);
                EVENTS.with(|list| list.borrow_mut().clear());
                assert_eq!(copy(dst, dst), dst);
                assert!(EVENTS.with(|list| list.borrow().is_empty()));
                assert_eq!(copy(dst, src), dst);
                assert_eq!(EVENTS.with(|list| list.take()), [(OCT, 17, 1)]);
                assert_eq!((crt::ios_base_flags(dst), precision(dst)), (HEX, 31));
                assert_eq!(iword(dst, 9).read_unaligned(), 45);
                base_dtor(dst);
                base_dtor(src);
                assert_eq!((a[0], a[BASE_SIZE + 1]), (0xa5, 0xa5));
                assert_eq!((b[0], b[BASE_SIZE + 1]), (0x5a, 0x5a));
            }
        }
    }

    // The stack-owned test locale overrides _Decref to report the
    // reference count without invoking a heap deleting destructor.
    unsafe extern "win64" fn release_test_locale(
        imp: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let ptr = imp as *mut crt::Locimp;
        let at = offset_of!(crt::Locimp, refs);
        let refs: u32 = read_field(ptr, at);
        write_field(ptr, at, refs.saturating_sub(1));
        0
    }

    unsafe extern "win64" fn reentrant_narrow(
        facet: u64,
        ch: u64,
        fallback: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let facet = facet as *mut u8;
        let stream: *mut BasicIos = read_field(facet, 16);
        let home: *const [usize; 2] = read_field(facet, 24);
        let imp = stream_locale(stream).read_unaligned()[1] as *const crt::Locimp;
        let at = offset_of!(crt::Locimp, refs);
        let before: u32 = read_field(imp, at);
        let mut previous = [0usize; 2];
        base_imbue(stream, &mut previous, home);
        crt::locale::locale_dtor(&mut previous);
        let after: u32 = read_field(imp, at);
        // Record observation without asserting inside a guest callback.
        if ch == 0xfd && fallback == 0xab && before == 2 && after == 1 {
            0x47
        } else {
            0
        }
    }

    #[test]
    fn reentrant_narrow_keeps_the_selected_facet_alive_until_the_call_returns() {
        type Narrow = unsafe extern "win64" fn(*const BasicIos, u8, u8) -> u8;
        unsafe {
            let release = release_test_locale as *const () as usize;
            let convert = reentrant_narrow as *const () as usize;
            for addr in [release, convert] {
                crate::register_native_va(addr as u64, addr);
            }
            let id = crt::locale::id_value(crt::ID_CTYPE_D.0.get().cast());
            let imp_table = [
                Ptr(ptr::null()),
                Ptr(ptr::null()),
                Ptr(release as *const ()),
            ];
            let mut facet_table = [Ptr(ptr::null()); 11];
            facet_table[10] = Ptr(convert as *const ());
            for dll in DLLS {
                let narrow: Narrow = transmute(lookup(
                    dll,
                    "?narrow@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADDD@Z",
                ));
                let mut memory = [0xabu8; size_of::<BasicIos>() + 2];
                let stream = memory.as_mut_ptr().add(1).cast::<BasicIos>();
                base_init(stream);
                let loc = stream_locale(stream);
                let mut home = loc.read_unaligned();
                let mut facet = [
                    facet_table.as_ptr() as usize,
                    1,
                    stream as usize,
                    ptr::addr_of!(home) as usize,
                    0,
                    0,
                ];
                let mut facets = vec![ptr::null_mut(); id + 1];
                facets[id] = facet.as_mut_ptr().cast();
                let mut imp: crt::Locimp = std::mem::zeroed();
                imp.vtable = imp_table.as_ptr();
                imp.refs.store(1, Ordering::Relaxed);
                imp.facetvec = facets.as_mut_ptr();
                imp.facetcount = facets.len();
                loc.write_unaligned([0, ptr::addr_of_mut!(imp) as usize]);
                assert_eq!(narrow(stream, 0xfd, 0xab), 0x47);
                assert_eq!(imp.refs.load(Ordering::Relaxed), 0);
                assert_eq!(loc.read_unaligned(), home);
                crt::locale::locale_dtor(&mut home);
                base_dtor(stream);
                assert_eq!((memory[0], memory[size_of::<BasicIos>() + 1]), (0xab, 0xab));
            }
        }
    }

    #[test]
    fn failure_deleting_destructors_validate_the_complete_object_stride() {
        type Delete = unsafe extern "win64" fn(*mut StdSystemError, u32) -> *mut StdSystemError;
        unsafe {
            let size = size_of::<StdSystemError>();
            assert_eq!(size, 40);
            for slots in [&FAILURE_TABLE.slots, &SYSTEM_BASE_TABLE.slots] {
                let delete: Delete = transmute(slots[0].0);
                assert!(delete(ptr::null_mut(), 3).is_null());
                // Nondeleting calls must release the message while leaving
                // the exception's trailing error_code and caller storage.
                let mut local = [0xadu8; 42];
                let item = local.as_mut_ptr().add(1).cast::<StdSystemError>();
                item.write_unaligned(failure_object(EOF));
                item.cast::<*const Ptr>().write_unaligned(slots.as_ptr());
                assert_eq!(delete(item, 0), item);
                let message: *const c_char = read_field(item, offset_of!(StdException, data));
                assert!(message.is_null());
                let code: StdErrorCode = read_field(item, offset_of!(StdSystemError, code));
                assert_eq!((code.val, code.cat), (1, CATEGORY.as_ptr().cast()));
                assert_eq!((local[0], local[41]), (0xad, 0xad));

                let scalar = heap::malloc(size).cast::<StdSystemError>();
                assert!(!scalar.is_null());
                scalar.write_unaligned(failure_object(FAIL));
                scalar.cast::<*const Ptr>().write_unaligned(slots.as_ptr());
                assert_eq!(delete(scalar, 1), scalar);

                let cookie = heap::malloc(size_of::<usize>() + 2 * size).cast::<usize>();
                assert!(!cookie.is_null());
                let elements = cookie.add(1).cast::<StdSystemError>();
                for (i, mask) in [EOF, BAD].into_iter().enumerate() {
                    let obj = elements.add(i);
                    obj.write_unaligned(failure_object(mask));
                    obj.cast::<*const Ptr>().write_unaligned(slots.as_ptr());
                }
                // Three 24-byte bases would fit here. Three complete
                // objects must be rejected before touching either element.
                cookie.write_unaligned(3);
                assert!(delete(elements, 2).is_null());
                assert_eq!(
                    CStr::from_ptr(crt::exception_what(elements.cast())),
                    c"eofbit is set"
                );
                assert_eq!(
                    CStr::from_ptr(crt::exception_what(elements.add(1).cast())),
                    c"badbit is set"
                );
                cookie.write_unaligned(2);
                assert_eq!(delete(elements, 3), elements);
            }
        }
    }
}
