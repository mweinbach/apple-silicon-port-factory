// Adapted from Wine 12.0-rc2 dlls/msvcp60/{ios.c,msvcp.h},
// dlls/msvcp90/{ios.c,msvcp90.h,exception.c,misc.c}
// and the msvcp60, 80, 90, 100, 110 and 120 Win64 export specifications.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Earlier MSVC stream state. VC6 embeds a locale and puts _Stdstr last.
//! VC8 through VC12 store a pointer to a one-word locale. VC14 uses two words.

pub(in crate::misc) mod failure;
pub(in crate::misc) use failure::iostream_category100;

use super::super as crt;
use super::{
    ensure_vtables_registered, field_ptr, heap, read_field, write_field, BasicIos, BasicIosW,
    BasicStreambufW, Callback, Table, Word, BAD, BASE_NAME, BASE_SIZE, DEC, EOF, FAIL, FMT_MASK,
    HEX, IOSB_NAME, OCT, STATE_MASK,
};
use crate::Ptr;
use crt::locale::legacy::{self as loc, Old};
use crt::locale::Kind;
use crt::BasicStreambuf as Buf;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};

#[repr(C)]
struct Base60 {
    vtable: *const Ptr,
    state: i32,
    except: i32,
    flags: i32,
    precision: i64,
    width: i64,
    words: *mut Word,
    callbacks: *mut Callback,
    locale: usize,
    stdstr: usize,
}

const _: () = {
    assert!(size_of::<Base60>() == BASE_SIZE);
    assert!(offset_of!(Base60, state) == 8);
    assert!(offset_of!(Base60, except) == 12);
    assert!(offset_of!(Base60, flags) == 16);
    assert!(offset_of!(Base60, precision) == 24);
    assert!(offset_of!(Base60, width) == 32);
    assert!(offset_of!(Base60, words) == 40);
    assert!(offset_of!(Base60, callbacks) == 48);
    assert!(offset_of!(Base60, locale) == 56);
    assert!(offset_of!(Base60, stdstr) == 64);
};

// Between the vftable and the character-specific tail, the VC6 fields
// precede their later counterparts by exactly one pointer.
pub(super) const fn field(version: u32, offset: usize) -> usize {
    if version == 60 {
        if offset == offset_of!(BasicIos, stdstr) {
            offset_of!(Base60, stdstr)
        } else {
            offset - size_of::<usize>()
        }
    } else {
        offset
    }
}

pub(in crate::misc) unsafe fn rdstate(version: u32, this: *const BasicIos) -> i32 {
    if this.is_null() {
        return BAD;
    }
    read_field(this, field(version, offset_of!(BasicIos, mystate)))
}

pub(in crate::misc) unsafe fn fail(version: u32, this: *const BasicIos) -> u8 {
    (rdstate(version, this) & (FAIL | BAD) != 0) as u8
}

pub(in crate::misc) unsafe fn exceptions(version: u32, this: *const BasicIos) -> i32 {
    if this.is_null() {
        return 0;
    }
    read_field(this, field(version, offset_of!(BasicIos, except)))
}

pub(in crate::misc) unsafe fn flags(version: u32, this: *const BasicIos) -> i32 {
    if this.is_null() {
        return 0;
    }
    read_field(this, field(version, offset_of!(BasicIos, fmtfl)))
}

pub(in crate::misc) unsafe fn width(version: u32, this: *const BasicIos) -> i64 {
    if this.is_null() {
        return 0;
    }
    read_field(this, field(version, offset_of!(BasicIos, wide)))
}

pub(in crate::misc) unsafe fn precision(version: u32, this: *const BasicIos) -> i64 {
    if this.is_null() {
        return 0;
    }
    read_field(this, field(version, offset_of!(BasicIos, prec)))
}

pub(in crate::misc) unsafe fn set_width(version: u32, this: *mut BasicIos, value: i64) -> i64 {
    let old = width(version, this);
    if !this.is_null() {
        write_field(this, field(version, offset_of!(BasicIos, wide)), value);
    }
    old
}

pub(in crate::misc) unsafe fn fillch(_version: u32, this: *const BasicIos, kind: Kind) -> u16 {
    if kind == Kind::Char {
        u16::from(crt::ios_fill_get(this))
    } else {
        crt::ios_w_fill_get(this.cast())
    }
}

pub(in crate::misc) unsafe fn buffer(_version: u32, this: *const BasicIos) -> *mut c_void {
    crt::ios_rdbuf_get(this).cast()
}

pub(in crate::misc) unsafe fn raw_locale(version: u32, this: *const BasicIos) -> *const usize {
    if this.is_null() {
        ptr::null()
    } else if version == 60 {
        this.cast::<u8>().add(offset_of!(Base60, locale)).cast()
    } else {
        read_field(this, offset_of!(BasicIos, ploc))
    }
}

// These VC11 virtuals exist only to force construction displacement
// thunks. All twelve exported specializations have an empty body.
pub(in crate::misc) unsafe extern "win64" fn add_vtordisp1(_this: *mut BasicIos) {}

pub(in crate::misc) unsafe extern "win64" fn add_vtordisp2(_this: *mut BasicIos) {}

pub(in crate::misc) struct Tables<const N: usize> {
    pub(in crate::misc) base: Table<1, 2>,
    pub(in crate::misc) char: Table<N, 3>,
    pub(in crate::misc) wide: Table<N, 3>,
    pub(in crate::misc) short: Table<N, 3>,
}

impl<const N: usize> Tables<N> {
    const fn new<const V: u32>(storage: *const Self, slots: [Ptr; N]) -> Self {
        assert!((V == 110 && N == 3) || (V != 110 && N == 1));
        let start = storage.cast::<u8>();
        Self {
            base: Table::new(
                start.wrapping_add(offset_of!(Self, base)).cast(),
                [BASE_NAME, IOSB_NAME],
                [Ptr(delete_base::<V> as *const ())],
            ),
            char: Table::new(
                start.wrapping_add(offset_of!(Self, char)).cast(),
                [
                    b".?AV?$basic_ios@DU?$char_traits@D@std@@@std@@",
                    BASE_NAME,
                    IOSB_NAME,
                ],
                slots,
            ),
            wide: Table::new(
                start.wrapping_add(offset_of!(Self, wide)).cast(),
                [
                    b".?AV?$basic_ios@_WU?$char_traits@_W@std@@@std@@",
                    BASE_NAME,
                    IOSB_NAME,
                ],
                slots,
            ),
            short: Table::new(
                start.wrapping_add(offset_of!(Self, short)).cast(),
                [
                    b".?AV?$basic_ios@GU?$char_traits@G@std@@@std@@",
                    BASE_NAME,
                    IOSB_NAME,
                ],
                slots,
            ),
        }
    }

    fn table(&self, kind: Option<Kind>) -> *const Ptr {
        match kind {
            None => self.base.slots.as_ptr(),
            Some(Kind::Char) => self.char.slots.as_ptr(),
            Some(Kind::Wide) => self.wide.slots.as_ptr(),
            Some(Kind::Short) => self.short.slots.as_ptr(),
        }
    }

    fn register(&self) {
        crt::rtti::register_slots(&self.base.slots);
        crt::rtti::register_slots(&self.char.slots);
        crt::rtti::register_slots(&self.wide.slots);
        crt::rtti::register_slots(&self.short.slots);
    }
}

pub(in crate::misc) static V60: Tables<1> =
    Tables::new::<60>(&raw const V60, [Ptr(delete_ios::<60> as *const ())]);
pub(in crate::misc) static V80: Tables<1> =
    Tables::new::<80>(&raw const V80, [Ptr(delete_ios::<80> as *const ())]);
pub(in crate::misc) static V90: Tables<1> =
    Tables::new::<90>(&raw const V90, [Ptr(delete_ios::<90> as *const ())]);
pub(in crate::misc) static V100: Tables<1> =
    Tables::new::<100>(&raw const V100, [Ptr(delete_ios::<100> as *const ())]);
pub(in crate::misc) static V110: Tables<3> = Tables::new::<110>(
    &raw const V110,
    [
        Ptr(delete_ios::<110> as *const ()),
        Ptr(add_vtordisp1 as *const ()),
        Ptr(add_vtordisp2 as *const ()),
    ],
);
pub(in crate::misc) static V120: Tables<1> =
    Tables::new::<120>(&raw const V120, [Ptr(delete_ios::<120> as *const ())]);

fn table(version: u32, kind: Option<Kind>) -> *const Ptr {
    match version {
        60 => V60.table(kind),
        80 => V80.table(kind),
        90 => V90.table(kind),
        100 => V100.table(kind),
        110 => V110.table(kind),
        120 => V120.table(kind),
        _ => unreachable!("invalid legacy stream ABI"),
    }
}

unsafe extern "win64" fn delete_base<const V: u32>(
    this: *mut BasicIos,
    flags: u32,
) -> *mut BasicIos {
    super::deleting_dtor(this.cast::<[u8; BASE_SIZE]>(), flags, |obj| {
        base_dtor(V, obj.cast())
    })
    .cast()
}

unsafe extern "win64" fn delete_ios<const V: u32>(
    this: *mut BasicIos,
    flags: u32,
) -> *mut BasicIos {
    super::deleting_dtor(this, flags, |obj| base_dtor(V, obj))
}

pub(in crate::misc) unsafe fn base_ctor(version: u32, this: *mut BasicIos) -> *mut BasicIos {
    if !this.is_null() {
        ensure_vtables_registered();
        write_field(this, 0, table(version, None));
        empty_storage(version, this);
    }
    this
}

unsafe fn empty_storage(version: u32, this: *mut BasicIos) {
    write_field(this, field(version, offset_of!(BasicIos, stdstr)), 0usize);
    write_field(
        this,
        field(version, offset_of!(BasicIos, arr)),
        ptr::null_mut::<Word>(),
    );
    write_field(
        this,
        field(version, offset_of!(BasicIos, calls)),
        ptr::null_mut::<Callback>(),
    );
    write_field(this, field(version, offset_of!(BasicIos, ploc)), 0usize);
}

pub(in crate::misc) unsafe fn basic_ctor(
    version: u32,
    this: *mut BasicIos,
    kind: Kind,
) -> *mut BasicIos {
    if !this.is_null() {
        ensure_vtables_registered();
        write_field(this, 0, table(version, Some(kind)));
        empty_storage(version, this);
        // A derived move swaps with these default values before init.
        write_field(this, field(version, offset_of!(BasicIos, mystate)), 0i32);
        write_field(this, field(version, offset_of!(BasicIos, except)), 0i32);
        write_field(this, field(version, offset_of!(BasicIos, fmtfl)), 0i32);
        write_field(this, field(version, offset_of!(BasicIos, prec)), 0i64);
        write_field(this, field(version, offset_of!(BasicIos, wide)), 0i64);
        write_field(this, offset_of!(BasicIos, mystrbuf), ptr::null_mut::<Buf>());
        write_field(
            this,
            offset_of!(BasicIos, tiestr),
            ptr::null_mut::<c_void>(),
        );
        if kind == Kind::Char {
            write_field(this, offset_of!(BasicIos, fillch), 0u8);
        } else {
            write_field(this, offset_of!(BasicIos, fillch), 0u16);
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32>(
    this: *mut BasicIos,
) -> *mut BasicIos {
    base_ctor(V, this)
}

// VC6 through VC10 expose a memberwise ios_base copy constructor. It
// shares the existing extension lists and (starting with VC8) the pointer
// to the locale object. Unlike copyfmt this does not send a copyfmt event.
// Keep the guest-visible pointers intact, including any tail left shared
// after a new word or callback is prepended to just one copy.
type ExtraOwners = std::sync::Mutex<std::collections::BTreeMap<usize, usize>>;
static EXTRA_OWNERS: std::sync::OnceLock<ExtraOwners> = std::sync::OnceLock::new();

fn share<T>(p: *const T) {
    if !p.is_null() {
        let mut owners = crate::thread::defer_lock(EXTRA_OWNERS.get_or_init(Default::default));
        *owners.entry(p as usize).or_default() += 1;
    }
}

// Detach one link. If another link remains, its owner will eventually
// release this node and its tail. Never invoke a callback under this lock.
pub(super) fn still_shared<T>(p: *const T) -> bool {
    let Some(map) = EXTRA_OWNERS.get() else {
        return false;
    };
    let mut owners = crate::thread::defer_lock(map);
    let Some(extra) = owners.get_mut(&(p as usize)) else {
        return false;
    };
    *extra -= 1;
    if *extra == 0 {
        owners.remove(&(p as usize));
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn base_copy_ctor<const V: u32>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    if this.is_null() || rhs.is_null() {
        return ptr::null_mut();
    }
    if ptr::eq(this, rhs) {
        return this;
    }
    ensure_vtables_registered();
    let words = field(V, offset_of!(BasicIos, arr));
    let callbacks = field(V, offset_of!(BasicIos, calls));
    let first_word: *mut Word = read_field(rhs, words);
    let first_callback: *mut Callback = read_field(rhs, callbacks);
    share(first_word);
    share(first_callback);
    write_field(this, 0, table(V, None));
    write_field(this, words, first_word);
    write_field(this, callbacks, first_callback);
    let index = field(V, offset_of!(BasicIos, stdstr));
    write_field(this, index, read_field::<_, usize>(rhs, index));
    write_field(
        this,
        field(V, offset_of!(BasicIos, mystate)),
        rdstate(V, rhs),
    );
    write_field(
        this,
        field(V, offset_of!(BasicIos, except)),
        exceptions(V, rhs),
    );
    write_field(this, field(V, offset_of!(BasicIos, fmtfl)), flags(V, rhs));
    write_field(
        this,
        field(V, offset_of!(BasicIos, prec)),
        precision(V, rhs),
    );
    write_field(this, field(V, offset_of!(BasicIos, wide)), width(V, rhs));
    let loc = raw_locale(V, rhs);
    if V == 60 {
        // VC6 embeds a real locale by value, so retain its implementation.
        copy_locale(V, raw_locale(V, this).cast_mut(), loc);
    } else {
        share(loc);
        write_field(this, offset_of!(BasicIos, ploc), loc);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor<const V: u32>(
    this: *mut BasicIos,
) -> *mut BasicIos {
    basic_ctor(V, this, Kind::Char)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor<const V: u32, const SHORT: bool>(
    this: *mut BasicIosW,
) -> *mut BasicIosW {
    basic_ctor(V, this.cast(), if SHORT { Kind::Short } else { Kind::Wide }).cast()
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(this: *mut BasicIos) {
    base_dtor(V, this)
}

// These fields never move, including on VC6.
pub(in crate::misc) const CHAR_FILL: unsafe extern "win64" fn(*const BasicIos) -> u8 =
    crt::ios_fill_get;
pub(in crate::misc) const SET_CHAR_FILL: unsafe extern "win64" fn(*mut BasicIos, u8) -> u8 =
    crt::ios_fill_set;
pub(in crate::misc) const WIDE_FILL: unsafe extern "win64" fn(*const BasicIosW) -> u16 =
    crt::ios_w_fill_get;
pub(in crate::misc) const SET_WIDE_FILL: unsafe extern "win64" fn(*mut BasicIosW, u16) -> u16 =
    crt::ios_w_fill_set;
pub(in crate::misc) const TIE: unsafe extern "win64" fn(*const BasicIos) -> *mut c_void =
    crt::ios_tie_get;
pub(in crate::misc) const RDBUF: unsafe extern "win64" fn(*const BasicIos) -> *mut Buf =
    crt::ios_rdbuf_get;

pub(in crate::misc) unsafe extern "win64" fn get_flags<const V: u32>(this: *const BasicIos) -> i32 {
    flags(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn set_flags<const V: u32>(
    this: *mut BasicIos,
    value: i32,
) -> i32 {
    let old = flags(V, this);
    if !this.is_null() {
        write_field(
            this,
            field(V, offset_of!(BasicIos, fmtfl)),
            value & FMT_MASK,
        );
    }
    old
}

pub(in crate::misc) unsafe extern "win64" fn setf<const V: u32>(
    this: *mut BasicIos,
    value: i32,
) -> i32 {
    set_flags::<V>(this, flags(V, this) | value)
}

pub(in crate::misc) unsafe extern "win64" fn setf_mask<const V: u32>(
    this: *mut BasicIos,
    value: i32,
    mask: i32,
) -> i32 {
    set_flags::<V>(this, (flags(V, this) & !mask) | (value & mask))
}

pub(in crate::misc) unsafe extern "win64" fn unsetf<const V: u32>(this: *mut BasicIos, mask: i32) {
    setf_mask::<V>(this, 0, mask);
}

pub(in crate::misc) unsafe extern "win64" fn get_width<const V: u32>(this: *const BasicIos) -> i64 {
    width(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn change_width<const V: u32>(
    this: *mut BasicIos,
    value: i64,
) -> i64 {
    set_width(V, this, value)
}

pub(in crate::misc) unsafe extern "win64" fn get_precision<const V: u32>(
    this: *const BasicIos,
) -> i64 {
    precision(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn set_precision<const V: u32>(
    this: *mut BasicIos,
    value: i64,
) -> i64 {
    let old = precision(V, this);
    if !this.is_null() {
        write_field(this, field(V, offset_of!(BasicIos, prec)), value);
    }
    old
}

// VC6's member takes an int even though its streamsize result is 64-bit.
pub(in crate::misc) unsafe extern "win64" fn set_precision60(
    this: *mut BasicIos,
    value: i32,
) -> i64 {
    set_precision::<60>(this, i64::from(value))
}

pub(in crate::misc) unsafe extern "win64" fn get_state<const V: u32>(this: *const BasicIos) -> i32 {
    rdstate(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn get_exceptions<const V: u32>(
    this: *const BasicIos,
) -> i32 {
    exceptions(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn good<const V: u32>(this: *const BasicIos) -> u8 {
    (rdstate(V, this) == 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn bad<const V: u32>(this: *const BasicIos) -> u8 {
    (rdstate(V, this) & BAD != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn eof<const V: u32>(this: *const BasicIos) -> u8 {
    (rdstate(V, this) & EOF != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn failed<const V: u32>(this: *const BasicIos) -> u8 {
    fail(V, this)
}

pub(in crate::misc) unsafe extern "win64" fn pointer_conversion<const V: u32>(
    this: *const BasicIos,
) -> *const BasicIos {
    if fail(V, this) == 0 {
        this
    } else {
        ptr::null()
    }
}

pub(in crate::misc) const BOOL_CONVERSION: unsafe extern "win64" fn(*const BasicIos) -> u8 =
    crt::ios_base_bool;

unsafe fn clear(version: u32, this: *mut BasicIos, state: i32, reraise: u8) {
    if this.is_null() {
        return;
    }
    let state = state & STATE_MASK;
    write_field(this, field(version, offset_of!(BasicIos, mystate)), state);
    let masked = state & exceptions(version, this);
    if masked != 0 {
        if reraise != 0 {
            super::vcruntime140::_CxxThrowException(ptr::null_mut(), ptr::null());
        } else {
            failure::raise(version, masked);
        }
    }
}

pub(in crate::misc) unsafe fn basic_clear_reraise(
    version: u32,
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    let extra = if crt::ios_rdbuf_get(this).is_null() {
        BAD
    } else {
        0
    };
    clear(version, this, state | extra, reraise);
}

pub(in crate::misc) unsafe fn basic_setstate_reraise(
    version: u32,
    this: *mut BasicIos,
    state: i32,
    reraise: u8,
) {
    if state != 0 {
        basic_clear_reraise(version, this, rdstate(version, this) | state, reraise);
    }
}

pub(in crate::misc) unsafe extern "win64" fn set_exceptions<const V: u32>(
    this: *mut BasicIos,
    value: i32,
) {
    if !this.is_null() {
        write_field(
            this,
            field(V, offset_of!(BasicIos, except)),
            value & STATE_MASK,
        );
        clear(V, this, rdstate(V, this), 0);
    }
}

pub(in crate::misc) unsafe extern "win64" fn base_clear<const V: u32>(
    this: *mut BasicIos,
    state: i32,
) {
    clear(V, this, state, 0);
}

pub(in crate::misc) unsafe extern "win64" fn base_clear_rethrow<const V: u32>(
    this: *mut BasicIos,
    state: i32,
    rer: u8,
) {
    clear(V, this, state, rer);
}

pub(in crate::misc) unsafe extern "win64" fn base_setstate<const V: u32>(
    this: *mut BasicIos,
    state: i32,
) {
    base_setstate_rethrow::<V>(this, state, 0);
}

pub(in crate::misc) unsafe extern "win64" fn base_setstate_rethrow<const V: u32>(
    this: *mut BasicIos,
    state: i32,
    rer: u8,
) {
    if state != 0 {
        clear(V, this, rdstate(V, this) | state, rer);
    }
}

pub(in crate::misc) unsafe extern "win64" fn basic_clear<const V: u32>(
    this: *mut BasicIos,
    state: u32,
) {
    basic_clear_reraise(V, this, state as i32, 0);
}

pub(in crate::misc) unsafe extern "win64" fn basic_clear_rethrow<const V: u32>(
    this: *mut BasicIos,
    state: i32,
    rer: u8,
) {
    basic_clear_reraise(V, this, state, rer);
}

pub(in crate::misc) unsafe extern "win64" fn basic_setstate<const V: u32>(
    this: *mut BasicIos,
    state: u32,
) {
    basic_setstate_reraise(V, this, state as i32, 0);
}

pub(in crate::misc) unsafe extern "win64" fn basic_setstate_rethrow<const V: u32>(
    this: *mut BasicIos,
    state: i32,
    rer: u8,
) {
    basic_setstate_reraise(V, this, state, rer);
}

// The two-argument VC6 overloads are short, as indicated by the Win64
// F decoration. The explicit rethrow overloads above still take int.
pub(in crate::misc) unsafe extern "win64" fn set_exceptions60(this: *mut BasicIos, state: i16) {
    set_exceptions::<60>(this, i32::from(state));
}

pub(in crate::misc) unsafe extern "win64" fn base_clear60(this: *mut BasicIos, state: i16) {
    clear(60, this, i32::from(state), 0);
}

pub(in crate::misc) unsafe extern "win64" fn base_setstate60(this: *mut BasicIos, state: i16) {
    base_setstate::<60>(this, i32::from(state));
}

pub(in crate::misc) unsafe extern "win64" fn basic_clear60(this: *mut BasicIos, state: i16) {
    basic_clear_reraise(60, this, i32::from(state), 0);
}

pub(in crate::misc) unsafe extern "win64" fn basic_setstate60(this: *mut BasicIos, state: i16) {
    basic_setstate_reraise(60, this, i32::from(state), 0);
}

pub(in crate::misc) unsafe extern "win64" fn set_rdbuf<const V: u32>(
    this: *mut BasicIos,
    buf: *mut Buf,
) -> *mut Buf {
    let old = crt::ios_rdbuf_get(this);
    super::replace_buffer(this, buf.cast());
    basic_clear_reraise(V, this, 0, 0);
    old
}

// The node layouts are stable across these releases. Only the addresses
// of the list heads move, so use the same traversal and callbacks as VC14.
pub(in crate::misc) unsafe extern "win64" fn find_word60(
    this: *mut BasicIos,
    index: i32,
) -> *mut Word {
    super::find_word_at(this, index, 60)
}

pub(in crate::misc) unsafe extern "win64" fn iword60(this: *mut BasicIos, index: i32) -> *mut i32 {
    let node = find_word60(this, index);
    if node.is_null() {
        ptr::null_mut()
    } else {
        field_ptr(node, offset_of!(Word, integer))
    }
}

pub(in crate::misc) unsafe extern "win64" fn pword60(
    this: *mut BasicIos,
    index: i32,
) -> *mut *mut c_void {
    let node = find_word60(this, index);
    if node.is_null() {
        ptr::null_mut()
    } else {
        field_ptr(node, offset_of!(Word, pointer))
    }
}

pub(in crate::misc) unsafe extern "win64" fn register_callback60(
    this: *mut BasicIos,
    handler: usize,
    index: i32,
) {
    super::register_callback_at(this, handler, index, 60);
}

pub(in crate::misc) unsafe extern "win64" fn call_callbacks60(this: *mut BasicIos, event: i32) {
    super::call_callbacks_at(this, event, offset_of!(Base60, callbacks));
}

pub(in crate::misc) unsafe extern "win64" fn tidy60(this: *mut BasicIos) {
    super::tidy_at(
        this,
        offset_of!(Base60, words),
        offset_of!(Base60, callbacks),
    );
}

fn old(version: u32) -> Old {
    match version {
        60 => Old::V60,
        80 => Old::V80,
        90 => Old::V90,
        100 => Old::V100,
        _ => unreachable!("expected a pre-VC11 locale"),
    }
}

unsafe fn init_locale(version: u32, dst: *mut usize) {
    if version <= 100 {
        old(version).locale_ctor(dst);
    } else {
        loc::locale_ctor_for(version, dst);
    }
}

pub(in crate::misc) unsafe fn copy_locale(version: u32, dst: *mut usize, src: *const usize) {
    if src.is_null() {
        init_locale(version, dst);
    } else if version <= 100 {
        old(version).locale_copy_ctor(dst, src);
    } else {
        loc::locale_copy_ctor(dst, src);
    }
}

pub(in crate::misc) unsafe fn release_locale(version: u32, dst: *mut usize) {
    if version <= 100 {
        old(version).locale_dtor(dst);
    } else {
        loc::locale_dtor(dst);
    }
}

// VC6 bad_alloc has its own exception hierarchy and virtual layout.
pub(super) unsafe fn allocation_failure(version: u32) -> ! {
    if version <= 100 {
        crt::legacy::exceptions::throw_bad_alloc(version);
    }
    crate::ucrt::cxx::throw_bad_alloc()
}

unsafe fn allocate_locale(version: u32, this: *mut BasicIos) -> *mut usize {
    if version == 60 {
        return raw_locale(version, this).cast_mut();
    }
    let loc = heap::calloc(1, size_of::<usize>()).cast::<usize>();
    write_field(this, offset_of!(BasicIos, ploc), loc);
    if loc.is_null() {
        allocation_failure(version);
    }
    loc
}

unsafe fn assign_locale(version: u32, this: *mut BasicIos, src: *const usize) -> bool {
    let current = raw_locale(version, this).cast_mut();
    if current.is_null() {
        if src.is_null() {
            return true;
        }
        let dst = allocate_locale(version, this);
        if dst.is_null() {
            return false;
        }
        copy_locale(version, dst, src);
    } else {
        let mut default = 0usize;
        let supplied = if src.is_null() {
            init_locale(version, &mut default);
            &raw const default
        } else {
            src
        };
        if version <= 100 {
            old(version).locale_assign(current, supplied);
        } else {
            loc::locale_assign(current, supplied);
        }
        if src.is_null() {
            release_locale(version, &mut default);
        }
    }
    true
}

unsafe fn init(version: u32, this: *mut BasicIos) {
    if this.is_null() {
        return;
    }
    write_field(this, field(version, offset_of!(BasicIos, stdstr)), 0usize);
    write_field(this, field(version, offset_of!(BasicIos, mystate)), 0i32);
    write_field(this, field(version, offset_of!(BasicIos, except)), 0i32);
    write_field(this, field(version, offset_of!(BasicIos, fmtfl)), DEC | 1);
    write_field(this, field(version, offset_of!(BasicIos, prec)), 6i64);
    write_field(this, field(version, offset_of!(BasicIos, wide)), 0i64);
    write_field(
        this,
        field(version, offset_of!(BasicIos, arr)),
        ptr::null_mut::<Word>(),
    );
    write_field(
        this,
        field(version, offset_of!(BasicIos, calls)),
        ptr::null_mut::<Callback>(),
    );
    let dst = allocate_locale(version, this);
    if !dst.is_null() {
        init_locale(version, dst);
    }
}

pub(in crate::misc) unsafe extern "win64" fn base_init<const V: u32>(this: *mut BasicIos) {
    init(V, this);
}

pub(in crate::misc) unsafe fn base_dtor(version: u32, this: *mut BasicIos) {
    if this.is_null()
        || standard(version).still_open(this, field(version, offset_of!(BasicIos, stdstr)))
    {
        return;
    }
    super::tidy_at(
        this,
        field(version, offset_of!(BasicIos, arr)),
        field(version, offset_of!(BasicIos, calls)),
    );
    let locale = raw_locale(version, this).cast_mut();
    if !locale.is_null() {
        if version == 60 {
            release_locale(version, locale);
        } else {
            write_field(this, offset_of!(BasicIos, ploc), ptr::null_mut::<usize>());
            if !still_shared(locale) {
                release_locale(version, locale);
                heap::free(locale.cast());
            }
        }
    }
}

unsafe fn init_buffer(version: u32, this: *mut BasicIos, buf: *mut Buf, std: u8, wide: bool) {
    if this.is_null() {
        return;
    }
    init(version, this);
    super::replace_buffer(this, buf.cast());
    write_field(
        this,
        offset_of!(BasicIos, tiestr),
        ptr::null_mut::<c_void>(),
    );
    if wide {
        write_field(this, offset_of!(BasicIos, fillch), u16::from(b' '));
    } else {
        write_field(this, offset_of!(BasicIos, fillch), b' ');
    }
    basic_clear_reraise(version, this, 0, 0);
    if std != 0 {
        register_standard(version, this);
    }
}

pub(in crate::misc) unsafe fn char_init(version: u32, this: *mut BasicIos, buf: *mut Buf, std: u8) {
    init_buffer(version, this, buf, std, false);
}

pub(in crate::misc) unsafe fn wide_init(
    version: u32,
    this: *mut BasicIosW,
    buf: *mut BasicStreambufW,
    std: u8,
) {
    init_buffer(version, this.cast(), buf.cast(), std, true);
}

pub(in crate::misc) unsafe extern "win64" fn init_char<const V: u32>(
    this: *mut BasicIos,
    buf: *mut Buf,
    std: u8,
) {
    char_init(V, this, buf, std);
}

pub(in crate::misc) unsafe extern "win64" fn init_wide<const V: u32>(
    this: *mut BasicIosW,
    buf: *mut BasicStreambufW,
    std: u8,
) {
    wide_init(V, this, buf, std);
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_buf<const V: u32>(
    this: *mut BasicIos,
    buf: *mut Buf,
) -> *mut BasicIos {
    char_ctor::<V>(this);
    char_init(V, this, buf, 0);
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_buf<const V: u32, const SHORT: bool>(
    this: *mut BasicIosW,
    buf: *mut BasicStreambufW,
) -> *mut BasicIosW {
    wide_ctor::<V, SHORT>(this);
    wide_init(V, this, buf, 0);
    this
}

pub(in crate::misc) unsafe extern "win64" fn getloc<const V: u32>(
    this: *const BasicIos,
    out: *mut usize,
) -> *mut usize {
    if this.is_null() || out.is_null() {
        return ptr::null_mut();
    }
    copy_locale(V, out, raw_locale(V, this));
    out
}

pub(in crate::misc) unsafe extern "win64" fn imbue<const V: u32>(
    this: *mut BasicIos,
    out: *mut usize,
    locale: *const usize,
) -> *mut usize {
    if this.is_null() || out.is_null() || locale.is_null() {
        return ptr::null_mut();
    }
    getloc::<V>(this, out);
    if !assign_locale(V, this, locale) {
        release_locale(V, out);
        return ptr::null_mut();
    }
    super::call_callbacks_at(this, super::IMBUE, field(V, offset_of!(BasicIos, calls)));
    out
}

pub(in crate::misc) unsafe extern "win64" fn basic_imbue<const V: u32>(
    this: *mut BasicIos,
    out: *mut usize,
    locale: *const usize,
) -> *mut usize {
    if this.is_null() || out.is_null() || locale.is_null() {
        return ptr::null_mut();
    }
    let buf = crt::ios_rdbuf_get(this);
    if !buf.is_null() {
        let mut old = 0usize;
        if crt::streambuf::legacy::pubimbue(V, buf, &mut old, locale).is_null() {
            return ptr::null_mut();
        }
        release_locale(V, &mut old);
    }
    imbue::<V>(this, out, locale)
}

pub(in crate::misc) unsafe extern "win64" fn copyfmt<const V: u32>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    if this.is_null() || rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    let words = field(V, offset_of!(BasicIos, arr));
    let callbacks = field(V, offset_of!(BasicIos, calls));
    super::tidy_at(this, words, callbacks);
    if !super::copy_words_at(this, rhs, V) {
        return ptr::null_mut();
    }
    write_field(this, field(V, offset_of!(BasicIos, fmtfl)), flags(V, rhs));
    write_field(
        this,
        field(V, offset_of!(BasicIos, prec)),
        precision(V, rhs),
    );
    write_field(this, field(V, offset_of!(BasicIos, wide)), width(V, rhs));
    if !assign_locale(V, this, raw_locale(V, rhs)) {
        return ptr::null_mut();
    }
    super::copy_callbacks_at(this, rhs, V);
    super::call_callbacks_at(this, super::COPYFMT, callbacks);
    set_exceptions::<V>(this, exceptions(V, rhs));
    this
}

pub(in crate::misc) unsafe extern "win64" fn assign<const V: u32>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        write_field(
            this,
            field(V, offset_of!(BasicIos, mystate)),
            rdstate(V, rhs),
        );
    }
    copyfmt::<V>(this, rhs)
}

// VC6 basic_ios<D/G> implicitly exports copy construction and copy
// assignment because the template specialization is dllexport and does
// not declare them private. Copy construction delegates ios_base to
// base_copy_ctor::<60> (refcounting shared extension nodes and the
// embedded VC6 locale) and copies rdbuf, tie and fillch.
pub(in crate::misc) unsafe fn basic_copy60(
    this: *mut BasicIos,
    rhs: *const BasicIos,
    short: bool,
) -> *mut BasicIos {
    if this.is_null() || rhs.is_null() {
        return ptr::null_mut();
    }
    if ptr::eq(this, rhs) {
        return this;
    }
    if base_copy_ctor::<60>(this, rhs).is_null() {
        return ptr::null_mut();
    }
    let kind = if short { Kind::Short } else { Kind::Char };
    write_field(this, 0, table(60, Some(kind)));
    super::replace_buffer(this, crt::ios_rdbuf_get(rhs).cast());
    super::set_tie(this, crt::ios_tie_get(rhs));
    if short {
        crt::ios_w_fill_set(this.cast(), crt::ios_w_fill_get(rhs.cast()));
    } else {
        crt::ios_fill_set(this, crt::ios_fill_get(rhs));
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn basic_copy_ctor60<const SHORT: bool>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    basic_copy60(this, rhs, SHORT)
}

pub(in crate::misc) unsafe fn basic_assign_inner60(
    this: *mut BasicIos,
    rhs: *const BasicIos,
    short: bool,
) -> *mut BasicIos {
    if this.is_null() {
        return ptr::null_mut();
    }
    if rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    if assign::<60>(this, rhs).is_null() {
        return ptr::null_mut();
    }
    super::replace_buffer(this, crt::ios_rdbuf_get(rhs).cast());
    super::set_tie(this, crt::ios_tie_get(rhs));
    if short {
        crt::ios_w_fill_set(this.cast(), crt::ios_w_fill_get(rhs.cast()));
    } else {
        crt::ios_fill_set(this, crt::ios_fill_get(rhs));
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn basic_assign60<const SHORT: bool>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    basic_assign_inner60(this, rhs, SHORT)
}

pub(in crate::misc) unsafe extern "win64" fn basic_copyfmt<const V: u32, const WIDE: bool>(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    if !this.is_null() && !rhs.is_null() && !ptr::eq(this, rhs) {
        super::set_tie(this, crt::ios_tie_get(rhs));
        if WIDE {
            crt::ios_w_fill_set(this.cast(), crt::ios_w_fill_get(rhs.cast()));
        } else {
            crt::ios_fill_set(this, crt::ios_fill_get(rhs));
        }
    }
    copyfmt::<V>(this, rhs)
}

pub(in crate::misc) unsafe fn char_move(version: u32, this: *mut BasicIos, rhs: *mut BasicIos) {
    if !this.is_null() && !rhs.is_null() && this != rhs {
        debug_assert!(version >= 100);
        super::char_move(this, rhs);
    }
}

pub(in crate::misc) unsafe fn wide_move(version: u32, this: *mut BasicIosW, rhs: *mut BasicIosW) {
    if !this.is_null() && !rhs.is_null() && this != rhs {
        debug_assert!(version >= 100);
        super::wide_move(this, rhs);
    }
}

pub(in crate::misc) unsafe extern "win64" fn move_char<const V: u32>(
    this: *mut BasicIos,
    rhs: *mut BasicIos,
) {
    char_move(V, this, rhs);
}

pub(in crate::misc) unsafe extern "win64" fn move_wide<const V: u32>(
    this: *mut BasicIosW,
    rhs: *mut BasicIosW,
) {
    wide_move(V, this, rhs);
}

// basic_ios::narrow and widen select the facet from getloc(). As in the
// modern overloads, the temporary must keep it alive through a virtual
// call that can replace the stream's locale. Each legacy locale is one word.
unsafe fn convert<const V: u32, T>(
    this: *const BasicIos,
    operation: impl FnOnce(*const usize) -> T,
) -> T {
    let mut temporary = 0usize;
    getloc::<V>(this, &mut temporary);
    let result = operation(&temporary);
    release_locale(V, &mut temporary);
    result
}

pub(in crate::misc) unsafe extern "win64" fn char_widen<const V: u32>(
    this: *const BasicIos,
    ch: u8,
) -> u8 {
    if this.is_null() {
        return ch;
    }
    convert::<V, _>(this, |locale| {
        if V <= 100 {
            let facet = crt::ctype::legacy::use_char_facet(old(V), locale);
            crt::ctype::legacy::char_widen_ch(facet, ch)
        } else {
            let facet = crt::ctype::use_char_facet(&loc::as_140(locale));
            crt::ctype::char_widen_ch(facet, ch)
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_narrow<const V: u32>(
    this: *const BasicIos,
    ch: u8,
    default: u8,
) -> u8 {
    if this.is_null() {
        return default;
    }
    convert::<V, _>(this, |locale| {
        if V <= 100 {
            let facet = crt::ctype::legacy::use_char_facet(old(V), locale);
            crt::ctype::legacy::char_narrow_ch(old(V), facet, ch, default)
        } else {
            let facet = crt::ctype::use_char_facet(&loc::as_140(locale));
            crt::ctype::char_narrow_ch(facet, ch, default)
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_widen<const V: u32, const SHORT: bool>(
    this: *const BasicIosW,
    ch: u8,
) -> u16 {
    if this.is_null() {
        return 0;
    }
    convert::<V, _>(this.cast(), |locale| {
        if V <= 100 {
            let facet = crt::ctype::legacy::use_wide_facet(old(V), locale, SHORT);
            crt::ctype::legacy::wide_widen_ch(facet, ch)
        } else {
            let facet = crt::ctype::use_wide_facet(&loc::as_140(locale), SHORT);
            crt::ctype::wide_widen_ch(facet, ch)
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_narrow<const V: u32, const SHORT: bool>(
    this: *const BasicIosW,
    ch: u16,
    default: u8,
) -> u8 {
    if this.is_null() {
        return default;
    }
    convert::<V, _>(this.cast(), |locale| {
        if V <= 100 {
            let facet = crt::ctype::legacy::use_wide_facet(old(V), locale, SHORT);
            crt::ctype::legacy::wide_narrow_ch(old(V), facet, ch, default)
        } else {
            let facet = crt::ctype::use_wide_facet(&loc::as_140(locale), SHORT);
            crt::ctype::wide_narrow_ch(facet, ch, default)
        }
    })
}

// Each runtime DLL owns its own xalloc index, synchronization flag and
// stream initializer counts. Expose the same storage to static data imports
// and inline calls to the accessor functions.
pub(in crate::misc) struct Globals {
    standard: super::StandardStreams,
    pub(in crate::misc) index: AtomicI32,
    pub(in crate::misc) sync: AtomicU8,
    pub(in crate::misc) init: AtomicI32,
    pub(in crate::misc) wide_init: AtomicI32,
}

static GLOBALS: [Globals; 6] = [const {
    Globals {
        standard: super::StandardStreams::new(),
        index: AtomicI32::new(0),
        sync: AtomicU8::new(0),
        init: AtomicI32::new(-1),
        wide_init: AtomicI32::new(-1),
    }
}; 6];

pub(in crate::misc) const fn globals<const V: u32>() -> &'static Globals {
    &GLOBALS[match V {
        60 => 0,
        80 => 1,
        90 => 2,
        100 => 3,
        110 => 4,
        120 => 5,
        _ => panic!("invalid legacy stream ABI"),
    }]
}

fn standard(version: u32) -> &'static super::StandardStreams {
    match version {
        60 => &globals::<60>().standard,
        80 => &globals::<80>().standard,
        90 => &globals::<90>().standard,
        100 => &globals::<100>().standard,
        110 => &globals::<110>().standard,
        120 => &globals::<120>().standard,
        _ => unreachable!("invalid standard stream ABI"),
    }
}

// VC8 and VC9 return the object itself. The separate _Ptr_* cells can be
// reassigned by the application without changing the address of this object.
pub(in crate::misc) unsafe extern "win64" fn standard_stream<
    const V: u32,
    const CODE: u8,
    const WHICH: usize,
>() -> *mut u8 {
    let kind = match CODE {
        b'D' => Kind::Char,
        b'W' => Kind::Wide,
        b'G' => Kind::Short,
        _ => unreachable!("invalid standard stream character"),
    };
    ensure_vtables_registered();
    crt::standard::initialize();
    crt::standard::object(V, kind, WHICH)
}

pub(in crate::misc) unsafe fn register_standard(version: u32, this: *mut BasicIos) {
    standard(version).register(this, field(version, offset_of!(BasicIos, stdstr)));
}

pub(in crate::misc) unsafe extern "win64" fn add_std<const V: u32>(this: *mut BasicIos) {
    register_standard(V, this);
}

pub(in crate::misc) unsafe extern "win64" fn xalloc<const V: u32>() -> i32 {
    globals::<V>().index.fetch_add(1, Ordering::SeqCst)
}

pub(in crate::misc) unsafe extern "win64" fn sync_with_stdio<const V: u32>(sync: u8) -> u8 {
    globals::<V>()
        .sync
        .swap((sync != 0) as u8, Ordering::SeqCst)
}

pub(in crate::misc) unsafe extern "win64" fn index_ptr<const V: u32>() -> *mut i32 {
    globals::<V>().index.as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn sync_ptr<const V: u32>() -> *mut u8 {
    globals::<V>().sync.as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn init_ptr<const V: u32>() -> *mut i32 {
    globals::<V>().init.as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn init_acquire<const V: u32>(_this: *mut c_void) {
    super::acquire_streams(&globals::<V>().init);
}

pub(in crate::misc) unsafe extern "win64" fn init_ctor<const V: u32, const WIDE: bool>(
    this: *mut c_void,
) -> *mut c_void {
    if WIDE {
        super::acquire_streams(&globals::<V>().wide_init);
    } else {
        init_acquire::<V>(this);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn init_dtor<const V: u32, const WIDE: bool>(
    _this: *mut c_void,
) {
    let counter = if WIDE {
        &globals::<V>().wide_init
    } else {
        &globals::<V>().init
    };
    if counter.fetch_sub(1, Ordering::SeqCst) == 1 {
        crt::legacy::flush_standard(V, WIDE);
    }
}

pub(in crate::misc) const SETW: unsafe extern "win64" fn(*mut [usize; 2], i64) -> *mut [usize; 2] =
    crt::smanip_setw;
pub(in crate::misc) const SETPRECISION: unsafe extern "win64" fn(
    *mut [usize; 2],
    i64,
) -> *mut [usize; 2] = crt::smanip_setprecision;

// On VC6 these free functions still return two-word _Smanip objects, but
// their callbacks update fields eight bytes earlier in the target stream.
unsafe extern "win64" fn apply_width60(this: *mut BasicIos, value: i64) {
    set_width(60, this, value);
}

unsafe extern "win64" fn apply_precision60(this: *mut BasicIos, value: i64) {
    set_precision::<60>(this, value);
}

pub(in crate::misc) unsafe extern "win64" fn size_manip60<const PRECISION: bool>(
    out: *mut [usize; 2],
    value: i64,
) -> *mut [usize; 2] {
    if !out.is_null() {
        ensure_vtables_registered();
        let apply = if PRECISION {
            apply_precision60 as *const ()
        } else {
            apply_width60 as *const ()
        };
        out.write_unaligned([apply as usize, value as usize]);
    }
    out
}

unsafe extern "win64" fn apply_base60(this: *mut BasicIos, radix: i32) {
    let radix = match radix {
        8 => OCT,
        10 => DEC,
        16 => HEX,
        _ => 0,
    };
    setf_mask::<60>(this, radix, OCT | DEC | HEX);
}

unsafe extern "win64" fn apply_flags60(this: *mut BasicIos, value: i32) {
    setf_mask::<60>(this, FMT_MASK, value);
}

unsafe extern "win64" fn reset_flags60(this: *mut BasicIos, value: i32) {
    setf_mask::<60>(this, 0, value);
}

pub(in crate::misc) unsafe extern "win64" fn setbase60(
    out: *mut [usize; 2],
    radix: i32,
) -> *mut [usize; 2] {
    super::manip(out, apply_base60, radix)
}

pub(in crate::misc) unsafe extern "win64" fn setiosflags60(
    out: *mut [usize; 2],
    mask: i32,
) -> *mut [usize; 2] {
    super::manip(out, apply_flags60, mask)
}

pub(in crate::misc) unsafe extern "win64" fn resetiosflags60(
    out: *mut [usize; 2],
    mask: i32,
) -> *mut [usize; 2] {
    super::manip(out, reset_flags60, mask)
}

pub(super) fn register_static_vtables() {
    V60.register();
    V80.register();
    V90.register();
    V100.register();
    V110.register();
    V120.register();
    for addr in [
        apply_width60 as *const (),
        apply_precision60 as *const (),
        apply_base60 as *const (),
        apply_flags60 as *const (),
        reset_flags60 as *const (),
    ] {
        crate::register_native_va(addr as u64, addr as usize);
    }
    failure::register_static_vtables();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::transmute;

    const VERSIONS: [u32; 6] = [60, 80, 90, 100, 110, 120];

    fn lookup(version: u32, name: &str) -> *const () {
        let dll = format!("msvcp{version}.dll");
        crate::lookup(&dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    #[test]
    fn registered_legacy_base_uses_correct_field_offsets_and_one_word_locale() {
        unsafe {
            type Ctor = unsafe extern "win64" fn(*mut BasicIos) -> *mut BasicIos;
            type Method = unsafe extern "win64" fn(*mut BasicIos);
            type Mask = unsafe extern "win64" fn(*mut BasicIos, i32, i32) -> i32;
            type State = unsafe extern "win64" fn(*mut BasicIos, i32, u8);
            type GetLoc = unsafe extern "win64" fn(*const BasicIos, *mut usize) -> *mut usize;
            type SetSize = unsafe extern "win64" fn(*mut BasicIos, i64) -> i64;
            for v in VERSIONS {
                let ctor: Ctor = transmute(lookup(v, "??0ios_base@std@@IEAA@XZ"));
                let init: Method = transmute(lookup(v, "?_Init@ios_base@std@@IEAAXXZ"));
                let dtor: Method = transmute(lookup(v, "??1ios_base@std@@UEAA@XZ"));
                let set: Mask = transmute(lookup(v, "?setf@ios_base@std@@QEAAHHH@Z"));
                let clear: State = transmute(lookup(v, "?clear@ios_base@std@@QEAAXH_N@Z"));
                let getloc: GetLoc =
                    transmute(lookup(v, "?getloc@ios_base@std@@QEBA?AVlocale@2@XZ"));
                let change: SetSize = transmute(lookup(v, "?width@ios_base@std@@QEAA_J_J@Z"));
                let mut raw = [0xabu8; 74];
                let ios = raw.as_mut_ptr().add(1).cast::<BasicIos>();
                let state = if v == 60 { 8 } else { 16 };
                assert_eq!(ctor(ios), ios);
                init(ios);
                assert_eq!(
                    read_field::<_, *const ()>(ios, 0),
                    lookup(v, "??_7ios_base@std@@6B@")
                );
                assert_eq!(set(ios, 0x800, 0xe00), 0x201);
                assert_eq!(read_field::<_, i32>(ios, state + 8), 0x801);
                clear(ios, -1, 0);
                assert_eq!(read_field::<_, i32>(ios, state), 0x17);
                assert_eq!(read_field::<_, i32>(ios, state + 4), 0);
                if v == 60 {
                    let precision: unsafe extern "win64" fn(*mut BasicIos, i32) -> i64 =
                        transmute(lookup(v, "?precision@ios_base@std@@QEAA_JH@Z"));
                    assert_eq!(precision(ios, -7), 6);
                } else {
                    let precision: SetSize =
                        transmute(lookup(v, "?precision@ios_base@std@@QEAA_J_J@Z"));
                    assert_eq!(precision(ios, -7), 6);
                }
                assert_eq!(read_field::<_, i64>(ios, state + 16), -7);
                assert_eq!(change(ios, 1 << 39), 0);
                assert_eq!(read_field::<_, i64>(ios, state + 24), 1 << 39);
                let mut bytes = [0xccu8; 10];
                let loc = bytes.as_mut_ptr().add(1).cast::<usize>();
                assert_eq!(getloc(ios, loc), loc);
                assert_eq!(loc.read_unaligned(), raw_locale(v, ios).read_unaligned());
                assert!(!raw_locale(v, ios).is_null());
                if v == 60 {
                    assert_eq!(
                        raw_locale(v, ios),
                        ios.cast::<u8>().add(56).cast_const().cast()
                    );
                } else {
                    assert_eq!(raw_locale(v, ios), read_field::<_, *const usize>(ios, 64));
                }
                release_locale(v, loc);
                assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
                assert!(getloc(ios, ptr::null_mut()).is_null());
                dtor(ios);
                assert_eq!((raw[0], raw[73]), (0xab, 0xab));
            }
        }
    }

    std::thread_local! {
        static EVENTS:RefCell<Vec<(i32,i32)>>=const{RefCell::new(Vec::new())};
    }
    unsafe extern "win64" fn record(event: i32, _ios: *mut BasicIos, index: i32) {
        EVENTS.with(|x| x.borrow_mut().push((event, index)));
    }

    #[test]
    fn legacy_callback_lists_clone_words_keep_state_and_separate_indices() {
        unsafe {
            type Register = unsafe extern "win64" fn(*mut BasicIos, usize, i32);
            type Copy = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;
            type Slot = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut i32;
            let cb = record as *const () as usize;
            crate::register_native_va(cb as u64, cb);
            let mut seen = Vec::new();
            for v in VERSIONS {
                let index = lookup(v, "?_Index@ios_base@std@@0HA").cast::<i32>();
                assert!(!seen.contains(&index));
                seen.push(index);
                let allocate: unsafe extern "win64" fn() -> i32 =
                    transmute(lookup(v, "?xalloc@ios_base@std@@SAHXZ"));
                let slot: Slot = transmute(lookup(v, "?iword@ios_base@std@@QEAAAEAJH@Z"));
                let copy: Copy =
                    transmute(lookup(v, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z"));
                let register: Register = transmute(lookup(
                    v,
                    "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z",
                ));
                let mut a = [0u8; 74];
                let mut b = [0u8; 74];
                let src = a.as_mut_ptr().add(1).cast::<BasicIos>();
                let dst = b.as_mut_ptr().add(1).cast::<BasicIos>();
                init(v, src);
                init(v, dst);
                let key = allocate();
                assert_eq!(index.read_unaligned(), key.wrapping_add(1));
                let first = slot(src, key);
                assert_eq!(first.read_unaligned(), 0);
                first.write_unaligned(-1234);
                register(src, cb, 8);
                register(dst, cb, 11);
                clear(v, dst, EOF, 0);
                assert_eq!(copy(dst, src), dst);
                assert_eq!(copy(dst, dst), dst);
                assert_eq!(rdstate(v, dst), EOF);
                let second = slot(dst, key);
                assert_ne!(first, second);
                assert_eq!(second.read_unaligned(), -1234);
                base_dtor(v, src);
                assert_eq!(second.read_unaligned(), -1234);
                base_dtor(v, dst);
                assert_eq!(EVENTS.with(|x| x.take()), [(0, 11), (2, 8), (0, 8), (0, 8)]);
            }
        }
    }

    #[test]
    fn registered_fill_buffer_and_smanip_preserve_unrelated_fields() {
        unsafe {
            type Ctor = unsafe extern "win64" fn(*mut BasicIos, *mut Buf) -> *mut BasicIos;
            type Fill = unsafe extern "win64" fn(*mut BasicIos, u8) -> u8;
            type SetBuf = unsafe extern "win64" fn(*mut BasicIos, *mut Buf) -> *mut Buf;
            type Manip = unsafe extern "win64" fn(*mut [usize; 2], i64) -> *mut [usize; 2];
            type Apply = unsafe extern "win64" fn(*mut BasicIos, i64);
            for v in VERSIONS {
                let ctor:Ctor=transmute(lookup(v,"??0?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z"));
                let fill: Fill = transmute(lookup(
                    v,
                    "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z",
                ));
                let set_buf:SetBuf=transmute(lookup(v,"?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@PEAV32@@Z"));
                let dtor: unsafe extern "win64" fn(*mut BasicIos) = transmute(lookup(
                    v,
                    "??1?$basic_ios@DU?$char_traits@D@std@@@std@@UEAA@XZ",
                ));
                let mut raw = [0xedu8; 98];
                let ios = raw.as_mut_ptr().add(1).cast::<BasicIos>();
                assert_eq!(ctor(ios, ptr::null_mut()), ios);
                assert_eq!(rdstate(v, ios), BAD);
                assert_eq!(fill(ios, b'~'), b' ');
                let mut buf = [0u8; 112];
                let sb = buf.as_mut_ptr().cast::<Buf>();
                assert!(set_buf(ios, sb).is_null());
                assert_eq!(rdstate(v, ios), 0);
                for (name, arg) in [("setw", 1i64 << 40), ("setprecision", -9i64)] {
                    let build: Manip =
                        transmute(lookup(v, &format!("?{name}@std@@YA?AU?$_Smanip@_J@1@_J@Z")));
                    let mut output = [0xccu8; 18];
                    let out = output.as_mut_ptr().add(1).cast::<[usize; 2]>();
                    assert_eq!(build(out, arg), out);
                    let [callback, value] = out.read_unaligned();
                    assert_eq!(value as i64, arg);
                    let apply: Apply = transmute(callback);
                    apply(ios, value as i64);
                    assert_eq!((output[0], output[17]), (0xcc, 0xcc));
                }
                assert_eq!((width(v, ios), precision(v, ios)), (1i64 << 40, -9));
                assert_eq!(fillch(v, ios, Kind::Char), u16::from(b'~'));
                assert_eq!(set_buf(ios, ptr::null_mut()), sb);
                assert_eq!(rdstate(v, ios), BAD);
                dtor(ios);
                assert_eq!((raw[0], raw[97]), (0xed, 0xed));
            }
        }
    }

    #[test]
    fn duplicate_standard_stream_opens_delay_cleanup_in_each_dll() {
        unsafe {
            type Add = unsafe extern "win64" fn(*mut BasicIos);
            type WordAt = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut i32;
            for v in VERSIONS {
                let name = if v == 60 {
                    "?_Addstd@ios_base@std@@IEAAXXZ"
                } else {
                    "?_Addstd@ios_base@std@@SAXPEAV12@@Z"
                };
                let add: Add = transmute(lookup(v, name));
                let at: WordAt = transmute(lookup(v, "?iword@ios_base@std@@QEAAAEAJH@Z"));
                let mut raw = [0xadu8; BASE_SIZE + 2];
                let ios = raw.as_mut_ptr().add(1).cast::<BasicIos>();
                init(v, ios);
                add(ios);
                let off = if v == 60 { 64 } else { 8 };
                let index: usize = read_field(ios, off);
                assert!((1..=8).contains(&index));
                let slot = at(ios, 9);
                slot.write_unaligned(411);
                add(ios);
                assert_eq!(read_field::<_, usize>(ios, off), index);
                base_dtor(v, ios);
                assert_eq!(at(ios, 9), slot);
                assert_eq!(slot.read_unaligned(), 411);
                base_dtor(v, ios);
                assert_eq!(
                    read_field::<_, usize>(ios, if v == 60 { 40 } else { 48 }),
                    0
                );
                assert_eq!((raw[0], raw[BASE_SIZE + 1]), (0xad, 0xad));
            }
        }
    }

    #[test]
    fn vc6_short_exception_mask_is_narrowed_and_filtered() {
        unsafe {
            let set: unsafe extern "win64" fn(*mut BasicIos, i16) =
                transmute(lookup(60, "?exceptions@ios_base@std@@QEAAXF@Z"));
            let mut raw = [0xcdu8; 74];
            let this = raw.as_mut_ptr().add(1).cast::<BasicIos>();
            init(60, this);
            set(this, -1);
            assert_eq!(exceptions(60, this), 0x17);
            set(this, 0x108);
            assert_eq!(exceptions(60, this), 0);
            assert_eq!(rdstate(60, this), 0);
            base_dtor(60, this);
            assert_eq!((raw[0], raw[73]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn standard_getters_return_each_exported_object_not_its_pointer_cell() {
        type Getter = unsafe extern "win64" fn() -> *mut u8;
        let mut seen = std::collections::HashSet::new();
        for version in [80, 90] {
            for (tag, prefix) in [("D", ""), ("_W", "w"), ("G", "w")] {
                for name in ["cin", "cout", "cerr", "clog"] {
                    let io = if name == "cin" { "istream" } else { "ostream" };
                    let class = format!("?$basic_{io}@{tag}U?$char_traits@{tag}@std@@@1@");
                    let mut label = format!("{prefix}{name}");
                    label[..1].make_ascii_uppercase();
                    let getter = format!("?_{label}_func@std@@YAAEAV{class}XZ");
                    let data = lookup(version, &format!("?{prefix}{name}@std@@3V{class}A"));
                    let cell = lookup(
                        version,
                        &format!("?_Ptr_{prefix}{name}@std@@3PEAV{class}EA"),
                    );
                    unsafe {
                        let get: Getter = transmute(lookup(version, &getter));
                        let object = get();
                        assert!(!object.is_null());
                        assert!(seen.insert(object));
                        assert_eq!(object, data.cast_mut().cast());
                        assert_ne!(object, cell.cast_mut().cast());
                        assert_eq!(object, cell.cast::<*mut u8>().read_unaligned());
                        assert_eq!(object, get());
                    }
                }
            }
        }
        assert_eq!(seen.len(), 24);
    }

    #[test]
    fn base_copy_constructor_shares_existing_slots_and_releases_only_the_last_owner() {
        type Copy = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;
        type Destroy = unsafe extern "win64" fn(*mut BasicIos);
        type Register = unsafe extern "win64" fn(*mut BasicIos, usize, i32);
        type Slot = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut i32;
        let cb = record as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        unsafe {
            for v in [60, 80, 90, 100] {
                let copy: Copy = transmute(lookup(v, "??0ios_base@std@@QEAA@AEBV01@@Z"));
                let destroy: Destroy = transmute(lookup(v, "??1ios_base@std@@UEAA@XZ"));
                let tidy: Destroy = transmute(lookup(v, "?_Tidy@ios_base@std@@AEAAXXZ"));
                let slot: Slot = transmute(lookup(v, "?iword@ios_base@std@@QEAAAEAJH@Z"));
                let register: Register = transmute(lookup(
                    v,
                    "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z",
                ));
                for original_first in [true, false] {
                    let mut storage =
                        std::array::from_fn::<_, 3, _>(|_| Box::new([0xceu8; BASE_SIZE + 2]));
                    let [a, b, c] = storage
                        .each_mut()
                        .map(|x| x.as_mut_ptr().add(1).cast::<BasicIos>());
                    assert!(copy(a, ptr::null()).is_null());
                    base_ctor(v, a);
                    init(v, a);
                    clear(v, a, EOF, 0);
                    set_width(v, a, 1 << 42);
                    register(a, cb, 17);
                    let shared = slot(a, 5);
                    shared.write_unaligned(-37);
                    assert_eq!(copy(b, a), b);
                    assert_eq!(copy(b, b), b);
                    assert_eq!(
                        read_field::<_, *const ()>(b, 0),
                        lookup(v, "??_7ios_base@std@@6B@")
                    );
                    assert_eq!(
                        (width(v, b), rdstate(v, b), flags(v, b)),
                        (1 << 42, EOF, DEC | 1)
                    );
                    assert_eq!(slot(b, 5), shared);
                    slot(b, 5).write_unaligned(111);
                    assert_eq!(slot(a, 5).read_unaligned(), 111);
                    let shared_locale = raw_locale(v, a).read_unaligned();
                    assert_eq!(raw_locale(v, b).read_unaligned(), shared_locale);
                    assert_eq!(raw_locale(v, a) == raw_locale(v, b), v != 60);
                    // b and c now have their own head and a tail shared with a.
                    let head = slot(b, 9);
                    head.write_unaligned(79);
                    register(b, cb, 18);
                    assert_eq!(copy(c, b), c);
                    assert!(EVENTS.with(|e| e.borrow().is_empty()));
                    if original_first {
                        destroy(a);
                        assert_eq!(slot(c, 5), shared);
                        assert_eq!(slot(c, 5).read_unaligned(), 111);
                    }
                    tidy(b);
                    destroy(b);
                    assert_eq!(slot(c, 9), head);
                    assert_eq!(slot(c, 9).read_unaligned(), 79);
                    assert_eq!(slot(c, 5).read_unaligned(), 111);
                    assert_eq!(raw_locale(v, c).read_unaligned(), shared_locale);
                    destroy(c);
                    if !original_first {
                        assert_eq!(slot(a, 5).read_unaligned(), 111);
                        assert_eq!(raw_locale(v, a).read_unaligned(), shared_locale);
                        destroy(a);
                    }
                    let expected = if original_first {
                        [(0, 17), (0, 18), (0, 17), (0, 18), (0, 17)]
                    } else {
                        [(0, 18), (0, 17), (0, 18), (0, 17), (0, 17)]
                    };
                    assert_eq!(EVENTS.with(|e| e.take()), expected);
                    for raw in storage {
                        assert_eq!((raw[0], raw[BASE_SIZE + 1]), (0xce, 0xce));
                    }
                }
            }
        }
    }

    #[test]
    fn copyfmt_detaches_the_shared_lists_of_an_existing_base_copy() {
        type Copy = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;
        type Slot = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut i32;
        unsafe {
            for v in [60, 80, 90, 100] {
                let copy: Copy = transmute(lookup(v, "??0ios_base@std@@QEAA@AEBV01@@Z"));
                let copyfmt: Copy =
                    transmute(lookup(v, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z"));
                let slot: Slot = transmute(lookup(v, "?iword@ios_base@std@@QEAAAEAJH@Z"));
                let mut storage =
                    std::array::from_fn::<_, 2, _>(|_| Box::new([0u8; BASE_SIZE + 2]));
                let [a, b] = storage
                    .each_mut()
                    .map(|x| x.as_mut_ptr().add(1).cast::<BasicIos>());
                init(v, a);
                slot(a, 42).write_unaligned(37);
                assert_eq!(copy(b, a), b);
                assert_eq!(slot(a, 42), slot(b, 42));
                assert_eq!(copyfmt(b, a), b);
                assert_ne!(slot(a, 42), slot(b, 42));
                slot(b, 42).write_unaligned(83);
                assert_eq!(slot(a, 42).read_unaligned(), 37);
                base_dtor(v, a);
                assert_eq!(slot(b, 42).read_unaligned(), 83);
                base_dtor(v, b);
            }
        }
    }

    type CopyBase = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;

    thread_local! {
        static CAPTURE: std::cell::Cell<Option<(CopyBase, *mut BasicIos, *mut BasicIos)>> =
            const { std::cell::Cell::new(None) };
        static CAPTURED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    }

    unsafe extern "win64" fn copy_in_callback(event: i32, ios: *mut BasicIos, index: i32) {
        record(event, ios, index);
        if let Some((copy, old, new)) = CAPTURE.with(|plan| plan.get()) {
            let target = if event == super::super::ERASE {
                old
            } else {
                new
            };
            let bit = if target == old { 1 } else { 2 };
            if CAPTURED.with(|flags| flags.get() & bit == 0) && copy(target, ios) == target {
                CAPTURED.with(|flags| flags.set(flags.get() | bit));
            }
        }
    }

    #[test]
    fn copies_taken_by_erase_and_copyfmt_callbacks_outlive_the_virtual_base() {
        type Ctor = unsafe extern "win64" fn(*mut u8, *mut Buf, u8, i32) -> *mut u8;
        type Ctor60 = unsafe extern "win64" fn(*mut u8, *mut Buf, u8, u8, i32) -> *mut u8;
        type Destroy = unsafe extern "win64" fn(*mut u8);
        type Register = unsafe extern "win64" fn(*mut BasicIos, usize, i32);
        type Slot = unsafe extern "win64" fn(*mut BasicIos, i32) -> *mut i32;
        let cb = copy_in_callback as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        unsafe {
            for v in [60, 80, 90, 100] {
                let copy: CopyBase = transmute(lookup(v, "??0ios_base@std@@QEAA@AEBV01@@Z"));
                let copyfmt: CopyBase =
                    transmute(lookup(v, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z"));
                let slot: Slot = transmute(lookup(v, "?iword@ios_base@std@@QEAAAEAJH@Z"));
                let register: Register = transmute(lookup(
                    v,
                    "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z",
                ));
                let destroy: Destroy = transmute(lookup(
                    v,
                    "??_D?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ",
                ));
                let mut storage =
                    std::array::from_fn::<_, 3, _>(|_| Box::new([0xe5u8; BASE_SIZE + 2]));
                let [src, old, new] = storage
                    .each_mut()
                    .map(|x| x.as_mut_ptr().add(1).cast::<BasicIos>());
                let mut stream_storage = Box::new([0xfbu8; 106]);
                let stream = stream_storage.as_mut_ptr().add(1);
                let dst = stream.add(8).cast::<BasicIos>();
                let tail = if v == 60 { "_N1@Z" } else { "_N@Z" };
                let entry = lookup(v, &format!("??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@{tail}"));
                if v == 60 {
                    let ctor: Ctor60 = transmute(entry);
                    assert_eq!(ctor(stream, ptr::null_mut(), 0, 1, 1), stream);
                } else {
                    let ctor: Ctor = transmute(entry);
                    assert_eq!(ctor(stream, ptr::null_mut(), 0, 1), stream);
                }
                base_ctor(v, src);
                init(v, src);
                let source = slot(src, 17);
                source.write_unaligned(101);
                let prior = slot(dst, 17);
                prior.write_unaligned(202);
                register(src, cb, 17);
                register(dst, cb, 18);
                CAPTURED.with(|flags| flags.set(0));
                CAPTURE.with(|plan| plan.set(Some((copy, old, new))));
                assert_eq!(copyfmt(dst, src), dst);
                CAPTURE.with(|plan| plan.set(None));
                assert_eq!(CAPTURED.with(|flags| flags.get()), 3);
                assert_eq!(EVENTS.with(|events| events.take()), [(0, 18), (2, 17)]);
                let after = slot(dst, 17);
                assert_ne!(source, after);
                assert_ne!(prior, after);
                assert_eq!(slot(old, 17), prior);
                assert_eq!(slot(new, 17), after);
                // The shared tails were captured before both callback returns.
                // A new extension belongs only to the derived object.
                slot(dst, 19).write_unaligned(19);
                register(dst, cb, 19);
                destroy(stream);
                base_dtor(v, src);
                assert_eq!(slot(old, 17).read_unaligned(), 202);
                assert_eq!(slot(new, 17).read_unaligned(), 101);
                assert_eq!(
                    read_field::<_, *const ()>(old, 0),
                    lookup(v, "??_7ios_base@std@@6B@")
                );
                let loc = raw_locale(v, old).read_unaligned();
                assert_ne!(loc, 0);
                base_dtor(v, old);
                assert_eq!(raw_locale(v, new).read_unaligned(), loc);
                base_dtor(v, new);
                assert_eq!(
                    EVENTS.with(|events| events.take()),
                    [(0, 19), (0, 17), (0, 17), (0, 18), (0, 17)]
                );
                assert_eq!((stream_storage[0], stream_storage[105]), (0xfb, 0xfb));
                for bytes in storage {
                    assert_eq!((bytes[0], bytes[BASE_SIZE + 1]), (0xe5, 0xe5));
                }
            }
        }
    }

    type Imbue = unsafe extern "win64" fn(*mut BasicIos, *mut usize, *const usize) -> *mut usize;

    unsafe extern "win64" fn rebind_during_narrow(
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
        let home: *const usize = read_field(facet, 24);
        let version: u32 = read_field(facet, 32);
        let rebind: Imbue = read_field(facet, 40);
        let imp = raw_locale(version, stream).read_unaligned() as *const usize;
        let before = imp.add(1).read_unaligned();
        let mut previous = 0usize;
        rebind(stream, &mut previous, home);
        release_locale(version, &mut previous);
        let after = imp.add(1).read_unaligned();
        if ch == 0xfd && fallback == 0xab && before == 2 && after == 1 {
            0x47
        } else {
            0
        }
    }

    #[test]
    fn narrow_holds_a_one_word_locale_when_a_virtual_replaces_it() {
        type Narrow = unsafe extern "win64" fn(*const BasicIos, u8, u8) -> u8;
        type Widen = unsafe extern "win64" fn(*const BasicIos, u8) -> u8;
        unsafe {
            let call = rebind_during_narrow as *const ();
            crate::register_native_va(call as u64, call as usize);
            let id = crt::locale::id_value(crt::ID_CTYPE_D.0.get().cast());
            for v in VERSIONS {
                let narrow: Narrow = transmute(lookup(
                    v,
                    "?narrow@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADDD@Z",
                ));
                let widen: Widen = transmute(lookup(
                    v,
                    "?widen@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADD@Z",
                ));
                let rebind = lookup(v, "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z");
                assert_eq!(narrow(ptr::null(), 0xfd, 0xab), 0xab);
                assert_eq!(widen(ptr::null(), b'A'), b'A');
                let mut storage = [0u8; size_of::<BasicIos>() + 2];
                let stream = storage.as_mut_ptr().add(1).cast::<BasicIos>();
                // Null storage in VC8+ and an empty embedded locale in VC6.
                assert_eq!(narrow(stream, b'Q', 0xab), b'Q');
                assert_eq!(widen(stream, b'A'), b'A');
                assert!(v == 60 || raw_locale(v, stream).is_null());
                char_init(v, stream, ptr::null_mut(), 0);
                let loc = raw_locale(v, stream).cast_mut();
                let mut home = loc.read_unaligned();
                let mut slots = [Ptr(ptr::null()); 11];
                let index = match v {
                    60 | 100 => 8,
                    80 | 90 => 9,
                    _ => 10,
                };
                slots[index] = Ptr(call);
                let mut facet = [
                    slots.as_ptr() as usize,
                    1,
                    stream as usize,
                    ptr::addr_of!(home) as usize,
                    v as usize,
                    rebind as usize,
                ];
                let mut facets = vec![ptr::null_mut(); id + 1];
                facets[id] = facet.as_mut_ptr().cast::<crt::Facet>();
                // The common _Locimp prefix has a full-word refcount up
                // to VC10, then a 32-bit count and four padding bytes.
                // A null deleting slot keeps this test object on the stack.
                let blank = [Ptr(ptr::null()); 3];
                let mut imp = [
                    blank.as_ptr() as usize,
                    1,
                    facets.as_mut_ptr() as usize,
                    facets.len(),
                    0,
                    0,
                    0,
                    0,
                ];
                loc.write_unaligned(imp.as_mut_ptr() as usize);
                assert_eq!(narrow(stream, 0xfd, 0xab), 0x47, "VC{v}");
                assert_eq!(imp[1], 0);
                assert_eq!(loc.read_unaligned(), home);
                release_locale(v, &mut home);
                base_dtor(v, stream);
                assert_eq!((storage[0], storage[size_of::<BasicIos>() + 1]), (0, 0));
            }
        }
    }

    #[test]
    fn vc6_basic_ios_copy_ctor_and_assign_preserve_state_and_safe_lifetimes() {
        unsafe {
            type CopyFn = unsafe extern "win64" fn(*mut BasicIos, *const BasicIos) -> *mut BasicIos;
            type Dtor = unsafe extern "win64" fn(*mut BasicIos);
            for (ty, short) in [("D", false), ("G", true)] {
                let class = format!("?$basic_ios@{ty}U?$char_traits@{ty}@std@@@std@@");
                let copy_ctor: CopyFn = transmute(lookup(60, &format!("??0{class}QEAA@AEBV01@@Z")));
                let copy_assign: CopyFn =
                    transmute(lookup(60, &format!("??4{class}QEAAAEAV01@AEBV01@@Z")));
                let dtor: Dtor = transmute(lookup(60, &format!("??1{class}UEAA@XZ")));
                let expected_vt = lookup(60, &format!("??_7{class}6B@"));
                assert!(copy_ctor(ptr::null_mut(), ptr::null()).is_null());
                assert!(copy_assign(ptr::null_mut(), ptr::null()).is_null());
                let mut raw_a = [0xa5u8; size_of::<BasicIos>() + 2];
                let mut raw_b = [0xb6u8; size_of::<BasicIos>() + 2];
                let mut raw_c = [0xc7u8; size_of::<BasicIos>() + 2];
                let a = raw_a.as_mut_ptr().add(1).cast::<BasicIos>();
                let b = raw_b.as_mut_ptr().add(1).cast::<BasicIos>();
                let c = raw_c.as_mut_ptr().add(1).cast::<BasicIos>();
                let fake_sb = 0x1234_5678usize as *mut Buf;
                let fake_tie = 0x8765_4321usize as *mut c_void;
                let kind = if short { Kind::Short } else { Kind::Char };
                basic_ctor(60, a, kind);
                init_buffer(60, a, fake_sb, 0, short);
                set_flags::<60>(a, HEX | 0x20);
                set_precision::<60>(a, 11);
                set_width(60, a, 17);
                basic_setstate_reraise(60, a, FAIL, 0);
                super::super::set_tie(a, fake_tie);
                if short {
                    crt::ios_w_fill_set(a.cast(), 0x2605);
                } else {
                    crt::ios_fill_set(a, b'*');
                }
                *iword60(a, 9) = 4242;
                assert!(copy_ctor(b, ptr::null()).is_null());
                assert_eq!(copy_ctor(b, a), b);
                assert_eq!(read_field::<_, *const ()>(b, 0), expected_vt);
                assert_eq!(rdstate(60, b), FAIL);
                assert_eq!(flags(60, b), HEX | 0x20);
                assert_eq!(precision(60, b), 11);
                assert_eq!(width(60, b), 17);
                assert_eq!(crt::ios_rdbuf_get(b), fake_sb);
                assert_eq!(crt::ios_tie_get(b), fake_tie);
                assert_eq!(
                    fillch(60, b, kind),
                    if short { 0x2605 } else { u16::from(b'*') }
                );
                assert_eq!(*iword60(b, 9), 4242);

                basic_ctor(60, c, kind);
                init_buffer(60, c, ptr::null_mut(), 0, short);
                assert_eq!(copy_assign(c, ptr::null()), c);
                assert_eq!(copy_assign(c, c), c);
                assert_eq!(copy_assign(c, a), c);
                assert_eq!(read_field::<_, *const ()>(c, 0), expected_vt);
                assert_eq!(rdstate(60, c), FAIL);
                assert_eq!(flags(60, c), HEX | 0x20);
                assert_eq!(precision(60, c), 11);
                assert_eq!(width(60, c), 17);
                assert_eq!(crt::ios_rdbuf_get(c), fake_sb);
                assert_eq!(crt::ios_tie_get(c), fake_tie);
                assert_eq!(
                    fillch(60, c, kind),
                    if short { 0x2605 } else { u16::from(b'*') }
                );
                assert_eq!(*iword60(c, 9), 4242);
                // Deep copy in operator= isolates iword storage from a/b.
                *iword60(c, 9) = 9999;
                assert_eq!(*iword60(a, 9), 4242);
                dtor(a);
                assert_eq!(*iword60(b, 9), 4242);
                dtor(b);
                assert_eq!(*iword60(c, 9), 9999);
                dtor(c);
                assert_eq!((raw_a[0], raw_a[size_of::<BasicIos>() + 1]), (0xa5, 0xa5));
                assert_eq!((raw_b[0], raw_b[size_of::<BasicIos>() + 1]), (0xb6, 0xb6));
                assert_eq!((raw_c[0], raw_c[size_of::<BasicIos>() + 1]), (0xc7, 0xc7));
            }
        }
    }
}
