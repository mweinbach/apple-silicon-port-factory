// SPDX-License-Identifier: LGPL-2.1-or-later
// Win64 ABI references: Microsoft VC9 xlocmon, Wine 12.0-rc2
// dlls/msvcp{60,80,90}/*.spec and msvcp90/{msvcp90.h,locale.c}.
// Legacy locale layout adapted from Piotr Caban for CodeWeavers, 2010.

//! Monetary punctuation through VC9. The two constructors of the base
//! class take an explicit international flag. Each derived specialization
//! supplies that flag itself. Both have nine virtual queries after the
//! deleting destructor and the same fields through the flag at offset 68.

use super::super::{
    super::{
        locale::{
            self,
            legacy::{cvtvec, facet100_ctor, facet100_dtor, old::abi},
        },
        numeric,
    },
    deleting_dtor, heap, localeconv, pattern, read_field, register_slots, snapshot, write_field,
    Facet, Kind, Pattern, Ptr, Punct, Table, BASE, DEFAULT_PATTERN, FACET, MONETARY,
};
use crate::strings::DEFAULT_MAX_STR_LEN;
use std::{
    ffi::c_char,
    mem::{offset_of, MaybeUninit},
    ptr::{null, null_mut},
};

const INTERNATIONAL: usize = offset_of!(Punct<u8>, international);
const CVT: usize = offset_of!(Punct<u8>, cvt);

pub(in crate::misc) unsafe extern "win64" fn tidy(this: *mut Facet) {
    if !this.is_null() {
        for offset in [16, 32, 40, 48] {
            let data = read_field(this, offset);
            write_field(this, offset, null_mut::<u8>());
            heap::free(data);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn destroy(this: *mut Facet) {
    tidy(this);
    facet100_dtor(this);
}

unsafe extern "win64" fn delete<const V: u32>(this: *mut Facet, flags: u32) -> *mut Facet {
    if V == 60 {
        deleting_dtor(this.cast::<[u8; 72]>(), flags, |p| destroy(p.cast())).cast()
    } else {
        deleting_dtor(this.cast::<[u8; 80]>(), flags, |p| destroy(p.cast())).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn do_decimal<T: Copy>(this: *const Facet) -> T {
    read_field(this, offset_of!(Punct<T>, decimal))
}

pub(in crate::misc) unsafe extern "win64" fn do_thousands<T: Copy>(this: *const Facet) -> T {
    read_field(this, offset_of!(Punct<T>, thousands))
}

pub(in crate::misc) unsafe extern "win64" fn do_digits(this: *const Facet) -> i32 {
    read_field(this, offset_of!(Punct<u8>, digits))
}

pub(in crate::misc) unsafe extern "win64" fn do_pattern<const NEG: bool>(
    this: *const Facet,
    out: *mut Pattern,
) -> *mut Pattern {
    if this.is_null() || out.is_null() {
        return null_mut();
    }
    let offset = if NEG {
        offset_of!(Punct<u8>, negative)
    } else {
        offset_of!(Punct<u8>, positive)
    };
    out.write_unaligned(read_field(this, offset));
    out
}

pub(in crate::misc) unsafe extern "win64" fn do_string<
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
        3 => offset_of!(Punct<T>, grouping),
        4 => offset_of!(Punct<T>, currency),
        5 => offset_of!(Punct<T>, plus),
        6 => offset_of!(Punct<T>, minus),
        _ => unreachable!(),
    };
    let text: *const T = read_field(this, offset);
    if !text.is_null() {
        for len in 0..DEFAULT_MAX_STR_LEN {
            if text.add(len).read_unaligned() == T::default() {
                return abi::<V>().write_units(out, text, len);
            }
        }
    }
    null_mut()
}

unsafe fn query(this: *const Facet, slot: usize, out: u64) -> u64 {
    let method = numeric::slot(this, slot);
    if method == 0 {
        return 0;
    }
    crate::call_guest8(method, this as u64, out, 0, 0, 0, 0, 0, 0)
}

pub(in crate::misc) unsafe extern "win64" fn narrow<const SLOT: usize>(this: *const Facet) -> u8 {
    query(this, SLOT, 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn wide<const SLOT: usize>(this: *const Facet) -> u16 {
    query(this, SLOT, 0) as u16
}

pub(in crate::misc) unsafe extern "win64" fn digits(this: *const Facet) -> i32 {
    query(this, 7, 0) as i32
}

// Win64 inserts a result argument after this even for the four-byte
// pattern. Both it and basic_string use the returned buffer address.
pub(in crate::misc) unsafe extern "win64" fn aggregate<const SLOT: usize>(
    this: *const Facet,
    out: *mut u8,
) -> *mut u8 {
    if out.is_null() {
        return null_mut();
    }
    query(this, SLOT, out as u64) as *mut u8
}

const fn slots<const V: u32, T: Copy + Default + Eq>() -> [Ptr; 10] {
    [
        Ptr(delete::<V> as *const ()),
        Ptr(do_decimal::<T> as *const ()),
        Ptr(do_thousands::<T> as *const ()),
        Ptr(do_string::<V, 3, u8> as *const ()),
        Ptr(do_string::<V, 4, T> as *const ()),
        Ptr(do_string::<V, 5, T> as *const ()),
        Ptr(do_string::<V, 6, T> as *const ()),
        Ptr(do_digits as *const ()),
        Ptr(do_pattern::<false> as *const ()),
        Ptr(do_pattern::<true> as *const ()),
    ]
}

macro_rules! tables {
    ($v:literal, $t:ty, $tag:literal, $base:ident, $local:ident, $intl:ident) => {
        static $base: Table<10, 3> = Table::new(
            &raw const $base,
            [
                concat!(".?AV?$_Mpunct@", $tag, "@std@@").as_bytes(),
                BASE,
                FACET,
            ],
            slots::<$v, $t>(),
        );
        static $local: Table<10, 4> = Table::new(
            &raw const $local,
            [
                concat!(".?AV?$moneypunct@", $tag, "$0A@@std@@").as_bytes(),
                concat!(".?AV?$_Mpunct@", $tag, "@std@@").as_bytes(),
                BASE,
                FACET,
            ],
            slots::<$v, $t>(),
        );
        static $intl: Table<10, 4> = Table::new(
            &raw const $intl,
            [
                concat!(".?AV?$moneypunct@", $tag, "$00@std@@").as_bytes(),
                concat!(".?AV?$_Mpunct@", $tag, "@std@@").as_bytes(),
                BASE,
                FACET,
            ],
            slots::<$v, $t>(),
        );
    };
}

tables!(60, u8, "D", D60, LOCAL_D60, INTL_D60);
tables!(60, u16, "G", G60, LOCAL_G60, INTL_G60);
tables!(80, u8, "D", D80, LOCAL_D80, INTL_D80);
tables!(80, u16, "G", G80, LOCAL_G80, INTL_G80);
tables!(80, u16, "_W", W80, LOCAL_W80, INTL_W80);
tables!(90, u8, "D", D90, LOCAL_D90, INTL_D90);
tables!(90, u16, "G", G90, LOCAL_G90, INTL_G90);
tables!(90, u16, "_W", W90, LOCAL_W90, INTL_W90);

fn tables(v: u32, kind: Kind) -> [&'static [Ptr; 10]; 3] {
    let (base, local, intl) = match (v, kind) {
        (60, Kind::Char) => (&D60, &LOCAL_D60, &INTL_D60),
        (60, _) => (&G60, &LOCAL_G60, &INTL_G60),
        (80, Kind::Char) => (&D80, &LOCAL_D80, &INTL_D80),
        (80, Kind::Short) => (&G80, &LOCAL_G80, &INTL_G80),
        (80, Kind::Wide) => (&W80, &LOCAL_W80, &INTL_W80),
        (90, Kind::Char) => (&D90, &LOCAL_D90, &INTL_D90),
        (90, Kind::Short) => (&G90, &LOCAL_G90, &INTL_G90),
        (90, Kind::Wide) => (&W90, &LOCAL_W90, &INTL_W90),
        _ => unreachable!(),
    };
    [&base.slots, &local.slots, &intl.slots]
}

pub(super) fn register() {
    for v in [60, 80, 90] {
        for k in [Kind::Char, Kind::Short, Kind::Wide] {
            for table in tables(v, k) {
                register_slots(table);
            }
        }
    }
}

// In VC6 the final sign position is a byte displacement into two
// consecutive identical four-byte patterns. It therefore rotates the
// leading sign through the field, including the trailing 'none' byte.
fn pattern60(intl: bool, space: u8, precedes: u8, pos: u8) -> Pattern {
    if intl || space > 1 || precedes > 1 || pos > 4 {
        return *b"$+vx";
    }
    let mut result = pattern(false, space, precedes, 0);
    result.rotate_left(pos.into());
    result
}

pub(in crate::misc) unsafe extern "win64" fn make60(
    this: *const Facet,
    out: *mut Pattern,
    space: u32,
    precedes: u32,
    pos: u32,
) {
    if !this.is_null() && !out.is_null() {
        out.write_unaligned(pattern60(
            read_field::<_, u8>(this, INTERNATIONAL) != 0,
            space as u8,
            precedes as u8,
            pos as u8,
        ));
    }
}

pub(in crate::misc) unsafe extern "win64" fn make(
    this: *const Facet,
    out: *mut Pattern,
    space: u32,
    precedes: u32,
    pos: u32,
) {
    if !this.is_null() && !out.is_null() {
        let p = if space > 2 || precedes > 1 || pos > 4 {
            DEFAULT_PATTERN
        } else {
            pattern(
                read_field::<_, u8>(this, INTERNATIONAL) != 0,
                space as u8,
                precedes as u8,
                pos as u8,
            )
        };
        out.write_unaligned(p);
    }
}

unsafe fn capture<T: Copy>(
    this: *mut Facet,
    v: u32,
    intl: bool,
    defaults: bool,
    kind: Kind,
) -> bool {
    // Only the common prefix of the newer monetary snapshot is layout
    // compatible. In particular the old conversion object occupies
    // eight bytes, and VC6 has no conversion member at all.
    let source = localeconv();
    let mut tmp = MaybeUninit::<Punct<T>>::zeroed();
    let ok = snapshot(tmp.as_mut_ptr(), kind, intl, defaults, source);
    if !ok {
        tidy(tmp.as_mut_ptr().cast());
        return false;
    }
    let mut data = tmp.assume_init();
    if v == 60 {
        let values = source.read_unaligned();
        data.positive = pattern60(
            intl,
            values.p_sep_by_space,
            values.p_cs_precedes,
            values.p_sign_posn,
        );
        data.negative = pattern60(
            intl,
            values.n_sep_by_space,
            values.n_cs_precedes,
            values.n_sign_posn,
        );
    } else {
        write_field(this, CVT, cvtvec());
    }
    write_field(this, offset_of!(Punct<T>, grouping), data.grouping);
    write_field(this, offset_of!(Punct<T>, decimal), data.decimal);
    write_field(this, offset_of!(Punct<T>, thousands), data.thousands);
    write_field(this, offset_of!(Punct<T>, currency), data.currency);
    write_field(this, offset_of!(Punct<T>, plus), data.plus);
    write_field(this, offset_of!(Punct<T>, minus), data.minus);
    write_field(this, offset_of!(Punct<T>, digits), data.digits);
    write_field(this, offset_of!(Punct<T>, positive), data.positive);
    write_field(this, offset_of!(Punct<T>, negative), data.negative);
    true
}

unsafe fn fill(this: *mut Facet, v: u32, kind: Kind, defaults: bool) -> bool {
    if this.is_null() {
        return false;
    }
    let intl = read_field::<_, u8>(this, INTERNATIONAL) != 0;
    if kind == Kind::Char {
        capture::<u8>(this, v, intl, defaults, Kind::Char)
    } else {
        // These versions predate the wide CRT lconv fields.
        capture::<u16>(this, v, intl, defaults, Kind::Short)
    }
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32, const K: u8>(
    this: *mut Facet,
    _info: *const u8,
) {
    fill(this, V, super::super::io::kind::<K>(), false);
}

pub(in crate::misc) unsafe extern "win64" fn init90<const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    defaults: u32,
) {
    fill(this, 90, super::super::io::kind::<K>(), defaults as u8 != 0);
}

unsafe fn construct(
    this: *mut Facet,
    v: u32,
    kind: Kind,
    refs: usize,
    intl: bool,
    derived: bool,
    defaults: bool,
) -> *mut Facet {
    if facet100_ctor(this, refs).is_null() {
        return null_mut();
    }
    write_field(this, INTERNATIONAL, intl as u8);
    let index = if derived { 1 + usize::from(intl) } else { 0 };
    write_field(this, 0, tables(v, kind)[index].as_ptr());
    if fill(this, v, kind, defaults) {
        this
    } else {
        facet100_dtor(this);
        null_mut()
    }
}

unsafe fn named<const V: u32, const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
    intl: bool,
    derived: bool,
    defaults: bool,
) -> *mut Facet {
    let k = super::super::io::kind::<K>();
    locale::with_locinfo(name, |_| {
        construct(this, V, k, refs, intl, derived, defaults)
    })
    .unwrap_or(null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn base_refs<const V: u32, const K: u8>(
    this: *mut Facet,
    refs: usize,
    intl: u32,
) -> *mut Facet {
    named::<V, K>(this, c"C".as_ptr(), refs, intl as u8 != 0, false, false)
}

pub(in crate::misc) unsafe extern "win64" fn base_info<const V: u32, const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
    intl: u32,
) -> *mut Facet {
    construct(
        this,
        V,
        super::super::io::kind::<K>(),
        refs,
        intl as u8 != 0,
        false,
        false,
    )
}

pub(in crate::misc) unsafe extern "win64" fn base_info90<const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
    intl: u32,
    defaults: u32,
) -> *mut Facet {
    construct(
        this,
        90,
        super::super::io::kind::<K>(),
        refs,
        intl as u8 != 0,
        false,
        defaults as u8 != 0,
    )
}

pub(in crate::misc) unsafe extern "win64" fn base_named80<const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
    intl: u32,
) -> *mut Facet {
    named::<80, K>(this, name, refs, intl as u8 != 0, false, false)
}

pub(in crate::misc) unsafe extern "win64" fn base_named90<const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
    intl: u32,
    defaults: u32,
) -> *mut Facet {
    named::<90, K>(
        this,
        name,
        refs,
        intl as u8 != 0,
        false,
        defaults as u8 != 0,
    )
}

pub(in crate::misc) unsafe extern "win64" fn refs<const V: u32, const K: u8, const INTL: bool>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    named::<V, K>(this, c"C".as_ptr(), refs, INTL, true, false)
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor<
    const V: u32,
    const K: u8,
    const INTL: bool,
>(
    this: *mut Facet,
) {
    refs::<V, K, INTL>(this, 0);
}

pub(in crate::misc) unsafe extern "win64" fn info<const V: u32, const K: u8, const INTL: bool>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
) -> *mut Facet {
    construct(
        this,
        V,
        super::super::io::kind::<K>(),
        refs,
        INTL,
        true,
        false,
    )
}

pub(in crate::misc) unsafe extern "win64" fn info90<const K: u8, const INTL: bool>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
    defaults: u32,
) -> *mut Facet {
    construct(
        this,
        90,
        super::super::io::kind::<K>(),
        refs,
        INTL,
        true,
        defaults as u8 != 0,
    )
}

pub(in crate::misc) unsafe extern "win64" fn by_name<
    const V: u32,
    const K: u8,
    const INTL: bool,
>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    named::<V, K>(this, name, refs, INTL, true, false)
}

// During _Makeloc an active _Locinfo already owns the current locale.
// No additional name transaction should mask it with the classic one.
pub(in super::super) unsafe fn capture_current<const V: u32>(kind: Kind, intl: bool) -> *mut Facet {
    let size = if V == 60 { 72 } else { 80 };
    let p = heap::malloc(size).cast::<Facet>();
    if p.is_null() {
        return null_mut();
    }
    let result = construct(p, V, kind, 0, intl, true, false);
    if result.is_null() {
        heap::free(p.cast());
    }
    result
}

pub(in super::super) unsafe fn create<const V: u32>(
    kind: Kind,
    intl: bool,
    src: *const usize,
) -> *mut Facet {
    let size = if V == 60 { 72 } else { 80 };
    let p = heap::malloc(size).cast::<Facet>();
    if p.is_null() {
        return null_mut();
    }
    let name = abi::<V>().locale_name(src);
    let result = locale::with_locinfo(name, |_| {
        construct(p, V, kind, 0, intl, true, V == 90 && !src.is_null())
    })
    .unwrap_or(null_mut());
    if result.is_null() {
        heap::free(p.cast());
    }
    result
}

pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8, const INTL: bool>(
    out: *mut *const Facet,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        out.write_unaligned(create::<80>(super::super::io::kind::<K>(), INTL, null()));
    }
    MONETARY
}

pub(in crate::misc) unsafe extern "win64" fn getcat90<const K: u8, const INTL: bool>(
    out: *mut *const Facet,
    src: *const usize,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        out.write_unaligned(create::<90>(super::super::io::kind::<K>(), INTL, src));
    }
    MONETARY
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        misc::{msvcp60, msvcp80, msvcp90},
        Export,
    };
    use std::mem::transmute;

    const DLLS: [(u32, &[Export]); 3] = [
        (60, msvcp60::EXTRA_EXPORTS),
        (80, msvcp80::EXTRA_EXPORTS),
        (90, msvcp90::EXTRA_EXPORTS),
    ];

    fn find(exports: &[Export], name: &str) -> *const () {
        let mut found = exports.iter().filter(|e| e.name == name);
        let ptr = found
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!ptr.is_null() && found.next().is_none());
        ptr
    }

    #[test]
    fn punctuation_uses_exact_object_and_result_sizes() {
        unsafe {
            for (v, exports) in DLLS {
                let old = match v {
                    60 => abi::<60>(),
                    80 => abi::<80>(),
                    _ => abi::<90>(),
                };
                for tag in ["D", "G", "_W"] {
                    if v == 60 && tag == "_W" {
                        continue;
                    }
                    for flag in ["$00", "$0A@"] {
                        let mut raw = [0xa5u8; 82];
                        let this = raw.as_mut_ptr().add(1).cast::<Facet>();
                        let name = format!("??0?$moneypunct@{tag}{flag}@std@@QEAA@_K@Z");
                        let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                            transmute(find(exports, &name));
                        assert_eq!(ctor(this, 0x100000001), this);
                        let vt: *const Ptr = read_field(this, 0);
                        assert_eq!(read_field::<_, usize>(this, 8), 0x100000001);
                        assert_eq!(read_field::<_, u8>(this, 68), u8::from(flag == "$00"));
                        for i in 0..10 {
                            let p = vt.add(i).read_unaligned().0 as usize;
                            assert_ne!(p, 0);
                            crate::audit_guest_callable(p, "money virtual").unwrap();
                        }
                        let name = format!("?negative_sign@?$_Mpunct@{tag}@std@@QEBA?AV?$basic_string@{tag}U?$char_traits@{tag}@std@@V?$allocator@{tag}@2@@2@XZ");
                        let sign: unsafe extern "win64" fn(*const Facet, *mut u8) -> *mut u8 =
                            transmute(find(exports, &name));
                        let mut string = [0x88u8; 42];
                        let out = string.as_mut_ptr().add(1);
                        assert_eq!(sign(this, out), out);
                        if tag == "D" {
                            assert_eq!(old.take_units::<u8>(out).unwrap(), b"-");
                        } else {
                            assert_eq!(old.take_units::<u16>(out).unwrap(), [45]);
                        }
                        assert_eq!([string[0], string[old.string_size() + 1]], [0x88; 2]);
                        let mut result = [0x78u8; 6];
                        let buf = result.as_mut_ptr().add(1);
                        assert_eq!(aggregate::<8>(this, buf), buf);
                        assert_eq!(&result[1..5], if v == 60 { b"$+vx" } else { b"$+xv" });
                        assert_eq!([result[0], result[5]], [0x78; 2]);
                        let drop: unsafe extern "win64" fn(*mut Facet, u32) -> *mut Facet =
                            transmute(vt.read_unaligned().0);
                        assert_eq!(drop(this, 0), this);
                        let size = if v == 60 { 72 } else { 80 };
                        assert_eq!([raw[0], raw[size + 1]], [0xa5; 2]);
                    }
                }
            }
        }
    }

    #[test]
    fn pattern_selection_preserves_legacy_byte_displacements() {
        unsafe {
            let mut raw = [0u8; 81];
            let this = raw.as_mut_ptr().add(1).cast::<Facet>();
            let mut pat = [0; 4];
            make60(this, &mut pat, 0, 1, 1);
            assert_eq!(&pat, b"$vx+");
            make60(this, &mut pat, 2, 1, 3);
            assert_eq!(&pat, b"$+vx");
            make(this, &mut pat, 0, 1, 1);
            assert_eq!(&pat, b"+$vx");
            make(this, &mut pat, 2, 0, 3);
            assert_eq!(&pat, b"v+ $");
            make(this, &mut pat, 256, 1, 1);
            assert_eq!(&pat, b"$+xv");
            write_field(this, 68, 1u8);
            make(this, &mut pat, 1, 0, 1);
            assert_eq!(&pat, b"$+xv");
        }
    }

    unsafe extern "win64" fn my_digits(_: *const Facet) -> i32 {
        17
    }
    unsafe extern "win64" fn my_pattern(_: *const Facet, out: *mut Pattern) -> *mut Pattern {
        out.write_unaligned(*b"v$+x");
        out
    }

    #[test]
    fn public_queries_follow_overrides_and_named_snapshots_own_their_strings() {
        unsafe {
            let mut raw = [0u8; 82];
            let this = raw.as_mut_ptr().add(1).cast::<Facet>();
            assert_eq!(by_name::<90, b'D', false>(this, c"en-US".as_ptr(), 0), this);
            assert_eq!(do_digits(this), 2);
            let mut result = [0u8; 40];
            let out = result.as_mut_ptr();
            assert_eq!(aggregate::<4>(this, out), out);
            let mut table = LOCAL_D90.slots;
            table[7] = Ptr(my_digits as *const ());
            table[9] = Ptr(my_pattern as *const ());
            write_field(this, 0, table.as_ptr());
            let mut pattern = [0u8; 4];
            assert_eq!(digits(this), 17);
            assert_eq!(
                aggregate::<9>(this, pattern.as_mut_ptr()),
                pattern.as_mut_ptr()
            );
            assert_eq!(&pattern, b"v$+x");
            destroy(this);
            assert_eq!(abi::<90>().take_units::<u8>(out).unwrap(), b"$");
            let mut facet = null();
            assert_eq!(getcat80::<b'G', false>(&mut facet), 3);
            let first = facet;
            assert!(!first.is_null());
            assert_eq!(getcat80::<b'D', true>(&mut facet), 3);
            assert_eq!(facet, first);
            delete::<80>(facet.cast_mut(), 1);
        }
    }
}
