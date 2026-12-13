// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI references: Microsoft STL vs-2019-16.5 stl/inc/{xlocmon,xlocale,
// xlocinfo.h}, Win64 symbols in Wine 12.0-rc2 dlls/msvcp_win/msvcp_win.spec.

//! MSVC 14.x monetary punctuation. The six writable locale IDs select
//! distinct per-width national and international facets. Each vtable
//! includes the three facet methods and the nine _Mpunct virtual methods.
//! The Win64 member functions returning money_base::pattern use a hidden
//! result pointer even though the aggregate contains just four bytes.

use super::{
    codecvt, facet_ctor, facet_decref, facet_dtor, facet_incref, field_ptr,
    locale::{self, BasicString, Kind},
    read_field,
    rtti::{deleting_dtor, register_slots, Table},
    write_field, Cvtvec, Facet,
};
use crate::{
    misc::msvcp_win::mpw_getcvt,
    strings::{read_ansi_bytes_z, DEFAULT_MAX_STR_LEN},
    ucrt::{
        heap,
        locale::{localeconv, Lconv},
        string::{_strdup, _wcsdup},
    },
    Ptr,
};
use std::{
    ffi::c_void,
    mem::{offset_of, size_of},
    ptr::null_mut,
};

pub(super) mod get;
mod io;
pub(in crate::misc) mod legacy;
pub(super) mod put;

type Pattern = [u8; 4];
const DEFAULT_PATTERN: Pattern = *b"$+xv";
const MONETARY: usize = 3;
const WIDE_EMPTY: [u16; 1] = [0];
const WIDE_MINUS: [u16; 2] = [45, 0];

#[repr(C)]
struct Punct<T> {
    facet: Facet,
    grouping: *mut u8,
    decimal: T,
    thousands: T,
    currency: *mut T,
    plus: *mut T,
    minus: *mut T,
    digits: i32,
    positive: Pattern,
    negative: Pattern,
    international: u8,
    cvt: Cvtvec,
}

const _: () = {
    assert!(size_of::<Punct<u8>>() == 0x78);
    assert!(size_of::<Punct<u16>>() == 0x78);
    assert!(offset_of!(Punct<u8>, grouping) == 0x10);
    assert!(offset_of!(Punct<u8>, thousands) == 0x19);
    assert!(offset_of!(Punct<u16>, thousands) == 0x1a);
    assert!(offset_of!(Punct<u16>, currency) == 0x20);
    assert!(offset_of!(Punct<u8>, digits) == 0x38);
    assert!(offset_of!(Punct<u8>, positive) == 0x3c);
    assert!(offset_of!(Punct<u16>, negative) == 0x40);
    assert!(offset_of!(Punct<u16>, international) == 0x44);
    assert!(offset_of!(Punct<u16>, cvt) == 0x48);
};

const BASE: &[u8] = b".?AUmoney_base@std@@";
const FACET: &[u8] = b".?AVfacet@locale@std@@";

const fn slots<T: Copy + Default + Eq>() -> [Ptr; 12] {
    [
        Ptr(delete::<T> as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
        Ptr(decimal::<T> as *const ()),
        Ptr(thousands::<T> as *const ()),
        Ptr(grouping::<T> as *const ()),
        Ptr(currency::<T> as *const ()),
        Ptr(positive_sign::<T> as *const ()),
        Ptr(negative_sign::<T> as *const ()),
        Ptr(digits::<T> as *const ()),
        Ptr(positive_format::<T> as *const ()),
        Ptr(negative_format::<T> as *const ()),
    ]
}

macro_rules! punctuation {
    ($table:ident,$flag:ident,$t:ty,$tag:literal,$bool_tag:literal,$international:literal) => {
        pub(in crate::misc) static $flag: u8 = $international;
        static $table: Table<12, 4> = Table::new(
            &raw const $table,
            [
                concat!(".?AV?$moneypunct@", $tag, $bool_tag, "@std@@").as_bytes(),
                concat!(".?AV?$_Mpunct@", $tag, "@std@@").as_bytes(),
                BASE,
                FACET,
            ],
            slots::<$t>(),
        );
    };
}

punctuation!(CHAR, LOCAL_D, u8, "D", "$0A@", 0);
punctuation!(WIDE, LOCAL_W, u16, "_W", "$0A@", 0);
punctuation!(SHORT, LOCAL_G, u16, "G", "$0A@", 0);
punctuation!(CHAR_INTL, INTL_D, u8, "D", "$00", 1);
punctuation!(WIDE_INTL, INTL_W, u16, "_W", "$00", 1);
punctuation!(SHORT_INTL, INTL_G, u16, "G", "$00", 1);

fn table(kind: Kind, intl: bool) -> &'static Table<12, 4> {
    match (kind, intl) {
        (Kind::Char, false) => &CHAR,
        (Kind::Wide, false) => &WIDE,
        (Kind::Short, false) => &SHORT,
        (Kind::Char, true) => &CHAR_INTL,
        (Kind::Wide, true) => &WIDE_INTL,
        (Kind::Short, true) => &SHORT_INTL,
    }
}

pub(super) fn register_static_vtables() {
    io::register();
    legacy::register();
    for kind in [Kind::Char, Kind::Wide, Kind::Short] {
        for intl in [false, true] {
            register_slots(&table(kind, intl).slots);
        }
    }
}

// Build the locale's field order in two steps. Sign positions 0 and 1
// both precede the value and currency. Positions 3 and 4 place the sign
// adjacent to the currency regardless of where the value occurs.
fn pattern(intl: bool, space: u8, precedes: u8, position: u8) -> Pattern {
    if intl || space > 2 || precedes > 1 || position > 4 {
        return DEFAULT_PATTERN;
    }
    let (first, second) = if precedes == 1 {
        (b'$', b'v')
    } else {
        (b'v', b'$')
    };
    let sign = match position {
        0 | 1 => 0,
        2 => 2,
        3 => usize::from(precedes == 0),
        _ => 1 + usize::from(precedes == 0),
    };
    let fields = match sign {
        0 => [b'+', first, second],
        1 => [first, b'+', second],
        _ => [first, second, b'+'],
    };
    // sep_by_space=1 separates the amount from the currency cluster.
    // sep_by_space=2 separates the sign except for parenthesized amounts.
    let (at, separator) = match space {
        0 => (3, b'x'),
        1 => {
            let value = if precedes == 1 {
                2 - usize::from(sign == 2)
            } else {
                usize::from(sign == 0)
            };
            (value + usize::from(precedes == 0), b' ')
        }
        _ if position == 0 => (1, b'x'),
        _ => (sign + usize::from(matches!(position, 1 | 3)), b' '),
    };
    let mut result = [0; 4];
    result[..at].copy_from_slice(&fields[..at]);
    result[at] = separator;
    result[at + 1..].copy_from_slice(&fields[at..]);
    result
}

unsafe fn first<T: Copy + Default>(text: *const T) -> T {
    if text.is_null() {
        T::default()
    } else {
        text.read_unaligned()
    }
}

// xlocale::_Maklocstr uses the narrow locale data for unsigned short,
// whereas native wchar_t receives the wide CRT fields. Conversion stops at
// the first incomplete or invalid multibyte sequence.
unsafe fn short_text(text: *const u8, cvt: *const Cvtvec) -> *mut u16 {
    if text.is_null() {
        return null_mut();
    }
    let len = read_ansi_bytes_z(text, DEFAULT_MAX_STR_LEN).len();
    let mut units = Vec::<u16>::new();
    if units.try_reserve_exact(len + 1).is_err() {
        return null_mut();
    }
    let mut at = 0;
    let mut state = 0;
    while at < len {
        let mut unit = 0;
        let count = codecvt::mbrtowc(&mut unit, text.add(at), len - at, &mut state, cvt);
        if count <= 0 {
            break;
        }
        at += count as usize;
        units.push(unit);
    }
    units.push(0);
    _wcsdup(units.as_ptr())
}

unsafe fn short_character(text: *const u8, cvt: *const Cvtvec) -> u16 {
    let mut unit = 0;
    if !text.is_null() {
        codecvt::mbrtowc(&mut unit, text, 1, &mut 0, cvt);
    }
    unit
}

unsafe fn snapshot<T: Copy>(
    this: *mut Punct<T>,
    kind: Kind,
    intl: bool,
    defaults: bool,
    source: *const Lconv,
) -> bool {
    if this.is_null() || source.is_null() {
        return false;
    }
    let values = source.read_unaligned();
    let cvt = field_ptr::<_, Cvtvec>(this, offset_of!(Punct<T>, cvt));
    mpw_getcvt(cvt);
    let symbol = if intl {
        values.int_curr_symbol
    } else {
        values.currency_symbol
    };
    let positive = if values.p_sign_posn > 4 {
        c"".as_ptr().cast()
    } else {
        values.positive_sign
    };
    let negative = if values.n_sign_posn > 4 {
        c"-".as_ptr().cast()
    } else {
        values.negative_sign
    };
    let group = _strdup(values.mon_grouping);
    write_field(this, offset_of!(Punct<T>, grouping), group);
    let (currency, plus, minus): (*mut T, *mut T, *mut T) = match kind {
        Kind::Char => {
            write_field(
                this,
                offset_of!(Punct<T>, decimal),
                first(values.mon_decimal_point),
            );
            write_field(
                this,
                offset_of!(Punct<T>, thousands),
                first(values.mon_thousands_sep),
            );
            (
                _strdup(symbol).cast(),
                _strdup(positive).cast(),
                _strdup(negative).cast(),
            )
        }
        Kind::Wide => {
            write_field(
                this,
                offset_of!(Punct<T>, decimal),
                first(values.w_mon_decimal_point),
            );
            write_field(
                this,
                offset_of!(Punct<T>, thousands),
                first(values.w_mon_thousands_sep),
            );
            let symbol = if intl {
                values.w_int_curr_symbol
            } else {
                values.w_currency_symbol
            };
            let positive = if values.p_sign_posn > 4 {
                WIDE_EMPTY.as_ptr()
            } else {
                values.w_positive_sign
            };
            let negative = if values.n_sign_posn > 4 {
                WIDE_MINUS.as_ptr()
            } else {
                values.w_negative_sign
            };
            (
                _wcsdup(symbol).cast(),
                _wcsdup(positive).cast(),
                _wcsdup(negative).cast(),
            )
        }
        Kind::Short => {
            write_field(
                this,
                offset_of!(Punct<T>, decimal),
                short_character(values.mon_decimal_point, cvt),
            );
            write_field(
                this,
                offset_of!(Punct<T>, thousands),
                short_character(values.mon_thousands_sep, cvt),
            );
            (
                short_text(symbol, cvt).cast(),
                short_text(positive, cvt).cast(),
                short_text(negative, cvt).cast(),
            )
        }
    };
    write_field(this, offset_of!(Punct<T>, currency), currency);
    write_field(this, offset_of!(Punct<T>, plus), plus);
    write_field(this, offset_of!(Punct<T>, minus), minus);
    write_field(this, offset_of!(Punct<T>, international), u8::from(intl));
    let digits = if intl {
        values.int_frac_digits
    } else {
        values.frac_digits
    };
    write_field(
        this,
        offset_of!(Punct<T>, digits),
        if digits < 127 { i32::from(digits) } else { 0 },
    );
    write_field(
        this,
        offset_of!(Punct<T>, positive),
        pattern(
            intl || defaults,
            values.p_sep_by_space,
            values.p_cs_precedes,
            values.p_sign_posn,
        ),
    );
    write_field(
        this,
        offset_of!(Punct<T>, negative),
        pattern(
            intl || defaults,
            values.n_sep_by_space,
            values.n_cs_precedes,
            values.n_sign_posn,
        ),
    );
    !group.is_null() && !currency.is_null() && !plus.is_null() && !minus.is_null()
}

unsafe fn create<T: Copy>(kind: Kind, intl: bool, defaults: bool) -> *mut Facet {
    let this = heap::calloc(1, size_of::<Punct<T>>()).cast::<Punct<T>>();
    if this.is_null() {
        return null_mut();
    }
    facet_ctor(this.cast(), 0);
    write_field(this, 0, table(kind, intl).slots.as_ptr());
    if !snapshot(this, kind, intl, defaults, localeconv()) {
        delete(this, 1);
        return null_mut();
    }
    this.cast()
}

// _Makeloc supplies a null source under an active _Locinfo. A missing
// facet looked up from an existing locale uses the required default
// positive and negative patterns, but retains its named locale fields.
pub(super) unsafe fn getcat<const V: u32>(
    kind: Kind,
    intl: bool,
    out: *mut *const Facet,
    src: *const c_void,
) -> usize {
    if V <= 90 {
        if !out.is_null() && out.read_unaligned().is_null() {
            let p = if src.is_null() {
                legacy::punct::capture_current::<V>(kind,intl)
            } else {
                legacy::punct::create::<V>(kind,intl,src.cast())
            };
            out.write_unaligned(p);
        }
        return MONETARY;
    }
    if V < 140 {
        return usize::MAX;
    }
    if !out.is_null() && out.read_unaligned().is_null() {
        let make = |defaults| {
            if kind == Kind::Char {
                create::<u8>(kind, intl, defaults)
            } else {
                create::<u16>(kind, intl, defaults)
            }
        };
        let obj = if src.is_null() {
            make(false)
        } else {
            locale::with_locinfo(locale::locale_name(src.cast()), |_| make(true))
                .unwrap_or(null_mut())
        };
        if !obj.is_null() {
            out.write_unaligned(obj);
        }
    }
    MONETARY
}

unsafe extern "win64" fn delete<T>(this: *mut Punct<T>, flags: u32) -> *mut Punct<T> {
    deleting_dtor(this, flags, |p| {
        for offset in [
            offset_of!(Punct<T>, grouping),
            offset_of!(Punct<T>, currency),
            offset_of!(Punct<T>, plus),
            offset_of!(Punct<T>, minus),
        ] {
            let data: *mut c_void = read_field(p, offset);
            write_field(p, offset, null_mut::<c_void>());
            heap::free(data);
        }
        facet_dtor(p.cast());
    })
}

unsafe extern "win64" fn decimal<T: Copy>(this: *const Punct<T>) -> T {
    read_field(this, offset_of!(Punct<T>, decimal))
}
unsafe extern "win64" fn thousands<T: Copy>(this: *const Punct<T>) -> T {
    read_field(this, offset_of!(Punct<T>, thousands))
}
unsafe extern "win64" fn digits<T>(this: *const Punct<T>) -> i32 {
    read_field(this, offset_of!(Punct<T>, digits))
}

unsafe fn string<T: Copy + Default + Eq>(
    text: *const T,
    out: *mut BasicString,
) -> *mut BasicString {
    if text.is_null() || out.is_null() {
        return null_mut();
    }
    let mut len = 0;
    while len < DEFAULT_MAX_STR_LEN {
        if text.add(len).read_unaligned() == T::default() {
            return BasicString::construct(out, text, len, true);
        }
        len += 1;
    }
    null_mut()
}

unsafe extern "win64" fn grouping<T>(
    this: *const Punct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    string::<u8>(read_field(this, offset_of!(Punct<T>, grouping)), out)
}
unsafe extern "win64" fn currency<T: Copy + Default + Eq>(
    this: *const Punct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    string::<T>(read_field(this, offset_of!(Punct<T>, currency)), out)
}
unsafe extern "win64" fn positive_sign<T: Copy + Default + Eq>(
    this: *const Punct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    string::<T>(read_field(this, offset_of!(Punct<T>, plus)), out)
}
unsafe extern "win64" fn negative_sign<T: Copy + Default + Eq>(
    this: *const Punct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    string::<T>(read_field(this, offset_of!(Punct<T>, minus)), out)
}

unsafe extern "win64" fn positive_format<T>(
    this: *const Punct<T>,
    out: *mut Pattern,
) -> *mut Pattern {
    if !out.is_null() {
        out.write_unaligned(read_field(this, offset_of!(Punct<T>, positive)));
    }
    out
}
unsafe extern "win64" fn negative_format<T>(
    this: *const Punct<T>,
    out: *mut Pattern,
) -> *mut Pattern {
    if !out.is_null() {
        out.write_unaligned(read_field(this, offset_of!(Punct<T>, negative)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp_win;
    use std::{
        mem::transmute,
        ptr::{self, null},
    };

    fn lookup(name: &str) -> *const () {
        let mut found = msvcp_win::EXTRA_EXPORTS.iter().filter(|e| e.name == name);
        let p = found
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!p.is_null() && found.next().is_none());
        p
    }

    #[test]
    fn inbox_keys_and_flags_distinguish_width_and_international_format() {
        unsafe {
            let entries = [
                (
                    "D",
                    Kind::Char,
                    &locale::ID_MONEYPUNCT_D,
                    &locale::ID_MONEYPUNCT_INTL_D,
                ),
                (
                    "G",
                    Kind::Short,
                    &locale::ID_MONEYPUNCT_G,
                    &locale::ID_MONEYPUNCT_INTL_G,
                ),
                (
                    "_W",
                    Kind::Wide,
                    &locale::ID_MONEYPUNCT_W,
                    &locale::ID_MONEYPUNCT_INTL_W,
                ),
            ];
            let mut keys = Vec::new();
            let src = [0usize; 2];
            let mut tables = Vec::new();
            for (name, kind, national, international) in entries {
                for (intl, suffix, key) in [(false, "$0A@", national), (true, "$00", international)]
                {
                    let prefix = format!("?$moneypunct@{name}{suffix}@std@@");
                    let exported = lookup(&format!("?id@{prefix}2V0locale@2@A"));
                    assert_eq!(exported, ptr::from_ref(key).cast::<()>());
                    let id = locale::id_value(exported.cast_mut().cast());
                    assert!(id != 0 && !keys.contains(&id));
                    keys.push(id);
                    let flag = lookup(&format!("?intl@{prefix}2_NB")).cast::<u8>();
                    assert_eq!(flag.read_unaligned(), u8::from(intl));
                    let mut storage = [0u8; 9];
                    let out = storage.as_mut_ptr().add(1).cast::<*const Facet>();
                    assert_eq!(getcat::<140>(kind, intl, out, (&raw const src).cast()), 3);
                    let obj = out.read_unaligned();
                    assert!(!obj.is_null());
                    assert_eq!(getcat::<140>(kind, !intl, out, null()), 3);
                    assert_eq!(out.read_unaligned(), obj);
                    let vt: *const Ptr = read_field(obj, 0);
                    assert_eq!(vt, table(kind, intl).slots.as_ptr());
                    assert!(!tables.contains(&vt));
                    tables.push(vt);
                    assert_eq!(read_field::<_, usize>(obj, 8), 0);
                    assert_eq!(read_field::<_, u8>(obj, 0x44), u8::from(intl));
                    let delete: unsafe extern "win64" fn(*mut Facet, u32) -> *mut Facet =
                        transmute(vt.read_unaligned().0);
                    assert_eq!(delete(obj.cast_mut(), 1), obj.cast_mut());
                }
            }
        }
    }

    unsafe fn get_string<T: Copy + Default + Eq>(obj: *const Facet, index: usize) -> Vec<T> {
        let vt: *const Ptr = read_field(obj, 0);
        let call: unsafe extern "win64" fn(*const Facet, *mut BasicString) -> *mut BasicString =
            transmute(vt.add(index).read_unaligned().0);
        let mut raw = [0x5au8; 34];
        let storage = raw.as_mut_ptr().add(1).cast::<BasicString>();
        assert_eq!(call(obj, storage), storage);
        assert_eq!([raw[0], raw[33]], [0x5a; 2]);
        storage.read_unaligned().into_units().unwrap()
    }

    unsafe fn get_pattern(obj: *const Facet, index: usize) -> Pattern {
        let vt: *const Ptr = read_field(obj, 0);
        let call: unsafe extern "win64" fn(*const Facet, *mut Pattern) -> *mut Pattern =
            transmute(vt.add(index).read_unaligned().0);
        let mut raw = [0x5au8; 6];
        let out = raw.as_mut_ptr().add(1).cast::<Pattern>();
        assert_eq!(call(obj, out), out);
        assert_eq!([raw[0], raw[5]], [0x5a; 2]);
        out.read_unaligned()
    }

    #[test]
    fn odd_snapshot_owns_symbols_and_observes_typed_virtual_returns() {
        unsafe {
            let mut lc = localeconv().read_unaligned();
            let wide_currency = [0x20acu16, 0];
            let wide_decimal = [0x066bu16, 0];
            let wide_sep = [0x202fu16, 0];
            let mut currency = *b"USD\0";
            let grouping = [3u8, 2, 0];
            lc.mon_grouping = grouping.as_ptr();
            lc.currency_symbol = currency.as_ptr();
            lc.int_curr_symbol = c"INT".as_ptr().cast();
            lc.mon_decimal_point = c".".as_ptr().cast();
            lc.mon_thousands_sep = c",".as_ptr().cast();
            lc.positive_sign = c"+".as_ptr().cast();
            lc.negative_sign = c"()".as_ptr().cast();
            lc.w_currency_symbol = wide_currency.as_ptr();
            lc.w_mon_decimal_point = wide_decimal.as_ptr();
            lc.w_mon_thousands_sep = wide_sep.as_ptr();
            lc.p_sign_posn = 4;
            lc.n_sign_posn = 3;
            lc.p_cs_precedes = 1;
            lc.n_cs_precedes = 0;
            lc.p_sep_by_space = 1;
            lc.n_sep_by_space = 0;
            lc.frac_digits = 2;
            lc.int_frac_digits = 3;
            let mut raw = [0x5au8; 122];
            let obj = raw.as_mut_ptr().add(1).cast::<Punct<u8>>();
            facet_ctor(obj.cast(), 2);
            write_field(obj, 0, CHAR.slots.as_ptr());
            assert!(snapshot(obj, Kind::Char, false, false, &lc));
            currency[0] = b'?';
            assert_eq!(currency[0], b'?');
            assert_eq!(get_string::<u8>(obj.cast(), 5), [3, 2]);
            assert_eq!(get_string::<u8>(obj.cast(), 6), b"USD");
            assert_eq!(get_string::<u8>(obj.cast(), 7), b"+");
            assert_eq!(get_string::<u8>(obj.cast(), 8), b"()");
            assert_eq!(get_pattern(obj.cast(), 10), *b"$+ v");
            assert_eq!(get_pattern(obj.cast(), 11), *b"v+$x");
            let point: unsafe extern "win64" fn(*const Punct<u8>) -> u8 =
                transmute(CHAR.slots[3].0);
            let places: unsafe extern "win64" fn(*const Punct<u8>) -> i32 =
                transmute(CHAR.slots[9].0);
            assert_eq!((point(obj), places(obj)), (b'.', 2));
            delete(obj, 0);

            let obj = obj.cast::<Punct<u16>>();
            for (kind, intl) in [(Kind::Wide, false), (Kind::Short, true)] {
                let vt = table(kind, intl);
                facet_ctor(obj.cast(), 2);
                write_field(obj, 0, vt.slots.as_ptr());
                assert!(snapshot(obj, kind, intl, false, &lc));
                let point: unsafe extern "win64" fn(*const Punct<u16>) -> u16 =
                    transmute(vt.slots[3].0);
                let sep: unsafe extern "win64" fn(*const Punct<u16>) -> u16 =
                    transmute(vt.slots[4].0);
                if intl {
                    assert_eq!(get_string::<u16>(obj.cast(), 6), [73, 78, 84]);
                    assert_eq!((point(obj), sep(obj), digits(obj)), (46, 44, 3));
                    assert_eq!(get_pattern(obj.cast(), 10), DEFAULT_PATTERN);
                } else {
                    assert_eq!(get_string::<u16>(obj.cast(), 6), [0x20ac]);
                    assert_eq!((point(obj), sep(obj), digits(obj)), (0x066b, 0x202f, 2));
                }
                delete(obj, 0);
                assert_eq!([raw[0], raw[121]], [0x5a; 2]);
            }
        }
    }

    #[test]
    fn invalid_locale_fields_give_the_standard_pattern_and_zero_digits() {
        unsafe {
            let mut lc = localeconv().read_unaligned();
            lc.p_sign_posn = 127;
            lc.n_sign_posn = 255;
            lc.frac_digits = 255;
            let mut raw = [0u64; 15];
            let p = raw.as_mut_ptr().cast::<Punct<u8>>();
            facet_ctor(p.cast(), 0);
            write_field(p, 0, CHAR.slots.as_ptr());
            assert!(snapshot(p, Kind::Char, false, false, &lc));
            assert_eq!(digits(p), 0);
            assert!(get_string::<u8>(p.cast(), 7).is_empty());
            assert_eq!(get_string::<u8>(p.cast(), 8), b"-");
            assert_eq!(get_pattern(p.cast(), 10), DEFAULT_PATTERN);
            assert_eq!(get_pattern(p.cast(), 11), DEFAULT_PATTERN);
            delete(p, 0);
        }
        assert_eq!(pattern(false, 1, 0, 1), *b"+v $");
        assert_eq!(pattern(false, 1, 1, 2), *b"$ v+");
        assert_eq!(pattern(false, 2, 0, 0), *b"+xv$");
        assert_eq!(pattern(false, 2, 1, 4), *b"$ +v");
        assert_eq!(pattern(true, 0, 0, 0), DEFAULT_PATTERN);
        assert_eq!(pattern(false, 3, 0, 0), DEFAULT_PATTERN);
    }
}
