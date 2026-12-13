// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c,ios.c}
// and dlls/msvcp{60,80,90,100,110,120}/*.spec. Copyright 2010-2011
// Piotr Caban for CodeWeavers. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

//! Integer-state codecvt specializations. Before VS 2012 locale::facet
//! has a size_t refcount and just one virtual member, a deleting destructor.
//! The older wide facets store only an LCID and code page after that base.

use super::*;
use crate::misc::msvcp140::BasicStreambuf;
use locale::{legacy as loc, Kind};
use std::ffi::c_char;
use std::ptr::{self, null};

#[repr(C)]
struct Wide100 {
    base: Facet,
    cvt: u64,
}

const _: () = {
    assert!(size_of::<Wide100>() == 24);
    assert!(offset_of!(Wide100, cvt) == 16);
    assert!(size_of::<BasicStreambuf>() == 104);
};

// Every DLL owns distinct writable size_t objects. The locale::id
// conversion operator assigns the numeric index when first requested.
#[repr(transparent)]
struct Id(UnsafeCell<usize>);
unsafe impl Sync for Id {}
const fn ids<const N: usize>() -> [Id; N] {
    [const { Id(UnsafeCell::new(0)) }; N]
}
static IDS60: [Id; 2] = ids();
static IDS80: [Id; 3] = ids();
static IDS90: [Id; 3] = ids();
static IDS100: [Id; 3] = ids();
static IDS110: [Id; 3] = ids();
static IDS120: [Id; 3] = ids();

pub(super) const fn id<const V: u32>(kind: Kind) -> *mut usize {
    let ix = match kind {
        Kind::Char => 0,
        Kind::Short => 1,
        Kind::Wide if V == 60 => 1,
        Kind::Wide => 2,
    };
    match V {
        60 => IDS60[ix].0.get(),
        80 => IDS80[ix].0.get(),
        90 => IDS90[ix].0.get(),
        100 => IDS100[ix].0.get(),
        110 => IDS110[ix].0.get(),
        120 => IDS120[ix].0.get(),
        _ => panic!("unsupported codecvt version"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn wide_id<const V: u32, const SHORT: bool>() -> *mut usize
{
    id::<V>(if SHORT { Kind::Short } else { Kind::Wide })
}

// The base's three conversion queries follow the deleting destructor.
// They move by two slots when _Incref and _Decref become virtual.
pub(in crate::misc) static BASE100: rtti::Table<4, 2> = rtti::Table::new(
    &raw const BASE100,
    [BASE_NAME, FACET_NAME],
    [
        Ptr(delete_plain100 as *const ()),
        Ptr(do_true as *const ()),
        Ptr(do_one as *const ()),
        Ptr(do_one as *const ()),
    ],
);

// VC6 predates do_unshift. Both public length overloads dispatch
// through slot six. The ushort version measures the *output* byte
// budget for an internal string, unlike the later external-byte ABI.
pub(in crate::misc) static CHAR60: rtti::Table<7, 3> = rtti::Table::new(
    &raw const CHAR60,
    [b".?AV?$codecvt@DDH@std@@", BASE_NAME, FACET_NAME],
    [
        Ptr(delete_plain100 as *const ()),
        Ptr(do_true as *const ()),
        Ptr(do_one as *const ()),
        Ptr(do_one as *const ()),
        Ptr(char_copy as *const ()),
        Ptr(char_copy as *const ()),
        Ptr(char_length as *const ()),
    ],
);

pub(in crate::misc) static SHORT60: rtti::Table<7, 3> = rtti::Table::new(
    &raw const SHORT60,
    [b".?AV?$codecvt@GDH@std@@", BASE_NAME, FACET_NAME],
    [
        Ptr(delete_wide100 as *const ()),
        Ptr(do_false as *const ()),
        Ptr(wide_maximum as *const ()),
        Ptr(do_variable as *const ()),
        Ptr(do_input::<true> as *const ()),
        Ptr(do_output::<true> as *const ()),
        Ptr(do_length60 as *const ()),
    ],
);

pub(in crate::misc) static CHAR100: rtti::Table<8, 3> = rtti::Table::new(
    &raw const CHAR100,
    [b".?AV?$codecvt@DDH@std@@", BASE_NAME, FACET_NAME],
    [
        Ptr(delete_plain100 as *const ()),
        Ptr(do_true as *const ()),
        Ptr(do_one as *const ()),
        Ptr(do_one as *const ()),
        Ptr(char_copy as *const ()),
        Ptr(char_copy as *const ()),
        Ptr(do_noconv as *const ()),
        Ptr(char_length as *const ()),
    ],
);

macro_rules! old_wide_table {
    ($table:ident,$name:literal,$encoding:ident) => {
        pub(in crate::misc) static $table: rtti::Table<8, 3> = rtti::Table::new(
            &raw const $table,
            [$name, BASE_NAME, FACET_NAME],
            [
                Ptr(delete_wide100 as *const ()),
                Ptr(do_false as *const ()),
                Ptr(wide_maximum as *const ()),
                Ptr($encoding as *const ()),
                Ptr(do_input::<true> as *const ()),
                Ptr(do_output::<true> as *const ()),
                Ptr(do_shift as *const ()),
                Ptr(do_length::<true> as *const ()),
            ],
        );
    };
}
// VC9 and VC10 inherit codecvt_base::do_encoding. VC6 and VC8 override it.
old_wide_table!(SHORT80, b".?AV?$codecvt@GDH@std@@", do_variable);
old_wide_table!(WIDE80, b".?AV?$codecvt@_WDH@std@@", do_variable);
old_wide_table!(SHORT100, b".?AV?$codecvt@GDH@std@@", do_one);
old_wide_table!(WIDE100, b".?AV?$codecvt@_WDH@std@@", do_one);

facet_table!(
    CHAR110,
    b".?AV?$codecvt@DDH@std@@",
    delete_plain,
    do_true,
    do_one,
    do_one,
    char_copy,
    char_copy,
    do_noconv,
    char_length
);
facet_table!(
    SHORT110,
    b".?AV?$codecvt@GDH@std@@",
    codecvt_deleting_dtor,
    do_false,
    wide_maximum,
    do_variable,
    do_input::<false>,
    do_output::<false>,
    do_shift,
    do_length::<false>
);
facet_table!(
    WIDE110,
    b".?AV?$codecvt@_WDH@std@@",
    codecvt_deleting_dtor,
    do_false,
    wide_maximum,
    do_variable,
    do_input::<false>,
    do_output::<false>,
    do_shift,
    do_length::<false>
);

pub(super) fn register_static_vtables() {
    for table in [
        BASE100.slots.as_slice(),
        CHAR60.slots.as_slice(),
        SHORT60.slots.as_slice(),
        CHAR100.slots.as_slice(),
        SHORT80.slots.as_slice(),
        WIDE80.slots.as_slice(),
        SHORT100.slots.as_slice(),
        WIDE100.slots.as_slice(),
        CHAR110.slots.as_slice(),
        SHORT110.slots.as_slice(),
        WIDE110.slots.as_slice(),
    ] {
        rtti::register_slots(table);
    }
}

unsafe extern "win64" fn delete_plain100(this: *mut Facet, flags: u32) -> *mut Facet {
    rtti::deleting_dtor(this, flags, |p| loc::facet100_dtor(p))
}

unsafe extern "win64" fn delete_wide100(this: *mut Wide100, flags: u32) -> *mut Wide100 {
    rtti::deleting_dtor(this, flags, |p| loc::facet100_dtor(p.cast()))
}

unsafe fn initialize100(this: *mut Facet, refs: usize, table: &[Ptr]) -> *mut Facet {
    if !loc::facet100_ctor(this, refs).is_null() {
        this.cast::<*const Ptr>().write_unaligned(table.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base100_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    initialize100(this, refs, &BASE100.slots)
}

pub(in crate::misc) unsafe extern "win64" fn base100(this: *mut Facet) -> *mut Facet {
    base100_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_refs60(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    initialize100(this, refs, &CHAR60.slots)
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_loc60(
    this: *mut Facet,
    _loc: *const c_void,
    refs: usize,
) -> *mut Facet {
    char_ctor_refs60(this, refs)
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_refs<const OLD: bool>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if OLD {
        initialize100(this, refs, &CHAR100.slots)
    } else {
        initialize(this, refs, &CHAR110.slots)
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_loc<const OLD: bool>(
    this: *mut Facet,
    _loc: *const c_void,
    refs: usize,
) -> *mut Facet {
    char_ctor_refs::<OLD>(this, refs)
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor<const OLD: bool>(
    this: *mut Facet,
) -> *mut Facet {
    char_ctor_refs::<OLD>(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn init_wide<const OLD: bool>(
    this: *mut Facet,
    _loc: *const c_void,
) {
    if this.is_null() {
        return;
    }
    if OLD {
        ptr::addr_of_mut!((*this.cast::<Wide100>()).cvt).write_unaligned(loc::cvtvec());
    } else {
        legacy::getcvt_110(ptr::addr_of_mut!((*this.cast::<CodecvtW>()).cvt));
    }
}

unsafe fn build_wide<const V: u32>(
    this: *mut Facet,
    short: bool,
    ambient: bool,
    refs: usize,
) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    if V <= 100 {
        let table: &[Ptr] = match (V <= 80, short) {
            (true, _) if V == 60 => &SHORT60.slots,
            (true, true) => &SHORT80.slots,
            (true, false) => &WIDE80.slots,
            (false, true) => &SHORT100.slots,
            (false, false) => &WIDE100.slots,
        };
        initialize100(this, refs, table);
        if ambient {
            init_wide::<true>(this, null());
        } else {
            ptr::addr_of_mut!((*this.cast::<Wide100>()).cvt).write_unaligned(0);
        }
    } else {
        initialize(
            this,
            refs,
            if short {
                &SHORT110.slots
            } else {
                &WIDE110.slots
            },
        );
        if ambient {
            init_wide::<false>(this, null());
        } else {
            ptr::addr_of_mut!((*this.cast::<CodecvtW>()).cvt).write_unaligned(Cvtvec {
                page: 0,
                mb_cur_max: 1,
                is_clocale: 1,
                is_lead_byte: [0; 32],
            });
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor<const V: u32, const SHORT: bool>(
    this: *mut Facet,
) -> *mut Facet {
    build_wide::<V>(this, SHORT, false, 0)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_refs<const V: u32, const SHORT: bool>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    build_wide::<V>(this, SHORT, false, refs)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_loc<const V: u32, const SHORT: bool>(
    this: *mut Facet,
    _loc: *const c_void,
    refs: usize,
) -> *mut Facet {
    build_wide::<V>(this, SHORT, true, refs)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor_name<const V: u32>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    locale::with_locinfo(name, |_| build_wide::<V>(this, true, true, refs)).unwrap_or(null_mut())
}

// VC6's _Getcat takes no arguments. In VC8 the optional output slot is
// its only parameter. From VC9 a second parameter supplies the locale.
pub(in crate::misc) unsafe extern "win64" fn category60() -> usize {
    CTYPE
}

pub(in crate::misc) unsafe extern "win64" fn char_cat80(slot: *mut *const Facet) -> usize {
    allocate(slot, |p| char_ctor::<true>(p))
}

pub(in crate::misc) unsafe extern "win64" fn char_cat<const OLD: bool>(
    slot: *mut *const Facet,
    _src: *const c_void,
) -> usize {
    allocate(slot, |p| char_ctor::<OLD>(p))
}

unsafe fn name_of<const V: u32>(src: *const c_void) -> *const c_char {
    match V {
        60 => loc::Old::V60.locale_name(src.cast()),
        80 => loc::Old::V80.locale_name(src.cast()),
        90 => loc::Old::V90.locale_name(src.cast()),
        100 => loc::Old::V100.locale_name(src.cast()),
        _ => locale::locale_name(&loc::as_140(src.cast())),
    }
}

unsafe fn allocate_wide<const V: u32>(
    slot: *mut *const Facet,
    short: bool,
    src: *const c_void,
    ambient: bool,
) -> usize {
    let ctor = |p: *mut Facet| {
        if src.is_null() {
            return build_wide::<V>(p, short, ambient, 0);
        }
        // Only the ambient CRT state is observed while the named locale
        // is active. No old _Locinfo object is cast to a newer layout.
        locale::with_locinfo(name_of::<V>(src), |_| build_wide::<V>(p, short, true, 0))
            .unwrap_or(null_mut())
    };
    if V <= 100 {
        allocate(slot, |p: *mut Wide100| ctor(p.cast()).cast())
    } else {
        allocate(slot, |p: *mut CodecvtW| ctor(p.cast()).cast())
    }
}

pub(in crate::misc) unsafe extern "win64" fn wide_cat80<const SHORT: bool>(
    slot: *mut *const Facet,
) -> usize {
    allocate_wide::<80>(slot, SHORT, null(), false)
}

pub(in crate::misc) unsafe extern "win64" fn wide_cat<const V: u32, const SHORT: bool>(
    slot: *mut *const Facet,
    src: *const c_void,
) -> usize {
    allocate_wide::<V>(slot, SHORT, src, false)
}

pub(super) unsafe fn make<const V: u32>(
    kind: Kind,
    slot: *mut *const Facet,
    src: *const c_void,
) -> usize {
    match kind {
        Kind::Char if V == 60 => allocate(slot, |p| char_ctor_refs60(p, 0)),
        Kind::Char if V <= 100 => char_cat::<true>(slot, src),
        Kind::Char => char_cat::<false>(slot, src),
        _ => allocate_wide::<V>(slot, V == 60 || kind == Kind::Short, src, true),
    }
}

// VS 2012 and 2013 use the 14.x public slot numbers. Those public
// wrappers forward the state pointer opaquely to this DLL's own do_*
// implementations. Only the pre-2012 numbering needs separate dispatch.
pub(in crate::misc) unsafe extern "win64" fn maximum100(this: *const c_void) -> i32 {
    invoke(this, 2, [0; 7]).unwrap_or(0)
}
pub(in crate::misc) unsafe extern "win64" fn encoding100(this: *const c_void) -> i32 {
    invoke(this, 3, [0; 7]).unwrap_or(-1)
}
conversion!(char_input100, Facet, u8, u8, 4, u32);
conversion!(char_output100, Facet, u8, u8, 5, u32);
conversion!(wide_input100, Facet, u8, u16, 4, u32);
conversion!(wide_output100, Facet, u16, u8, 5, u32);

pub(in crate::misc) unsafe extern "win64" fn shift100(
    this: *const c_void,
    state: *mut u32,
    to: *mut u8,
    end: *mut u8,
    next: *mut *mut u8,
) -> i32 {
    invoke(
        this,
        6,
        [
            state as usize,
            to as usize,
            end as usize,
            next as usize,
            0,
            0,
            0,
        ],
    )
    .unwrap_or(ERROR)
}

pub(in crate::misc) unsafe extern "win64" fn length60<T>(
    this: *const c_void,
    state: *mut u32,
    from: *const T,
    end: *const T,
    max: usize,
) -> i32 {
    invoke(
        this,
        6,
        [state as usize, from as usize, end as usize, max, 0, 0, 0],
    )
    .unwrap_or(0)
}

pub(in crate::misc) unsafe extern "win64" fn do_length60(
    this: *const Facet,
    state: *mut u32,
    from: *const u16,
    end: *const u16,
    mut max: usize,
) -> i32 {
    if this.is_null() || state.is_null() {
        return 0;
    }
    let Some(total) = count(from, end) else {
        return 0;
    };
    let mut encoded = [0u8; wide::MB_LEN_MAX];
    let cvt = ptr::addr_of!((*this.cast::<Wide100>()).cvt);
    let mut used = 0;
    while max != 0 && used < total {
        let n = legacy::wcrtomb_100(
            encoded.as_mut_ptr(),
            from.add(used).read_unaligned(),
            state,
            cvt,
        );
        if n <= 0 || n as usize > max {
            break;
        }
        max -= n as usize;
        used += 1;
    }
    used as i32
}

pub(in crate::misc) unsafe extern "win64" fn length100(
    this: *const c_void,
    state: *const u32,
    from: *const u8,
    end: *const u8,
    max: usize,
) -> i32 {
    invoke(
        this,
        7,
        [state as usize, from as usize, end as usize, max, 0, 0, 0],
    )
    .unwrap_or(0)
}

pub(in crate::misc) unsafe extern "win64" fn wide_maximum(_this: *const c_void) -> i32 {
    wide::MB_LEN_MAX as i32
}

unsafe fn page<const OLD: bool>(this: *const Facet) -> u32 {
    if OLD {
        legacy::page100(ptr::addr_of!((*this.cast::<Wide100>()).cvt))
    } else {
        ptr::addr_of!((*this.cast::<CodecvtW>()).cvt.page).read_unaligned()
    }
}

pub(in crate::misc) unsafe extern "win64" fn do_input<const OLD: bool>(
    this: *const Facet,
    state: *mut u32,
    from: *const u8,
    end: *const u8,
    next: *mut *const u8,
    to: *mut u16,
    to_end: *mut u16,
    wrote: *mut *mut u16,
) -> i32 {
    convert(from, end, next, to, to_end, wrote, |buf| {
        if this.is_null() || state.is_null() {
            return ERROR;
        }
        let cp = page::<OLD>(this);
        while buf.remaining != 0 && buf.available != 0 {
            let saved = state.read_unaligned() != 0;
            match legacy::decode(cp, buf.dst, buf.src, buf.remaining, state) {
                -2 => {
                    // This version saved the lead byte in state.
                    buf.advance(1, 0);
                    return PARTIAL;
                }
                -1 => return ERROR,
                2 if !saved => buf.advance(2, 1),
                _ => buf.advance(1, 1),
            }
        }
        OK
    })
}

pub(in crate::misc) unsafe extern "win64" fn do_output<const OLD: bool>(
    this: *const Facet,
    _state: *mut u32,
    from: *const u16,
    end: *const u16,
    next: *mut *const u16,
    to: *mut u8,
    to_end: *mut u8,
    wrote: *mut *mut u8,
) -> i32 {
    convert(from, end, next, to, to_end, wrote, |buf| {
        if this.is_null() {
            return ERROR;
        }
        let cp = page::<OLD>(this);
        let mut bytes = [0; wide::MB_LEN_MAX];
        while buf.remaining != 0 && buf.available != 0 {
            let n = legacy::encode(cp, bytes.as_mut_ptr(), buf.src.read_unaligned());
            if n < 0 {
                return ERROR;
            }
            let n = n as usize;
            if n > buf.available {
                return PARTIAL;
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), buf.dst, n);
            buf.advance(1, n);
        }
        OK
    })
}

pub(in crate::misc) unsafe extern "win64" fn do_shift(
    _this: *const c_void,
    _state: *mut u32,
    to: *mut u8,
    _end: *mut u8,
    next: *mut *mut u8,
) -> i32 {
    finish_shift(to, next, OK)
}

pub(in crate::misc) unsafe extern "win64" fn do_length<const OLD: bool>(
    this: *const Facet,
    state: *const u32,
    from: *const u8,
    end: *const u8,
    max: usize,
) -> i32 {
    if this.is_null() || state.is_null() {
        return 0;
    }
    let Some(total) = count(from, end) else {
        return 0;
    };
    let cp = page::<OLD>(this);
    let mut local = state.read_unaligned();
    let mut read = 0;
    let mut units = 0;
    // Unlike the 14.x facet, count complete internal characters and
    // operate on a copy of the caller's four-byte conversion state.
    while read < total && units < max.min(i32::MAX as usize) {
        let saved = local != 0;
        let n = legacy::decode(cp, null_mut(), from.add(read), total - read, &mut local);
        if n < 0 {
            break;
        }
        read += if n == 2 && !saved { 2 } else { 1 };
        units += 1;
    }
    units as i32
}

// VC8 and VC9 basic_filebuf begins with a streambuf that has an extra
// mutex after the vptr. The cvt pointer immediately follows this base.
// A facet that never converts preserves the existing streambuf areas.
pub(in crate::misc) unsafe extern "win64" fn filebuf_initcvt<const V: u32>(
    buf: *mut BasicStreambuf,
    cvt: *const Facet,
) {
    if buf.is_null() || cvt.is_null() {
        return;
    }
    let noconv = legacy::always_100(cvt.cast()) != 0;
    crate::misc::msvcp140::filebuf::install_facet::<V>(buf, cvt, noconv);
}
