// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Before VS2012 a ctype facet used a 64-bit reference count, an LCID
//! instead of an allocated locale name, and an eight-byte _Cvtvec.
//! VS2005/2008 alone insert virtual _Do_widen_s and _Do_narrow_s methods.
//! The table field remains at +24, so the nonvirtual char classifiers can
//! share the newer entry points, but all virtual calls use the old slots.

use super::{
    char_do_narrow, char_do_narrow_ch, char_do_widen, char_do_widen_ch, count, deleting_dtor,
    field_ptr, heap, locale, nls, null, null_mut, offset_of, override_at, read_field, scan,
    size_of, transform, wide_do_is, wide_do_is_ch, write_field, AtomicPtr, CaseMap, Conversion,
    CtypeChar, Facet, LocaleId, Locinfo, MaybeUninit, Ordering, Ptr, Table, BASE_NAME, FACET_NAME,
    ID_CTYPE_D, ID_CTYPE_W,
};
use locale::{
    legacy::{as_140, cvtvec, facet100_ctor, facet100_dtor, getctype100, Ctype100, Old},
    Kind, ID_CTYPE_G,
};
use std::ffi::{c_char, c_void};

#[repr(C)]
pub(in crate::misc) struct Char {
    base: Facet,
    ctype: Ctype100,
}

#[repr(C)]
pub(in crate::misc) struct Wide {
    prefix: Char,
    cvt: u64,
}

const CTYPE: usize = offset_of!(Char, ctype);
const TABLE: usize = CTYPE + offset_of!(Ctype100, table);
const DEL: usize = CTYPE + offset_of!(Ctype100, delfl);

const _: () = {
    assert!(size_of::<Char>() == 40);
    assert!(size_of::<Wide>() == 48);
    assert!(offset_of!(Wide, cvt) == 40);
    assert!(TABLE == offset_of!(CtypeChar, table));
    assert!(DEL == 32);
};

pub(in crate::misc) static BASE_VTABLE: Table<1, 2> = Table::new(
    &raw const BASE_VTABLE,
    [BASE_NAME, FACET_NAME],
    [Ptr(base_delete as *const ())],
);

const fn char_slots<const N: usize>(checked: bool) -> [Ptr; N] {
    let mut slots = [Ptr(null()); N];
    slots[0] = Ptr(char_delete as *const ());
    slots[1] = Ptr(char_do_tolower as *const ());
    slots[2] = Ptr(char_do_tolower_ch as *const ());
    slots[3] = Ptr(char_do_toupper as *const ());
    slots[4] = Ptr(char_do_toupper_ch as *const ());
    slots[5] = Ptr(char_do_widen as *const ());
    slots[6] = Ptr(char_do_widen_ch as *const ());
    let n = if checked {
        slots[7] = Ptr(char_do_widen_s as *const ());
        slots[10] = Ptr(char_do_narrow_s as *const ());
        8
    } else {
        7
    };
    slots[n] = Ptr(char_do_narrow as *const ());
    slots[n + 1] = Ptr(char_do_narrow_ch as *const ());
    slots
}

const fn wide_slots<const N: usize>(old: Old) -> [Ptr; N] {
    let mut slots = [Ptr(null()); N];
    slots[0] = Ptr(wide_delete as *const ());
    slots[1] = Ptr(wide_do_is as *const ());
    slots[2] = Ptr(wide_do_is_ch as *const ());
    slots[3] = Ptr(wide_do_scan_is as *const ());
    slots[4] = Ptr(wide_do_scan_not as *const ());
    slots[5] = Ptr(wide_do_tolower as *const ());
    slots[6] = Ptr(wide_do_tolower_ch as *const ());
    slots[7] = Ptr(wide_do_toupper as *const ());
    slots[8] = Ptr(wide_do_toupper_ch as *const ());
    slots[9] = Ptr(wide_do_widen as *const ());
    slots[10] = Ptr(wide_do_widen_ch as *const ());
    let n = match old {
        Old::V80 => {
            slots[11] = Ptr(secure80::wide_do_widen_s as *const ());
            slots[14] = Ptr(secure80::wide_do_narrow_s as *const ());
            12
        }
        Old::V90 => {
            slots[11] = Ptr(secure90::wide_do_widen_s as *const ());
            slots[14] = Ptr(secure90::wide_do_narrow_s as *const ());
            12
        }
        Old::V60 | Old::V100 => 11,
    };
    slots[n] = Ptr(wide_do_narrow as *const ());
    slots[n + 1] = Ptr(wide_do_narrow_ch as *const ());
    slots
}

pub(in crate::misc) unsafe extern "win64" fn base_ctor_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if !facet100_ctor(this, refs).is_null() {
        write_field(this, 0, BASE_VTABLE.slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_ctor(this: *mut Facet) -> *mut Facet {
    base_ctor_refs(this, 0)
}

unsafe extern "win64" fn base_delete(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| facet100_dtor(p))
}

pub(in crate::misc) unsafe extern "win64" fn xran<const V: u32>() -> ! {
    super::super::legacy::exceptions::throw_out_of_range(V, c"out of range in ctype<T>".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn char_id_func() -> *const LocaleId {
    &ID_CTYPE_D
}
pub(in crate::misc) unsafe extern "win64" fn wide_id_func() -> *const LocaleId {
    &ID_CTYPE_W
}
pub(in crate::misc) unsafe extern "win64" fn short_id_func() -> *const LocaleId {
    &ID_CTYPE_G
}

// _Getctype on every _Locinfo generation reads the active CRT locale.
// The _Locinfo object itself is a lock and restoration record. No fields
// of a VS6, VS2005, VS2008 or VS2010 _Locinfo are read using a newer layout.
unsafe fn initialize(this: *mut Char, wide: bool) -> bool {
    if this.is_null() {
        return false;
    }
    let out = field_ptr::<_, Ctype100>(this, CTYPE);
    let ok = !getctype100(out).is_null();
    if !ok {
        out.write_unaligned(Ctype100 {
            handle: 0,
            page: 0,
            table: null_mut(),
            delfl: 0,
            padding: 0,
        });
    }
    if wide {
        write_field(this, offset_of!(Wide, cvt), cvtvec());
    }
    ok
}

pub(in crate::misc) unsafe extern "win64" fn char_init(this: *mut Char, _info: *const c_void) {
    initialize(this, false);
}
pub(in crate::misc) unsafe extern "win64" fn wide_init(this: *mut Wide, _info: *const c_void) {
    initialize(this.cast(), true);
}
pub(in crate::misc) unsafe extern "win64" fn char_tidy(this: *mut Char) {
    if !this.is_null() && read_field::<_, i32>(this, DEL) != 0 {
        let table = read_field(this, TABLE);
        write_field(this, DEL, 0i32);
        write_field(this, TABLE, null_mut::<i16>());
        heap::free(table);
    }
}
pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut Char) {
    char_tidy(this);
    facet100_dtor(this.cast());
}
unsafe extern "win64" fn char_delete(this: *mut Char, flags: u32) -> *mut Char {
    deleting_dtor(this, flags, |p| dtor(p))
}
unsafe extern "win64" fn wide_delete(this: *mut Wide, flags: u32) -> *mut Wide {
    deleting_dtor(this, flags, |p| dtor(p.cast()))
}

fn checked(old: Old) -> bool {
    matches!(old, Old::V80 | Old::V90)
}
fn slots(old: Old, kind: Kind) -> *const Ptr {
    match (old, kind) {
        (Old::V80, Kind::Char) => secure80::CHAR_VTABLE.slots.as_ptr(),
        (Old::V80, Kind::Wide) => secure80::WIDE_VTABLE.slots.as_ptr(),
        (Old::V80, Kind::Short) => secure80::SHORT_VTABLE.slots.as_ptr(),
        (Old::V90, Kind::Char) => secure90::CHAR_VTABLE.slots.as_ptr(),
        (Old::V90, Kind::Wide) => secure90::WIDE_VTABLE.slots.as_ptr(),
        (Old::V90, Kind::Short) => secure90::SHORT_VTABLE.slots.as_ptr(),
        (_, Kind::Char) => compact::CHAR_VTABLE.slots.as_ptr(),
        (_, Kind::Wide) => compact::WIDE_VTABLE.slots.as_ptr(),
        (_, Kind::Short) => compact::SHORT_VTABLE.slots.as_ptr(),
    }
}
unsafe fn construct(this: *mut Char, old: Old, kind: Kind, refs: usize) -> *mut Char {
    if base_ctor_refs(this.cast(), refs).is_null() {
        return null_mut();
    }
    write_field(this, 0, slots(old, kind));
    if !initialize(this, kind != Kind::Char) {
        facet100_dtor(this.cast());
        return null_mut();
    }
    this
}

unsafe fn named(
    this: *mut Char,
    old: Old,
    kind: Kind,
    name: *const c_char,
    refs: usize,
) -> *mut Char {
    if this.is_null() || name.is_null() {
        return null_mut();
    }
    let mut storage = MaybeUninit::<Locinfo>::uninit();
    let info = locale::locinfo_from(storage.as_mut_ptr().cast(), name);
    if info.is_null() {
        return null_mut();
    }
    let result = construct(this, old, kind, refs);
    locale::locinfo_destroy(info);
    result
}

unsafe fn from_table(
    this: *mut Char,
    old: Old,
    table: *const u16,
    delete: u8,
    refs: usize,
) -> *mut Char {
    if table.is_null() {
        return named(this, old, Kind::Char, c"C".as_ptr(), refs);
    }
    if !base_ctor_refs(this.cast(), refs).is_null() {
        write_field(this, 0, slots(old, Kind::Char));
        write_field(
            this,
            CTYPE,
            Ctype100 {
                handle: 0,
                page: 0,
                table: table.cast_mut().cast(),
                delfl: i32::from(delete != 0),
                padding: 0,
            },
        );
    }
    this
}

// VC6 has no output parameter and returns only the LC_CTYPE category.
pub(in crate::misc) extern "win64" fn cat60() -> usize {
    2
}

// The externally visible _Getcat on VS2005 has no locale argument and
// always selects the classic locale. A null internal _Makeloc argument
// instead means the new locale is already active.
pub(in crate::misc) unsafe fn getcat(
    old: Old,
    kind: Kind,
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        let size = if kind == Kind::Char {
            size_of::<Char>()
        } else {
            size_of::<Wide>()
        };
        let obj = heap::calloc(1, size).cast::<Char>();
        if !obj.is_null() {
            let result = if loc.is_null() {
                construct(obj, old, kind, 0)
            } else {
                named(obj, old, kind, old.locale_name(loc), 0)
            };
            if result.is_null() {
                heap::free(obj.cast());
            } else {
                out.write_unaligned(obj.cast());
            }
        }
    }
    2
}

pub(in crate::misc) unsafe fn getcat_110(
    kind: Kind,
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    let borrowed;
    let ptr = if loc.is_null() {
        null()
    } else {
        borrowed = as_140(loc);
        (&raw const borrowed).cast()
    };
    match kind {
        Kind::Char => super::char_getcat(out, ptr),
        Kind::Wide => super::wide_getcat(out, ptr),
        Kind::Short => super::short_getcat(out, ptr),
    }
}

macro_rules! category {
    ($kind:ident,$f80:ident,$f90:ident,$f100:ident,$f110:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $f80(out: *mut *const Facet) -> usize {
            getcat(Old::V80, Kind::$kind, out, &0usize)
        }
        pub(in crate::misc) unsafe extern "win64" fn $f90(
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            getcat(Old::V90, Kind::$kind, out, loc)
        }
        pub(in crate::misc) unsafe extern "win64" fn $f100(
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            getcat(Old::V100, Kind::$kind, out, loc)
        }
        pub(in crate::misc) unsafe extern "win64" fn $f110(
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            getcat_110(Kind::$kind, out, loc)
        }
    };
}
category!(Char, char_cat80, char_cat90, char_cat100, char_cat110);
category!(Wide, wide_cat80, wide_cat90, wide_cat100, wide_cat110);
category!(Short, short_cat80, short_cat90, short_cat100, short_cat110);

unsafe fn use_facet(old: Old, loc: *const usize, kind: Kind) -> *const Facet {
    // A process-lifetime classic fallback per DLL and specialization. Do
    // not hold the locale lock across construction or losing a cache race.
    static CACHE: [[AtomicPtr<Facet>; 3]; 4] =
        [const { [const { AtomicPtr::new(null_mut()) }; 3] }; 4];
    let (id, kind_index) = match kind {
        Kind::Char => (&ID_CTYPE_D, 0),
        Kind::Wide => (&ID_CTYPE_W, 1),
        Kind::Short => (&ID_CTYPE_G, 2),
    };
    let supplied = old.locale_getfacet(loc, locale::id_value(id.0.get().cast()));
    if !supplied.is_null() {
        return supplied;
    }
    let dll = match old {
        Old::V60 => 0,
        Old::V80 => 1,
        Old::V90 => 2,
        Old::V100 => 3,
    };
    let slot = &CACHE[dll][kind_index];
    let cached = slot.load(Ordering::Acquire);
    if !cached.is_null() {
        return cached;
    }
    let mut facet = null();
    getcat(old, kind, &mut facet, loc);
    if facet.is_null() {
        return null();
    }
    let obj = facet.cast_mut();
    write_field(obj, 8, 1usize);
    match slot.compare_exchange(null_mut(), obj, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => obj,
        Err(winner) => {
            dtor(obj.cast());
            heap::free(obj.cast());
            winner
        }
    }
}

pub(in crate::misc) unsafe fn use_char_facet(old: Old, loc: *const usize) -> *const Char {
    use_facet(old, loc, Kind::Char).cast()
}
pub(in crate::misc) unsafe fn use_wide_facet(
    old: Old,
    loc: *const usize,
    short: bool,
) -> *const Wide {
    use_facet(old, loc, if short { Kind::Short } else { Kind::Wide }).cast()
}

// Compare the actual slot, including slots copied into a derived vtable.
// The five post-this arguments of _Narrow_s include both destination and
// capacity in stack slots, so the callback cannot use a four-slot bridge.
macro_rules! dispatch {
    ($this:ident, $slot:expr, $default:ident($($arg:ident),*)) => {
        if let Some(addr) = override_at($this, $slot, $default as *const ()) {
            let [a,b,c,d,e,..]=[$($arg as u64,)*0,0,0,0,0];
            crate::call_guest8(addr, $this as u64, a,b,c,d,e,0,0) as _
        } else {
            $default($this.cast(), $($arg),*)
        }
    };
}

unsafe fn mapping<T>(this: *const T, upper: bool) -> CaseMap {
    let (handle, page) = if this.is_null() {
        (0, 0)
    } else {
        (
            read_field(this, CTYPE),
            read_field(this, CTYPE + offset_of!(Ctype100, page)),
        )
    };
    let locale = if handle == 0 || page == 0 {
        String::new()
    } else {
        nls::resolve_lcid(handle)
            .map(|l| l.icu_id)
            .unwrap_or_default()
    };
    CaseMap {
        page,
        locale,
        upper,
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_do_tolower_ch(this: *const Char, ch: u8) -> u8 {
    mapping(this, false).byte(ch)
}
pub(in crate::misc) unsafe extern "win64" fn char_do_toupper_ch(this: *const Char, ch: u8) -> u8 {
    mapping(this, true).byte(ch)
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_tolower_ch(this: *const Wide, ch: u16) -> u16 {
    mapping(this, false).wide(ch)
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_toupper_ch(this: *const Wide, ch: u16) -> u16 {
    mapping(this, true).wide(ch)
}
pub(in crate::misc) unsafe extern "win64" fn char_tolower_ch(this: *const Char, ch: u8) -> u8 {
    dispatch!(this, 2, char_do_tolower_ch(ch))
}
pub(in crate::misc) unsafe extern "win64" fn char_toupper_ch(this: *const Char, ch: u8) -> u8 {
    dispatch!(this, 4, char_do_toupper_ch(ch))
}
pub(in crate::misc) unsafe extern "win64" fn wide_tolower_ch(this: *const Wide, ch: u16) -> u16 {
    dispatch!(this, 6, wide_do_tolower_ch(ch))
}
pub(in crate::misc) unsafe extern "win64" fn wide_toupper_ch(this: *const Wide, ch: u16) -> u16 {
    dispatch!(this, 8, wide_do_toupper_ch(ch))
}

macro_rules! case_range {
    ($method:ident, $base:ident, $slot:literal, $obj:ty, $unit:ty, $convert:ident, $upper:expr) => {
        pub(in crate::misc) unsafe extern "win64" fn $base(
            this: *const $obj,
            first: *mut $unit,
            last: *const $unit,
        ) -> *const $unit {
            let map = mapping(this, $upper);
            transform(first, last, first, |ch| map.$convert(ch))
        }
        pub(in crate::misc) unsafe extern "win64" fn $method(
            this: *const $obj,
            first: *mut $unit,
            last: *const $unit,
        ) -> *const $unit {
            dispatch!(this, $slot, $base(first, last))
        }
    };
}
case_range!(char_tolower, char_do_tolower, 1, Char, u8, byte, false);
case_range!(char_toupper, char_do_toupper, 3, Char, u8, byte, true);
case_range!(wide_tolower, wide_do_tolower, 5, Wide, u16, wide, false);
case_range!(wide_toupper, wide_do_toupper, 7, Wide, u16, wide, true);

pub(in crate::misc) unsafe extern "win64" fn wide_is(
    this: *const Wide,
    first: *const u16,
    last: *const u16,
    dest: *mut u16,
) -> *const u16 {
    dispatch!(this, 1, wide_do_is(first, last, dest))
}
pub(in crate::misc) unsafe extern "win64" fn wide_is_ch(
    this: *const Wide,
    mask: u16,
    ch: u16,
) -> u8 {
    dispatch!(this, 2, wide_do_is_ch(mask, ch))
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_scan_is(
    this: *const Wide,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    scan(first, last, true, |ch| wide_is_ch(this, mask, ch) != 0)
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_scan_not(
    this: *const Wide,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    scan(first, last, false, |ch| wide_is_ch(this, mask, ch) != 0)
}
pub(in crate::misc) unsafe extern "win64" fn wide_scan_is(
    this: *const Wide,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 3, wide_do_scan_is(mask, first, last))
}
pub(in crate::misc) unsafe extern "win64" fn wide_scan_not(
    this: *const Wide,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 4, wide_do_scan_not(mask, first, last))
}

unsafe fn conversion(this: *const Wide) -> Conversion {
    Conversion::Legacy(if this.is_null() {
        null()
    } else {
        std::ptr::addr_of!((*this).cvt)
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_widen_ch(this: *const Wide, ch: u8) -> u16 {
    conversion(this).widen(ch)
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_widen(
    this: *const Wide,
    first: *const u8,
    last: *const u8,
    dest: *mut u16,
) -> *const u8 {
    let cvt = conversion(this);
    transform(first, last, dest, |ch| cvt.widen(ch))
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_narrow_ch(
    this: *const Wide,
    ch: u16,
    default: u8,
) -> u8 {
    conversion(this).narrow(ch, default)
}
pub(in crate::misc) unsafe extern "win64" fn wide_do_narrow(
    this: *const Wide,
    first: *const u16,
    last: *const u16,
    default: u8,
    dest: *mut u8,
) -> *const u16 {
    let cvt = conversion(this);
    transform(first, last, dest, |ch| cvt.narrow(ch, default))
}

pub(in crate::misc) unsafe extern "win64" fn char_widen_ch(this: *const Char, ch: u8) -> u8 {
    dispatch!(this, 6, char_do_widen_ch(ch))
}
pub(in crate::misc) unsafe extern "win64" fn char_widen(
    this: *const Char,
    first: *const u8,
    last: *const u8,
    dest: *mut u8,
) -> *const u8 {
    dispatch!(this, 5, char_do_widen(first, last, dest))
}
pub(in crate::misc) unsafe extern "win64" fn wide_widen_ch(this: *const Wide, ch: u8) -> u16 {
    dispatch!(this, 10, wide_do_widen_ch(ch))
}
pub(in crate::misc) unsafe extern "win64" fn wide_widen(
    this: *const Wide,
    first: *const u8,
    last: *const u8,
    dest: *mut u16,
) -> *const u8 {
    dispatch!(this, 9, wide_do_widen(first, last, dest))
}

pub(in crate::misc) unsafe fn char_narrow_ch(
    old: Old,
    this: *const Char,
    ch: u8,
    default: u8,
) -> u8 {
    dispatch!(
        this,
        if checked(old) { 9 } else { 8 },
        char_do_narrow_ch(ch, default)
    )
}
pub(in crate::misc) unsafe fn wide_narrow_ch(
    old: Old,
    this: *const Wide,
    ch: u16,
    default: u8,
) -> u8 {
    dispatch!(
        this,
        if checked(old) { 13 } else { 12 },
        wide_do_narrow_ch(ch, default)
    )
}

pub(in crate::misc) unsafe extern "win64" fn char_do_widen_s(
    _this: *const Char,
    first: *const u8,
    last: *const u8,
    dest: *mut u8,
    capacity: usize,
) -> *const u8 {
    let Some(n) = count(first, last) else {
        return null();
    };
    crate::ucrt::string::memcpy_s(dest.cast(), capacity, first.cast(), n);
    last
}
pub(in crate::misc) unsafe extern "win64" fn char_do_narrow_s(
    this: *const Char,
    first: *const u8,
    last: *const u8,
    _default: u8,
    dest: *mut u8,
    capacity: usize,
) -> *const u8 {
    char_do_widen_s(this, first, last, dest, capacity)
}
pub(in crate::misc) unsafe extern "win64" fn char_widen_s(
    this: *const Char,
    first: *const u8,
    last: *const u8,
    dest: *mut u8,
    capacity: usize,
) -> *const u8 {
    dispatch!(this, 7, char_do_widen_s(first, last, dest, capacity))
}
pub(in crate::misc) unsafe extern "win64" fn char_narrow_s(
    this: *const Char,
    first: *const u8,
    last: *const u8,
    default: u8,
    dest: *mut u8,
    capacity: usize,
) -> *const u8 {
    dispatch!(
        this,
        10,
        char_do_narrow_s(first, last, default, dest, capacity)
    )
}
// VC8 and VC9 have the same slot order but throw out_of_range with
// version-specific exception metadata and copy/destroy helpers.
macro_rules! checked_methods {
    (false, $version:ident) => {};
    (true, $version:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn short_ctor_name(
            this: *mut Wide,
            name: *const c_char,
            refs: usize,
        ) -> *mut Wide {
            named(this.cast(), Old::$version, Kind::Short, name, refs).cast()
        }

        pub(in crate::misc) unsafe extern "win64" fn wide_do_widen_s(
            this: *const Wide,
            first: *const u8,
            last: *const u8,
            dest: *mut u16,
            capacity: usize,
        ) -> *const u8 {
            let Some(n) = count(first, last) else {
                return null();
            };
            if n > capacity {
                xran::<{ Old::$version as u32 }>();
            }
            wide_do_widen(this, first, last, dest)
        }
        pub(in crate::misc) unsafe extern "win64" fn wide_do_narrow_s(
            this: *const Wide,
            first: *const u16,
            last: *const u16,
            default: u8,
            dest: *mut u8,
            capacity: usize,
        ) -> *const u16 {
            let Some(n) = count(first, last) else {
                return null();
            };
            if n > capacity {
                xran::<{ Old::$version as u32 }>();
            }
            wide_do_narrow(this, first, last, default, dest)
        }
        pub(in crate::misc) unsafe extern "win64" fn wide_widen_s(
            this: *const Wide,
            first: *const u8,
            last: *const u8,
            dest: *mut u16,
            capacity: usize,
        ) -> *const u8 {
            dispatch!(this, 11, wide_do_widen_s(first, last, dest, capacity))
        }
        pub(in crate::misc) unsafe extern "win64" fn wide_narrow_s(
            this: *const Wide,
            first: *const u16,
            last: *const u16,
            default: u8,
            dest: *mut u8,
            capacity: usize,
        ) -> *const u16 {
            dispatch!(
                this,
                14,
                wide_do_narrow_s(first, last, default, dest, capacity)
            )
        }
    };
}

// VS6 and VS2010 share a compact table with no secure virtuals.
macro_rules! family {
    ($module:ident,$checked:tt,$char_len:literal,$wide_len:literal,$version:ident) => {
        pub(in crate::misc) mod $module {
            use super::*;
            checked_methods!($checked, $version);
            pub(in crate::misc) static CHAR_VTABLE: Table<$char_len, 3> = Table::new(
                &raw const CHAR_VTABLE,
                [b".?AV?$ctype@D@std@@", BASE_NAME, FACET_NAME],
                char_slots($checked),
            );
            pub(in crate::misc) static WIDE_VTABLE: Table<$wide_len, 3> = Table::new(
                &raw const WIDE_VTABLE,
                [b".?AV?$ctype@_W@std@@", BASE_NAME, FACET_NAME],
                wide_slots(Old::$version),
            );
            pub(in crate::misc) static SHORT_VTABLE: Table<$wide_len, 3> = Table::new(
                &raw const SHORT_VTABLE,
                [b".?AV?$ctype@G@std@@", BASE_NAME, FACET_NAME],
                wide_slots(Old::$version),
            );

            pub(in crate::misc) unsafe extern "win64" fn char_ctor_table(
                this: *mut Char,
                table: *const u16,
                delete: u8,
                refs: usize,
            ) -> *mut Char {
                from_table(this, Old::$version, table, delete, refs)
            }
            pub(in crate::misc) unsafe extern "win64" fn char_ctor_locinfo(
                this: *mut Char,
                _info: *const c_void,
                refs: usize,
            ) -> *mut Char {
                construct(this, Old::$version, Kind::Char, refs)
            }
            pub(in crate::misc) unsafe extern "win64" fn wide_ctor_locinfo(
                this: *mut Wide,
                _info: *const c_void,
                refs: usize,
            ) -> *mut Wide {
                construct(this.cast(), Old::$version, Kind::Wide, refs).cast()
            }
            pub(in crate::misc) unsafe extern "win64" fn short_ctor_locinfo(
                this: *mut Wide,
                _info: *const c_void,
                refs: usize,
            ) -> *mut Wide {
                construct(this.cast(), Old::$version, Kind::Short, refs).cast()
            }
            pub(in crate::misc) unsafe extern "win64" fn wide_ctor_refs(
                this: *mut Wide,
                refs: usize,
            ) -> *mut Wide {
                named(this.cast(), Old::$version, Kind::Wide, c"C".as_ptr(), refs).cast()
            }
            pub(in crate::misc) unsafe extern "win64" fn short_ctor_refs(
                this: *mut Wide,
                refs: usize,
            ) -> *mut Wide {
                named(this.cast(), Old::$version, Kind::Short, c"C".as_ptr(), refs).cast()
            }
            pub(in crate::misc) unsafe extern "win64" fn char_ctor(this: *mut Char) -> *mut Char {
                char_ctor_table(this, null(), 0, 0)
            }
            pub(in crate::misc) unsafe extern "win64" fn wide_ctor(this: *mut Wide) -> *mut Wide {
                wide_ctor_refs(this, 0)
            }
            pub(in crate::misc) unsafe extern "win64" fn short_ctor(this: *mut Wide) -> *mut Wide {
                short_ctor_refs(this, 0)
            }
            pub(in crate::misc) unsafe extern "win64" fn char_narrow_ch(
                this: *const Char,
                ch: u8,
                default: u8,
            ) -> u8 {
                super::char_narrow_ch(Old::$version, this, ch, default)
            }
            pub(in crate::misc) unsafe extern "win64" fn wide_narrow_ch(
                this: *const Wide,
                ch: u16,
                default: u8,
            ) -> u8 {
                super::wide_narrow_ch(Old::$version, this, ch, default)
            }
            pub(in crate::misc) unsafe extern "win64" fn char_narrow(
                this: *const Char,
                first: *const u8,
                last: *const u8,
                default: u8,
                dest: *mut u8,
            ) -> *const u8 {
                dispatch!(
                    this,
                    if $checked { 8 } else { 7 },
                    char_do_narrow(first, last, default, dest)
                )
            }
            pub(in crate::misc) unsafe extern "win64" fn wide_narrow(
                this: *const Wide,
                first: *const u16,
                last: *const u16,
                default: u8,
                dest: *mut u8,
            ) -> *const u16 {
                dispatch!(
                    this,
                    if $checked { 12 } else { 11 },
                    wide_do_narrow(first, last, default, dest)
                )
            }
        }
    };
}

family!(compact, false, 9, 13, V100);
family!(secure80, true, 11, 15, V80);
family!(secure90, true, 11, 15, V90);

pub(in crate::misc) fn register_static_vtables() {
    for slots in [
        BASE_VTABLE.slots.as_slice(),
        compact::CHAR_VTABLE.slots.as_slice(),
        compact::WIDE_VTABLE.slots.as_slice(),
        compact::SHORT_VTABLE.slots.as_slice(),
        secure80::CHAR_VTABLE.slots.as_slice(),
        secure80::WIDE_VTABLE.slots.as_slice(),
        secure80::SHORT_VTABLE.slots.as_slice(),
        secure90::CHAR_VTABLE.slots.as_slice(),
        secure90::WIDE_VTABLE.slots.as_slice(),
        secure90::SHORT_VTABLE.slots.as_slice(),
    ] {
        super::super::rtti::register_slots(slots);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{misc, Export};
    use std::mem::transmute;

    const DLLS: [(u32, &[Export]); 6] = [
        (60, misc::msvcp60::EXTRA_EXPORTS),
        (80, misc::msvcp80::EXTRA_EXPORTS),
        (90, misc::msvcp90::EXTRA_EXPORTS),
        (100, misc::msvcp100::EXTRA_EXPORTS),
        (110, misc::msvcp110::EXTRA_EXPORTS),
        (120, misc::msvcp120::EXTRA_EXPORTS),
    ];

    fn lookup(table: &[Export], name: &str) -> *const () {
        let mut matches = table.iter().filter(|e| e.name == name);
        let p = matches
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!p.is_null() && matches.next().is_none(), "{name}");
        p
    }

    #[test]
    fn legacy_char_layout_refwidth_and_table_classifiers() {
        unsafe {
            for (version, table) in DLLS {
                let f = |name| lookup(table, name);
                let ctor: unsafe extern "win64" fn(
                    *mut c_void,
                    *const u16,
                    u8,
                    usize,
                ) -> *mut c_void = transmute(f("??0?$ctype@D@std@@QEAA@PEBF_N_K@Z"));
                let classify: unsafe extern "win64" fn(*const c_void, u16, u8) -> u8 =
                    transmute(f("?is@?$ctype@D@std@@QEBA_NFD@Z"));
                let lower: unsafe extern "win64" fn(*const c_void, u8) -> u8 =
                    transmute(f("?tolower@?$ctype@D@std@@QEBADD@Z"));
                let range: unsafe extern "win64" fn(
                    *const c_void,
                    *mut u8,
                    *const u8,
                ) -> *const u8 = transmute(f("?tolower@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z"));
                let destroy: unsafe extern "win64" fn(*mut c_void) =
                    transmute(f(if version == 60 {
                        "??1?$ctype@D@std@@UEAA@XZ"
                    } else {
                        "??1?$ctype@D@std@@MEAA@XZ"
                    }));
                let mut bytes = [0x5au8; 50];
                let obj = bytes.as_mut_ptr().add(1).cast::<c_void>();
                let mut masks = [0u64; 65];
                let classes = masks.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                classes.add(0xff).write_unaligned(0x1234);
                let refs = 0x1_0000_0007usize;
                assert_eq!(ctor(obj, classes, 0, refs), obj);
                assert_eq!(
                    read_field::<_, usize>(obj, 8),
                    if version >= 110 { 7 } else { refs }
                );
                assert_eq!(
                    read_field::<_, *const ()>(obj, 0),
                    f("??_7?$ctype@D@std@@6B@")
                );
                assert_eq!(classify(obj, 0x1000, 0xff), 1);
                assert_eq!(classify(obj, 1, 0xff), 0);
                assert_eq!(lower(obj, b'A'), b'a');
                let mut data = *b"ABC";
                let start = data.as_mut_ptr();
                assert_eq!(range(obj, start, start.add(2)), start.add(2));
                assert_eq!(data, *b"abC");
                assert!(range(obj, start.add(1), start).is_null());
                destroy(obj);
                assert_eq!(classes.add(255).read_unaligned(), 0x1234);
                let size = if version >= 110 { 48 } else { 40 };
                assert_eq!((bytes[0], bytes[size + 1]), (0x5a, 0x5a));
            }
        }
    }

    #[test]
    fn category_overloads_allocate_the_matching_legacy_object_and_virtuals() {
        unsafe {
            for tag in ["D", "G"] {
                let category: extern "win64" fn() -> usize = transmute(lookup(
                    DLLS[0].1,
                    &format!("?_Getcat@?$ctype@{tag}@std@@SA_KXZ"),
                ));
                assert_eq!(category(), 2);
            }
            for (version, exports) in DLLS.into_iter().skip(1) {
                let f = |name: &str| lookup(exports, name);
                let mut loc = [0u8; 9];
                let loc = loc.as_mut_ptr().add(1).cast::<usize>();
                let mut result = [0u64; 2];
                let out = result
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(1)
                    .cast::<*const Facet>();
                for ch in ["D", "_W"] {
                    out.write_unaligned(null());
                    if version == 80 {
                        let cat: unsafe extern "win64" fn(*mut *const Facet) -> usize =
                            transmute(f(&format!(
                                "?_Getcat@?$ctype@{ch}@std@@SA_KPEAPEBVfacet@locale@2@@Z"
                            )));
                        assert_eq!(cat(out), 2);
                    } else {
                        let cat: unsafe extern "win64" fn(
                            *mut *const Facet,
                            *const usize,
                        ) -> usize = transmute(f(&format!(
                            "?_Getcat@?$ctype@{ch}@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z"
                        )));
                        assert_eq!(cat(out, loc), 2);
                        let same = out.read_unaligned();
                        assert_eq!(cat(out, loc), 2);
                        assert_eq!(out.read_unaligned(), same);
                    }
                    let obj = out.read_unaligned().cast_mut();
                    assert!(!obj.is_null());
                    assert_eq!(read_field::<_, usize>(obj, 8), 0);
                    assert_eq!(
                        read_field::<_, *const ()>(obj, 0),
                        f(&format!("??_7?$ctype@{ch}@std@@6B@"))
                    );
                    if ch == "D" {
                        if version < 110 {
                            char_delete(obj.cast(), 1);
                        } else {
                            super::super::char_deleting_dtor(obj.cast(), 1);
                        }
                        continue;
                    }
                    let widen: unsafe extern "win64" fn(*const Facet, u8) -> u16 =
                        transmute(f("?widen@?$ctype@_W@std@@QEBA_WD@Z"));
                    let upper: unsafe extern "win64" fn(
                        *const Facet,
                        *mut u16,
                        *const u16,
                    ) -> *const u16 =
                        transmute(f("?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z"));
                    assert_eq!(widen(obj, 0xe9), 0xe9);
                    let mut text = [0x5a, b'a', 0, b'z', 0, 0x5a];
                    let first = text.as_mut_ptr().add(1).cast::<u16>();
                    assert_eq!(upper(obj, first, first.add(2)), first.add(2));
                    assert_eq!(text, [0x5a, b'A', 0, b'Z', 0, 0x5a]);
                    if version < 110 {
                        write_field(obj, offset_of!(Wide, cvt), 1252u64 << 32);
                        assert_eq!(widen(obj, 0x80), 0x20ac);
                        wide_delete(obj.cast(), 1);
                    } else {
                        super::super::wide_deleting_dtor(obj.cast(), 1);
                    }
                }
            }
        }
    }

    unsafe extern "win64" fn override_narrow(
        _obj: u64,
        ch: u64,
        default: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if ch == 0x2603 && default == b'?' as u64 {
            b'!' as u64
        } else {
            0
        }
    }

    #[test]
    fn secure_virtuals_shift_only_the_narrow_slots() {
        unsafe {
            for (version, exports) in DLLS.into_iter().take(4) {
                let f = |name| lookup(exports, name);
                let ctor: unsafe extern "win64" fn(*mut Wide, usize) -> *mut Wide =
                    transmute(f("??0?$ctype@G@std@@QEAA@_K@Z"));
                let narrow: unsafe extern "win64" fn(*const Wide, u16, u8) -> u8 =
                    transmute(f("?narrow@?$ctype@G@std@@QEBADGD@Z"));
                let mut data = [0x5au8; 50];
                let obj = data.as_mut_ptr().add(1).cast::<Wide>();
                assert_eq!(ctor(obj, 4), obj);
                let mut slots = [Ptr(null()); 15];
                let secure = matches!(version, 80 | 90);
                let n = if secure { 15 } else { 13 };
                let source = read_field::<_, *const Ptr>(obj, 0);
                assert_eq!(source.cast::<()>(), f("??_7?$ctype@G@std@@6B@"));
                for (i, dst) in slots.iter_mut().enumerate().take(n) {
                    *dst = source.add(i).read_unaligned();
                    assert!(!dst.0.is_null());
                }
                if secure {
                    assert_eq!(
                        slots[11].0,
                        f("?_Do_widen_s@?$ctype@G@std@@MEBAPEBDPEBD0PEAG_K@Z")
                    );
                    assert_eq!(
                        slots[14].0,
                        f("?_Do_narrow_s@?$ctype@G@std@@MEBAPEBGPEBG0DPEAD_K@Z")
                    );
                    let raise = f("?_Xran@ctype_base@std@@KAXXZ");
                    assert_eq!(
                        raise,
                        if version == 80 {
                            xran::<80> as *const ()
                        } else {
                            xran::<90> as *const ()
                        }
                    );
                    let widen_s: unsafe extern "win64" fn(
                        *const Wide,
                        *const u8,
                        *const u8,
                        *mut u16,
                        usize,
                    ) -> *const u8 = transmute(f("?_Widen_s@?$ctype@G@std@@QEBAPEBDPEBD0PEAG_K@Z"));
                    let narrow_s: unsafe extern "win64" fn(
                        *const Wide,
                        *const u16,
                        *const u16,
                        u8,
                        *mut u8,
                        usize,
                    ) -> *const u16 =
                        transmute(f("?_Narrow_s@?$ctype@G@std@@QEBAPEBGPEBG0DPEAD_K@Z"));
                    let first = b"aB".as_ptr();
                    let mut dest = [0x5au8; 6];
                    let p = dest.as_mut_ptr().add(1).cast::<u16>();
                    assert_eq!(widen_s(obj, first, first.add(2), p, 2), first.add(2));
                    assert_eq!(dest, [0x5a, b'a', 0, b'B', 0, 0x5a]);
                    p.add(1).write_unaligned(0x2603);
                    let mut result = [0u8; 3];
                    assert_eq!(
                        narrow_s(obj, p, p.add(2), b'?', result.as_mut_ptr(), 2),
                        p.add(2)
                    );
                    assert_eq!(result, [b'a', b'?', 0]);
                }
                slots[if secure { 13 } else { 12 }] = Ptr(override_narrow as *const ());
                write_field(obj, 0, slots.as_ptr());
                assert_eq!(narrow(obj, 0x2603, b'?'), b'!');
                wide_delete(obj, 0);
                assert_eq!((data[0], data[49]), (0x5a, 0x5a));
            }
        }
    }
}
