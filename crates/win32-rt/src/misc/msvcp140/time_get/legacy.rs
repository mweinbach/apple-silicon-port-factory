// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Pre-VS2015 time_get entries. VS2012/2013 have the modern facet with a
//! one-pointer locale. Older versions lack the virtual reference operations
//! and store the LCID and page in place of the 44-byte conversion vector.

use super::*;
use crate::kernel32::string::decode_cp_to_utf16_strict;
use crate::misc::msvcp140::rtti::register_slots;

#[repr(C)]
pub(super) struct TimeGet110 {
    facet: Facet,
    days: *mut c_void,
    months: *mut c_void,
    order: i32,
    cvt: Cvtvec,
}

pub(super) const ORDER_OFFSET: usize = offset_of!(TimeGet110, order);
pub(super) const CVT_OFFSET: usize = offset_of!(TimeGet110, cvt);

#[repr(C)]
pub(super) struct TimeGet100 {
    facet: Facet,
    days: *mut c_void,
    months: *mut c_void,
    order: i32,
    cvt: [u32; 2],
}

const _: () = {
    assert!(size_of::<TimeGet100>() == 0x30);
    assert!(offset_of!(TimeGet100, days) == offset_of!(TimeGet, days));
    assert!(offset_of!(TimeGet100, months) == offset_of!(TimeGet, months));
    assert!(size_of::<TimeGet110>() == 0x50);
    assert!(offset_of!(TimeGet110, days) == offset_of!(TimeGet, days));
    assert!(offset_of!(TimeGet110, months) == offset_of!(TimeGet, months));
    assert!(ORDER_OFFSET == 0x20 && offset_of!(TimeGet100, order) == ORDER_OFFSET);
    assert!(CVT_OFFSET == 0x24 && offset_of!(TimeGet100, cvt) == CVT_OFFSET);
};

// Before VS2012 _Locinfo has no wide day/month accessors. Construct the
// facet from the same active narrow tables as _Getdays/_Getmonths, using
// the captured conversion page. The source allocation is always consumed.
pub(super) unsafe fn names(kind: Kind, text: *mut u8, page: u32) -> *mut c_void {
    if text.is_null() || kind == Kind::Char {
        return text.cast();
    }
    let bytes = read_ansi_bytes_z(text, DEFAULT_MAX_STR_LEN);
    heap::free(text.cast());
    let Ok(mut units) = decode_cp_to_utf16_strict(page, &bytes, false) else {
        return null_mut();
    };
    units.push(0);
    _wcsdup(units.as_ptr()).cast()
}

pub(super) unsafe fn initialize(this: *mut TimeGet, kind: Kind) -> bool {
    let cvt = locale::legacy::cvtvec();
    let page = (cvt >> 32) as u32;
    let days = names(kind, time::_Getdays(), page);
    let months = names(kind, time::_Getmonths(), page);
    write_field(this, offset_of!(TimeGet100, days), days);
    write_field(this, offset_of!(TimeGet100, months), months);
    write_field(
        this,
        offset_of!(TimeGet100, order),
        locale::locinfo_dateorder(null()),
    );
    write_field(this, offset_of!(TimeGet100, cvt), cvt);
    if days.is_null() || months.is_null() {
        tidy(this);
        return false;
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn tidy(this: *mut TimeGet) {
    if !this.is_null() {
        for offset in [offset_of!(TimeGet110, days), offset_of!(TimeGet110, months)] {
            let p = read_field(this, offset);
            write_field(this, offset, null_mut::<c_void>());
            heap::free(p);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut TimeGet) {
    tidy(this);
    facet_dtor(this.cast());
}

unsafe extern "win64" fn delete110(this: *mut TimeGet110, flags: u32) -> *mut TimeGet110 {
    deleting_dtor(this, flags, |p| dtor(p.cast()))
}

pub(in crate::misc) unsafe extern "win64" fn do_date_order(this: *const TimeGet) -> i32 {
    if this.is_null() {
        0
    } else {
        read_field(this, ORDER_OFFSET)
    }
}

pub(in crate::misc) unsafe extern "win64" fn date_order(this: *const TimeGet) -> i32 {
    invoke_order(this, ORDER, do_date_order)
}

pub(in crate::misc) unsafe extern "win64" fn old_dtor(this: *mut TimeGet) {
    tidy(this);
    locale::legacy::facet100_dtor(this.cast());
}

unsafe extern "win64" fn old_delete(this: *mut TimeGet100, flags: u32) -> *mut TimeGet100 {
    deleting_dtor(this, flags, |p| old_dtor(p.cast()))
}

pub(in crate::misc) unsafe extern "win64" fn old_date_order(this: *const TimeGet) -> i32 {
    invoke_order(this, 1, do_date_order)
}

macro_rules! old_specialization {
    ($module:ident, $kind:ident, $name:ident, $version:ident, $size:literal $(, $unit:ty, $field:ident)?) => {
        pub(in crate::misc) mod $module {
            use super::*;
            pub(in crate::misc) static VTABLE: Table<$size,3> = Table::new(
                &raw const VTABLE,
                [$name,b".?AUtime_base@std@@",b".?AVfacet@locale@std@@"],
                [
                    Ptr(old_delete as *const ()),
                    Ptr(do_date_order as *const ()),
                    Ptr(do_get_time as *const ()),
                    Ptr(do_get_date as *const ()),
                    Ptr(do_get_weekday as *const ()),
                    Ptr(do_get_monthname as *const ()),
                    Ptr(do_get_year as *const ()),
                    $(Ptr($field as *const ()),)?
                ],
            );
            pub(super) const VARIANT:Variant=Variant {
                kind:Kind::$kind,
                abi:Abi::Old(Old::$version),
                slots:&VTABLE.slots,
            };
            common_methods!();
            $(format_methods!($unit);)?
        }
    };
}

old_specialization!(narrow60, Char, CHAR_NAME, V60, 7);
old_specialization!(short60, Short, SHORT_NAME, V60, 7);
old_specialization!(narrow80, Char, CHAR_NAME, V80, 7);
old_specialization!(short80, Short, SHORT_NAME, V80, 7);
old_specialization!(wide80, Wide, WIDE_NAME, V80, 7);
old_specialization!(narrow90, Char, CHAR_NAME, V90, 7);
old_specialization!(short90, Short, SHORT_NAME, V90, 7);
old_specialization!(wide90, Wide, WIDE_NAME, V90, 7);
old_specialization!(narrow100, Char, CHAR_NAME, V100, 8, u8, do_get);
old_specialization!(short100, Short, SHORT_NAME, V100, 8, u16, do_get);
old_specialization!(wide100, Wide, WIDE_NAME, V100, 8, u16, do_get);
specialization!(
    narrow110,
    u8,
    Char,
    CHAR_NAME,
    Abi::V110,
    char_cat110,
    delete110,
    do_date_order
);
specialization!(
    wide110,
    u16,
    Wide,
    WIDE_NAME,
    Abi::V110,
    wide_cat110,
    delete110,
    do_date_order
);

specialization!(
    short110,
    u16,
    Short,
    SHORT_NAME,
    Abi::V110,
    short_cat110,
    delete110,
    do_date_order
);

pub(super) fn register_static_vtables() {
    for slots in [
        narrow60::VARIANT.slots,
        short60::VARIANT.slots,
        narrow80::VARIANT.slots,
        short80::VARIANT.slots,
        wide80::VARIANT.slots,
        narrow90::VARIANT.slots,
        short90::VARIANT.slots,
        wide90::VARIANT.slots,
        narrow100::VARIANT.slots,
        short100::VARIANT.slots,
        wide100::VARIANT.slots,
        narrow110::VARIANT.slots,
        short110::VARIANT.slots,
        wide110::VARIANT.slots,
    ] {
        register_slots(slots);
    }
}

pub(in crate::misc) unsafe fn getcat(
    old: Old,
    kind: Kind,
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    let variant = match (old, kind) {
        (Old::V60, Kind::Char) => narrow60::VARIANT,
        (Old::V60, Kind::Short) => short60::VARIANT,
        (Old::V80, Kind::Char) => narrow80::VARIANT,
        (Old::V80, Kind::Short) => short80::VARIANT,
        (Old::V80, Kind::Wide) => wide80::VARIANT,
        (Old::V90, Kind::Char) => narrow90::VARIANT,
        (Old::V90, Kind::Short) => short90::VARIANT,
        (Old::V90, Kind::Wide) => wide90::VARIANT,
        (Old::V100, Kind::Char) => narrow100::VARIANT,
        (Old::V100, Kind::Short) => short100::VARIANT,
        (Old::V100, Kind::Wide) => wide100::VARIANT,
        _ => return usize::MAX,
    };
    variant.getcat(out, loc.cast())
}

pub(in crate::misc) unsafe fn getcat_110(
    kind: Kind,
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    match kind {
        Kind::Char => char_cat110(out, loc.cast()),
        Kind::Wide => wide_cat110(out, loc.cast()),
        Kind::Short => short_cat110(out, loc.cast()),
    }
}

// VC6 exposes only the category. VC8 adds a facet output but no locale.
pub(in crate::misc) extern "win64" fn cat60() -> usize {
    5
}

macro_rules! category80 {
    ($name:ident, $kind:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(out: *mut *const Facet) -> usize {
            getcat(Old::V80, Kind::$kind, out, &0usize)
        }
    };
}
category80!(char_cat80, Char);
category80!(short_cat80, Short);
category80!(wide_cat80, Wide);

macro_rules! category_entry {
    ($name:ident, $old:ident, $kind:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            getcat(Old::$old, Kind::$kind, out, loc)
        }
    };
}
category_entry!(char_cat90, V90, Char);
category_entry!(short_cat90, V90, Short);
category_entry!(wide_cat90, V90, Wide);
category_entry!(char_cat100, V100, Char);
category_entry!(short_cat100, V100, Short);
category_entry!(wide_cat100, V100, Wide);

// The VC6 helper is static. Subsequent versions make it a const member,
// and VS2012 adds the ctype reference handled by specialization! above.
macro_rules! integer_entry {
    ($name:ident, $module:ident $(, $this:ident)?) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            $($this: *const TimeGet,)?
            first: *mut Iter,
            end: *mut Iter,
            lo: i32,
            hi: i32,
            dst: *mut i32,
        ) -> i32 {
            $module::VARIANT.getint_ref(first, end, lo, hi, dst, null())
        }
    };
}
integer_entry!(char_getint60, narrow60);
integer_entry!(short_getint60, short60);
integer_entry!(char_getint80, narrow80, _this);
integer_entry!(short_getint80, short80, _this);
integer_entry!(wide_getint80, wide80, _this);
integer_entry!(char_getint90, narrow90, _this);
integer_entry!(short_getint90, short90, _this);
integer_entry!(wide_getint90, wide90, _this);
integer_entry!(char_getint100, narrow100, _this);
integer_entry!(short_getint100, short100, _this);
integer_entry!(wide_getint100, wide100, _this);
