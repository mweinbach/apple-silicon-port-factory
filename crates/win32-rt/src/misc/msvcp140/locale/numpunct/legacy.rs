// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/locale.c, copyright 2010
// Piotr Caban for CodeWeavers.

//! numpunct through VC10 uses a six-slot virtual table. Its three
//! string-valued virtuals return the caller's version of basic_string.

use super::super::{
    legacy::{cvtvec, facet100_ctor, facet100_dtor, old::abi, widen_byte},
    with_locinfo,
};
use super::{
    deleting_dtor, facet_slot, heap, initialize, read_field, scalar, tidy as tidy_data,
    write_field, Facet, Kind, NumPunct, Punctuation, Table, FACET,
};
use crate::Ptr;
use std::{
    ffi::c_char,
    mem::{offset_of, size_of},
    ptr::{null, null_mut, read_unaligned, write_unaligned},
};

pub(in crate::misc) unsafe extern "win64" fn tidy(this: *mut Facet) {
    // The three owned pointers are at offsets 16, 32 and 40 irrespective
    // of the width of the two scalar fields in the middle.
    tidy_data(this.cast::<NumPunct<u8>>());
}

pub(in crate::misc) unsafe extern "win64" fn destroy(this: *mut Facet) {
    tidy(this);
    facet100_dtor(this);
}

unsafe extern "win64" fn delete(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this.cast::<NumPunct<u8>>(), flags, |p| destroy(p.cast())).cast()
}

pub(in crate::misc) unsafe extern "win64" fn do_decimal<T>(this: *const Facet) -> T {
    super::decimal(this.cast::<NumPunct<T>>())
}

pub(in crate::misc) unsafe extern "win64" fn do_thousands<T>(this: *const Facet) -> T {
    super::thousands(this.cast::<NumPunct<T>>())
}

pub(in crate::misc) unsafe extern "win64" fn do_text<
    const V: u32,
    const SLOT: usize,
    T: Copy + Default + Eq,
>(
    this: *const Facet,
    out: *mut u8,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return null_mut();
    }
    let offset = match SLOT {
        3 => offset_of!(NumPunct<T>, grouping),
        4 => offset_of!(NumPunct<T>, falsename),
        5 => offset_of!(NumPunct<T>, truename),
        _ => return null_mut(),
    };
    let src: *const T = read_field(this, offset);
    if src.is_null() {
        return null_mut();
    }
    let mut len = 0;
    while read_unaligned(src.add(len)) != T::default() {
        len += 1;
    }
    abi::<V>().write_units(out, src, len)
}

pub(in crate::misc) unsafe extern "win64" fn separator_char<const SLOT: usize>(
    this: *mut Facet,
) -> u8 {
    if this.is_null() {
        return 0;
    }
    scalar(this, Kind::Char, SLOT).unwrap_or(0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn separator_wide<const SLOT: usize>(
    this: *mut Facet,
) -> u16 {
    if this.is_null() {
        return 0;
    }
    scalar(this, Kind::Wide, SLOT).unwrap_or(0)
}

pub(in crate::misc) unsafe extern "win64" fn text<const SLOT: usize>(
    this: *mut Facet,
    out: *mut u8,
) -> *mut u8 {
    if this.is_null() || out.is_null() {
        return null_mut();
    }
    let method = facet_slot(this, SLOT);
    if method == 0 {
        return null_mut();
    }
    crate::call_guest8(method, this as u64, out as u64, 0, 0, 0, 0, 0, 0) as *mut u8
}

const fn slots<const V: u32, T: Copy + Default + Eq>() -> [Ptr; 6] {
    [
        Ptr(delete as *const ()),
        Ptr(do_decimal::<T> as *const ()),
        Ptr(do_thousands::<T> as *const ()),
        Ptr(do_text::<V, 3, u8> as *const ()),
        Ptr(do_text::<V, 4, T> as *const ()),
        Ptr(do_text::<V, 5, T> as *const ()),
    ]
}

macro_rules! tables {
    ($version:literal,$char:ident,$wide:ident,$short:ident) => {
        pub(in crate::misc) static $char: Table<6, 2> = Table::new(
            &raw const $char,
            [b".?AV?$numpunct@D@std@@", FACET],
            slots::<$version, u8>(),
        );
        pub(in crate::misc) static $wide: Table<6, 2> = Table::new(
            &raw const $wide,
            [b".?AV?$numpunct@_W@std@@", FACET],
            slots::<$version, u16>(),
        );
        pub(in crate::misc) static $short: Table<6, 2> = Table::new(
            &raw const $short,
            [b".?AV?$numpunct@G@std@@", FACET],
            slots::<$version, u16>(),
        );
    };
}

tables!(60, CHAR60, WIDE60, SHORT60);
tables!(80, CHAR80, WIDE80, SHORT80);
tables!(90, CHAR90, WIDE90, SHORT90);
tables!(100, CHAR100, WIDE100, SHORT100);

fn table(version: u32, kind: Kind) -> &'static Table<6, 2> {
    let items = match version {
        60 => [&CHAR60, &WIDE60, &SHORT60],
        80 => [&CHAR80, &WIDE80, &SHORT80],
        90 => [&CHAR90, &WIDE90, &SHORT90],
        100 => [&CHAR100, &WIDE100, &SHORT100],
        _ => unreachable!(),
    };
    items[match kind {
        Kind::Char => 0,
        Kind::Wide => 1,
        Kind::Short => 2,
    }]
}

pub(super) fn register_vtables() {
    for version in [60, 80, 90, 100] {
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            super::super::register_slots(&table(version, kind).slots);
        }
    }
}

unsafe fn fill(this: *mut Facet, kind: Kind, default: bool) -> bool {
    // These CRTs predate the wide lconv fields. LC_NUMERIC supplies
    // bytes and the active _Cvtvec (LC_CTYPE) determines their widening.
    let data = if default {
        Punctuation::default()
    } else if let Some(mut data) = Punctuation::current(Kind::Char) {
        if kind != Kind::Char {
            let cvt = cvtvec();
            data.decimal = widen_byte(data.decimal as u8, &cvt);
            data.thousands = widen_byte(data.thousands as u8, &cvt);
        }
        data
    } else {
        return false;
    };
    if kind == Kind::Char {
        initialize(this.cast(), &data, |x| x as u8)
    } else {
        initialize(this.cast(), &data, |x| x)
    }
}

unsafe fn construct<const V: u32>(
    this: *mut Facet,
    kind: Kind,
    refs: usize,
    default: bool,
) -> *mut Facet {
    if !fill(this, kind, default) {
        return null_mut();
    }
    facet100_ctor(this, refs);
    write_field(this, 0, table(V, kind).slots.as_ptr());
    this
}

pub(in crate::misc) unsafe extern "win64" fn init<const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    default: u8,
) {
    fill(this, Kind::code::<K>(), default != 0);
}

pub(in crate::misc) unsafe extern "win64" fn from_info<const V: u32, const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
    default: u8,
) -> *mut Facet {
    construct::<V>(this, Kind::code::<K>(), refs, default != 0)
}

pub(in crate::misc) unsafe extern "win64" fn from_name<const V: u32, const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
    default: u8,
) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    // The temporary _Locinfo throws in the calling runtime's ABI.
    if name.is_null() {
        super::super::legacy::bad_name(V);
    }
    with_locinfo(name, |info| from_info::<V, K>(this, info, refs, default)).unwrap_or_else(null_mut)
}

// The VC6 and VC8 constructors and _Init omit the later default
// punctuation flag. They capture the _Locinfo's active LC_NUMERIC.
pub(in crate::misc) unsafe extern "win64" fn init_early<const K: u8>(
    this: *mut Facet,
    info: *const u8,
) {
    init::<K>(this, info, 0)
}

pub(in crate::misc) unsafe extern "win64" fn from_info_early<const V: u32, const K: u8>(
    this: *mut Facet,
    info: *const u8,
    refs: usize,
) -> *mut Facet {
    from_info::<V, K>(this, info, refs, 0)
}

pub(in crate::misc) unsafe extern "win64" fn from_name80<const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    from_name::<80, K>(this, name, refs, 0)
}

pub(in crate::misc) unsafe extern "win64" fn ctor_refs<const V: u32, const K: u8>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    from_name::<V, K>(this, c"C".as_ptr(), refs, 0)
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(
    this: *mut Facet,
) -> *mut Facet {
    ctor_refs::<V, K>(this, 0)
}

pub(in crate::misc::msvcp140::locale) unsafe fn create<const V: u32>(
    kind: Kind,
    default: bool,
) -> *mut Facet {
    let ptr = heap::malloc(size_of::<NumPunct<u8>>()).cast::<Facet>();
    if construct::<V>(ptr, kind, 0, default).is_null() {
        heap::free(ptr.cast());
        return null_mut();
    }
    ptr
}

pub(in crate::misc) unsafe extern "win64" fn getcat<const V: u32, const K: u8>(
    out: *mut *const Facet,
    _loc: *const usize,
) -> usize {
    // Wine always requests the default ('.', ',', empty grouping) here.
    if !out.is_null() && read_unaligned(out).is_null() {
        let value = create::<V>(Kind::code::<K>(), true);
        if value.is_null() {
            return usize::MAX;
        }
        write_unaligned(out, value.cast_const());
    }
    4
}

pub(in crate::misc) unsafe extern "win64" fn getcat60() -> usize {
    getcat::<60, b'D'>(null_mut(), null())
}

pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8>(
    out: *mut *const Facet,
) -> usize {
    getcat::<80, K>(out, null())
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        id_value,
        legacy::old::{empty, insert},
        read_field,
        tests::Storage,
    };
    use super::super::{key, legacy_punctuation};
    use super::*;
    use std::mem::transmute;

    fn resolve(version: u32, name: &str) -> *const () {
        crate::lookup(&format!("msvcp{version}.dll"), name)
            .unwrap_or_else(|| panic!("{version}: {name}"))
    }

    #[test]
    fn old_wide_punctuation_converts_one_numeric_byte_using_the_ctype_page() {
        use crate::ucrt::locale::{localeconv, setlocale};
        type Ctor = unsafe extern "win64" fn(*mut Facet, *const u8, usize, u8) -> *mut Facet;
        type Separator = unsafe extern "win64" fn(*const Facet) -> u16;
        unsafe {
            // In the C character locale, each byte widens to the same value.
            // French UTF-8 uses a multibyte grouping separator, so reading
            // the modern wide lconv field instead would give a different unit.
            let make_info: unsafe extern "win64" fn(*mut u8, *const c_char) -> *mut u8 =
                transmute(resolve(90, "??0_Locinfo@std@@QEAA@PEBD@Z"));
            let drop_info: unsafe extern "win64" fn(*mut u8) =
                transmute(resolve(90, "??1_Locinfo@std@@QEAA@XZ"));
            let mut loc = Storage::<170>::new();
            let info = loc.guest();
            assert_eq!(make_info(info, c"C".as_ptr()), info);
            assert!(!setlocale(4, c"fr-FR.utf8".as_ptr().cast()).is_null());
            let lc = &*localeconv();
            let first = u16::from(*lc.thousands_sep);
            assert!(first > 0x7f && first != read_unaligned(lc.w_thousands_sep));
            for tag in ["_W", "G"] {
                let ctor: Ctor = transmute(resolve(
                    90,
                    &format!("??0?$numpunct@{tag}@std@@QEAA@AEBV_Locinfo@1@_K_N@Z"),
                ));
                let separator: Separator = transmute(resolve(
                    90,
                    &format!("?thousands_sep@?$numpunct@{tag}@std@@QEBA{tag}XZ"),
                ));
                let mut storage = Storage::<50>::new();
                let this = storage.guest();
                assert_eq!(ctor(this, info, 0, 0), this);
                assert_eq!(separator(this), first);
                let destroy: unsafe extern "win64" fn(*mut Facet) =
                    transmute(resolve(90, &format!("??1?$numpunct@{tag}@std@@MEAA@XZ")));
                destroy(this);
                storage.check();
            }
            drop_info(info);
            loc.check();
        }
    }

    #[test]
    fn early_constructors_take_the_active_numeric_locale_without_a_default_flag() {
        type FromInfo = unsafe extern "win64" fn(*mut Facet, *const u8, usize) -> *mut Facet;
        type FromName = unsafe extern "win64" fn(*mut Facet, *const c_char, usize) -> *mut Facet;
        unsafe {
            for v in [60, 80] {
                let mut loc = Storage::<170>::new();
                let info = loc.guest();
                let ctor: unsafe extern "win64" fn(*mut u8, *const c_char) -> *mut u8 =
                    transmute(resolve(v, "??0_Locinfo@std@@QEAA@PEBD@Z"));
                let dtor: unsafe extern "win64" fn(*mut u8) =
                    transmute(resolve(v, "??1_Locinfo@std@@QEAA@XZ"));
                assert_eq!(ctor(info, c"de-DE".as_ptr()), info);
                for ch in ["D", "G", "_W"] {
                    if v == 60 && ch == "_W" {
                        continue;
                    }
                    let from_info: FromInfo = transmute(resolve(
                        v,
                        &format!("??0?$numpunct@{ch}@std@@QEAA@AEBV_Locinfo@1@_K@Z"),
                    ));
                    let init: unsafe extern "win64" fn(*mut Facet, *const u8) = transmute(resolve(
                        v,
                        &format!("?_Init@?$numpunct@{ch}@std@@IEAAXAEBV_Locinfo@2@@Z"),
                    ));
                    let mut object = Storage::<50>::new();
                    let this = object.guest();
                    let decimal = || {
                        if ch == "D" {
                            u16::from(read_field::<_, u8>(this, 24))
                        } else {
                            read_field::<_, u16>(this, 24)
                        }
                    };
                    assert!(from_info(null_mut(), info, 1).is_null());
                    assert_eq!(from_info(this, info, 0x1_0000_0001), this);
                    assert_eq!(read_field::<_, usize>(this, 8), 0x1_0000_0001);
                    assert_eq!(decimal(), b',' as u16);
                    destroy(this);
                    init(this, info);
                    assert_eq!(decimal(), b',' as u16);
                    let grouping = read_field::<_, *const u8>(this, 16);
                    assert!(!grouping.is_null());
                    assert_eq!(read_unaligned(grouping), 3);
                    tidy(this);
                    if v == 80 {
                        let named: FromName = transmute(resolve(
                            v,
                            &format!("??0?$numpunct@{ch}@std@@IEAA@PEBD_K@Z"),
                        ));
                        assert!(named(null_mut(), c"C".as_ptr(), 1).is_null());
                        assert_eq!(named(this, c"C".as_ptr(), 7), this);
                        assert_eq!(decimal(), b'.' as u16);
                        assert_eq!(read_field::<_, usize>(this, 8), 7);
                        destroy(this);
                    }
                    object.check();
                }
                dtor(info);
                loc.check();
            }
        }
    }

    unsafe fn check_short<const V: u32, const N: usize>() {
        let lookup = |name| resolve(V, name);
        let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
            transmute(lookup("??0?$numpunct@G@std@@QEAA@_K@Z"));
        let dtor: unsafe extern "win64" fn(*mut Facet) = transmute(lookup(if V == 60 {
            "??1?$numpunct@G@std@@UEAA@XZ"
        } else {
            "??1?$numpunct@G@std@@MEAA@XZ"
        }));
        let decimal: unsafe extern "win64" fn(*mut Facet) -> u16 =
            transmute(lookup("?decimal_point@?$numpunct@G@std@@QEBAGXZ"));
        let true_name: unsafe extern "win64" fn(*mut Facet, *mut u8) -> *mut u8 =
            transmute(lookup(concat!(
                "?truename@?$numpunct@G@std@@QEBA?AV?$basic_string@",
                "GU?$char_traits@G@std@@V?$allocator@G@2@@2@XZ"
            )));
        let assignment: unsafe extern "win64" fn(*mut u8, *const u16, usize) -> *mut u8 =
            transmute(lookup(concat!(
                "?assign@?$basic_string@GU?$char_traits@G@std@@V?$allocator@G@2@@",
                "std@@QEAAAEAV12@PEBG_K@Z"
            )));
        let cstr: unsafe extern "win64" fn(*const u8) -> *const u16 = transmute(lookup(
            "?c_str@?$basic_string@GU?$char_traits@G@std@@V?$allocator@G@2@@std@@QEBAPEBGXZ",
        ));
        let release: unsafe extern "win64" fn(*mut u8) = transmute(lookup(
            "??1?$basic_string@GU?$char_traits@G@std@@V?$allocator@G@2@@std@@QEAA@XZ",
        ));
        let mut object = Storage::<50>::new();
        let mut string = Storage::<N>::new();
        let mut source = Storage::<26>::new();
        let this = object.guest();
        let out = string.guest();
        let units = source.guest::<u16>();
        assert_eq!(ctor(this, 0x100000001), this);
        assert_eq!(read_field::<_, usize>(this, 8), 0x100000001);
        assert_eq!(
            read_field::<_, *const ()>(this, 0),
            lookup("??_7?$numpunct@G@std@@6B@")
        );
        assert_eq!(decimal(this), b'.' as u16);
        assert!(true_name(this, null_mut()).is_null());
        assert_eq!(true_name(this, out), out);
        assert_eq!(crate::strings::from_wide(cstr(out)), "true");
        for i in 0..12 {
            write_unaligned(units.add(i), 0x3b1 + i as u16);
        }
        assert_eq!(assignment(out, units, 12), out);
        assert_eq!(read_unaligned(cstr(out).add(9)), 0x3ba);
        assert_eq!(read_unaligned(cstr(out).add(12)), 0);
        assert!(assignment(out, null(), 1).is_null());
        assert_eq!(read_unaligned(cstr(out).add(2)), 0x3b3);
        release(out);
        dtor(this);
        string.check();
        source.check();
        object.check();
    }

    #[test]
    fn wide_sret_and_basic_string_assignment_cover_vc6_and_prefixed_layouts() {
        unsafe {
            check_short::<60, 34>();
            check_short::<80, 42>();
            check_short::<90, 42>();
        }
    }

    unsafe fn check_punctuation<const V: u32>() {
        let old = abi::<V>();
        let mut locale = 0usize;
        assert_eq!(empty::<V>(&mut locale), &raw mut locale);
        for kind in [Kind::Char, Kind::Short] {
            let facet = with_locinfo(c"de-DE".as_ptr(), |_| create::<V>(kind, false)).unwrap();
            assert!(!facet.is_null());
            assert!(insert(
                locale as *mut _,
                facet,
                id_value(key(kind).0.get().cast())
            ));
            let values = legacy_punctuation::<V>(&locale, kind).unwrap();
            assert_eq!(values.decimal, u16::from(b','));
            assert_eq!(values.thousands, u16::from(b'.'));
            assert_eq!(values.grouping, [3]);
            assert_eq!(String::from_utf16(&values.falsename).unwrap(), "false");
            assert_eq!(String::from_utf16(&values.truename).unwrap(), "true");
        }
        old.locale_dtor(&mut locale);
        assert_eq!(
            legacy_punctuation::<V>(null(), Kind::Short),
            Some(Punctuation::default())
        );
    }

    #[test]
    fn numeric_queries_use_all_five_old_virtuals_and_consume_their_string_results() {
        unsafe {
            check_punctuation::<60>();
            check_punctuation::<80>();
            check_punctuation::<90>();
            check_punctuation::<100>();
        }
    }

    #[test]
    fn old_getcat_initializes_a_vacant_slot_exactly_once() {
        unsafe {
            let get80: unsafe extern "win64" fn(*mut *const Facet) -> usize = transmute(resolve(
                80,
                "?_Getcat@?$numpunct@G@std@@SA_KPEAPEBVfacet@locale@2@@Z",
            ));
            let get90: unsafe extern "win64" fn(*mut *const Facet, *const usize) -> usize =
                transmute(resolve(
                    90,
                    "?_Getcat@?$numpunct@G@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
                ));
            for version in [80, 90] {
                let mut raw = Storage::<10>::new();
                let out = raw.guest::<*const Facet>();
                write_unaligned(out, null());
                let get = || {
                    if version == 80 {
                        get80(out)
                    } else {
                        get90(out, null())
                    }
                };
                assert_eq!(get(), 4);
                let facet = read_unaligned(out).cast_mut();
                assert!(!facet.is_null());
                assert_eq!(get(), 4);
                assert_eq!(facet, read_unaligned(out).cast_mut());
                assert_eq!(read_field::<_, usize>(facet, 8), 0);
                assert_eq!(super::separator_wide::<2>(facet), u16::from(b','));
                delete(facet, 1);
                raw.check();
            }
        }
    }
}
