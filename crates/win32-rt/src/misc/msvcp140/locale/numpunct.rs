// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h},
// copyright 2010 Piotr Caban for CodeWeavers.

//! Numeric punctuation for the stream facets. MSVC exports the three IDs,
//! while clients can install a derived numpunct with virtual separators,
//! grouping rules and boolean names.

pub(in crate::misc) mod legacy;

use super::super::{
    rtti::{deleting_dtor, Table},
    ID_NUMPUNCT_D, ID_NUMPUNCT_W,
};
use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, facet_slot, id_value, locale_getfacet,
    read_field, write_field, BasicString, Facet, Kind, Locale, LocaleId, ID_NUMPUNCT_G,
};
use crate::ucrt::{heap, locale::localeconv};
use crate::Ptr;
use std::ffi::CStr;
use std::mem::{offset_of, size_of};
use std::ptr::{self, null_mut, read_unaligned, write_unaligned};

/// A host-owned snapshot. A char occupies the low byte of one u16 and
/// grouping is always a byte string, even for wide character streams.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::misc) struct Punctuation {
    pub(in crate::misc) decimal: u16,
    pub(in crate::misc) thousands: u16,
    pub(in crate::misc) grouping: Vec<u8>,
    pub(in crate::misc) falsename: Vec<u16>,
    pub(in crate::misc) truename: Vec<u16>,
}

impl Default for Punctuation {
    fn default() -> Self {
        // Wine numpunct::_Getcat passes isdef=true for a missing facet.
        Self {
            decimal: b'.'.into(),
            thousands: b','.into(),
            grouping: Vec::new(),
            falsename: "false".encode_utf16().collect(),
            truename: "true".encode_utf16().collect(),
        }
    }
}

impl Punctuation {
    // _Make* constructs a named facet with isdef=false. The CRT already
    // supplies UTF-16 forms, including non-ASCII grouping separators.
    unsafe fn current(kind: Kind) -> Option<Self> {
        let lc = localeconv().as_ref()?;
        let (decimal, thousands) = if kind == Kind::Char {
            (u16::from(*lc.decimal_point), u16::from(*lc.thousands_sep))
        } else {
            (
                read_unaligned(lc.w_decimal_point),
                read_unaligned(lc.w_thousands_sep),
            )
        };
        Some(Self {
            decimal,
            thousands,
            grouping: CStr::from_ptr(lc.grouping.cast()).to_bytes().to_vec(),
            ..Self::default()
        })
    }
}

#[repr(C)]
struct NumPunct<T> {
    base: Facet,
    grouping: *mut u8,
    decimal: T,
    thousands: T,
    falsename: *mut T,
    truename: *mut T,
}

const _: () = {
    assert!(size_of::<NumPunct<u8>>() == 48 && size_of::<NumPunct<u16>>() == 48);
    assert!(offset_of!(NumPunct<u8>, thousands) == 25);
    assert!(offset_of!(NumPunct<u16>, thousands) == 26);
    assert!(offset_of!(NumPunct<u8>, falsename) == 32);
    assert!(offset_of!(NumPunct<u16>, truename) == 40);
};

unsafe fn copy_units<T: Copy + Default>(src: &[T]) -> *mut T {
    let Some(bytes) = src
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<T>()))
    else {
        return null_mut();
    };
    let dst = heap::malloc(bytes).cast::<T>();
    if !dst.is_null() {
        ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), dst.cast(), size_of_val(src));
        write_unaligned(dst.add(src.len()), T::default());
    }
    dst
}

unsafe fn tidy<T>(this: *mut NumPunct<T>) {
    if this.is_null() {
        return;
    }
    for offset in [
        offset_of!(NumPunct<T>, grouping),
        offset_of!(NumPunct<T>, falsename),
        offset_of!(NumPunct<T>, truename),
    ] {
        let p: *mut u8 = read_field(this, offset);
        write_field(this, offset, null_mut::<u8>());
        heap::free(p.cast());
    }
}

unsafe fn destroy<T>(this: *mut NumPunct<T>) {
    tidy(this);
    facet_dtor(this.cast());
}

unsafe extern "win64" fn delete<T>(this: *mut NumPunct<T>, flags: u32) -> *mut NumPunct<T> {
    deleting_dtor(this, flags, |p| destroy(p))
}

unsafe extern "win64" fn decimal<T>(this: *const NumPunct<T>) -> T {
    read_field(this, offset_of!(NumPunct<T>, decimal))
}

unsafe extern "win64" fn thousands<T>(this: *const NumPunct<T>) -> T {
    read_field(this, offset_of!(NumPunct<T>, thousands))
}

unsafe fn from_text<T: Default + Eq + Copy>(
    out: *mut BasicString,
    p: *const T,
) -> *mut BasicString {
    if p.is_null() {
        return null_mut();
    }
    let mut len = 0;
    while len < isize::MAX as usize / size_of::<T>() {
        if read_unaligned(p.add(len)) == T::default() {
            return BasicString::construct(out, p, len, true);
        }
        len += 1;
    }
    null_mut()
}

unsafe extern "win64" fn grouping<T>(
    this: *const NumPunct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    from_text::<u8>(out, read_field(this, offset_of!(NumPunct<T>, grouping)))
}

unsafe extern "win64" fn falsename<T: Default + Eq + Copy>(
    this: *const NumPunct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    from_text::<T>(out, read_field(this, offset_of!(NumPunct<T>, falsename)))
}

unsafe extern "win64" fn truename<T: Default + Eq + Copy>(
    this: *const NumPunct<T>,
    out: *mut BasicString,
) -> *mut BasicString {
    from_text::<T>(out, read_field(this, offset_of!(NumPunct<T>, truename)))
}

const fn slots<T: Default + Eq + Copy>() -> [Ptr; 8] {
    [
        Ptr(delete::<T> as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
        Ptr(decimal::<T> as *const ()),
        Ptr(thousands::<T> as *const ()),
        Ptr(grouping::<T> as *const ()),
        Ptr(falsename::<T> as *const ()),
        Ptr(truename::<T> as *const ()),
    ]
}

const FACET: &[u8] = b".?AVfacet@locale@std@@";
static CHAR: Table<8, 2> = Table::new(
    &raw const CHAR,
    [b".?AV?$numpunct@D@std@@", FACET],
    slots::<u8>(),
);
static WIDE: Table<8, 2> = Table::new(
    &raw const WIDE,
    [b".?AV?$numpunct@_W@std@@", FACET],
    slots::<u16>(),
);
static SHORT: Table<8, 2> = Table::new(
    &raw const SHORT,
    [b".?AV?$numpunct@G@std@@", FACET],
    slots::<u16>(),
);

pub(super) fn register_vtables() {
    legacy::register_vtables();
    for table in [&CHAR, &WIDE, &SHORT] {
        super::register_slots(&table.slots);
    }
}

pub(super) fn key(kind: Kind) -> &'static LocaleId {
    match kind {
        Kind::Char => &ID_NUMPUNCT_D,
        Kind::Wide => &ID_NUMPUNCT_W,
        Kind::Short => &ID_NUMPUNCT_G,
    }
}

unsafe fn initialize<T: Copy + Default>(
    this: *mut NumPunct<T>,
    data: &Punctuation,
    narrow: impl Fn(u16) -> T,
) -> bool {
    if this.is_null() {
        return false;
    }
    let false_text: Vec<T> = data.falsename.iter().copied().map(&narrow).collect();
    let true_text: Vec<T> = data.truename.iter().copied().map(&narrow).collect();
    let grouping = copy_units(&data.grouping);
    let falsename = copy_units(&false_text);
    let truename = copy_units(&true_text);
    if grouping.is_null() || falsename.is_null() || truename.is_null() {
        heap::free(grouping.cast());
        heap::free(falsename.cast());
        heap::free(truename.cast());
        return false;
    }
    write_field(this, offset_of!(NumPunct<T>, grouping), grouping);
    write_field(this, offset_of!(NumPunct<T>, decimal), narrow(data.decimal));
    write_field(
        this,
        offset_of!(NumPunct<T>, thousands),
        narrow(data.thousands),
    );
    write_field(this, offset_of!(NumPunct<T>, falsename), falsename);
    write_field(this, offset_of!(NumPunct<T>, truename), truename);
    true
}

unsafe fn build<T: Copy + Default>(
    table: &Table<8, 2>,
    data: &Punctuation,
    narrow: impl Fn(u16) -> T,
) -> *mut Facet {
    let this = heap::malloc(size_of::<NumPunct<T>>()).cast::<NumPunct<T>>();
    if this.is_null() {
        return null_mut();
    }
    if !initialize(this, data, narrow) {
        heap::free(this.cast());
        return null_mut();
    }
    facet_ctor(this.cast(), 0);
    write_field(this, 0, table.slots.as_ptr());
    this.cast()
}

pub(super) unsafe fn create(kind: Kind, default: bool) -> *mut Facet {
    let data = if default {
        Punctuation::default()
    } else if let Some(data) = Punctuation::current(kind) {
        data
    } else {
        return null_mut();
    };
    match kind {
        Kind::Char => build(&CHAR, &data, |v| v as u8),
        Kind::Wide => build(&WIDE, &data, |v| v),
        Kind::Short => build(&SHORT, &data, |v| v),
    }
}

unsafe fn scalar(p: *mut Facet, kind: Kind, slot: usize) -> Option<u16> {
    let method = facet_slot(p, slot);
    if method == 0 {
        return None;
    }
    let unit = crate::call_guest8(method, p as u64, 0, 0, 0, 0, 0, 0, 0);
    Some(if kind == Kind::Char {
        u16::from(unit as u8)
    } else {
        unit as u16
    })
}

unsafe fn string<T: Copy + Default + Eq>(p: *mut Facet, slot: usize) -> Option<Vec<T>> {
    let method = facet_slot(p, slot);
    if method == 0 {
        return None;
    }
    let mut result = BasicString::default();
    let address = (&raw mut result) as u64;
    if crate::call_guest8(method, p as u64, address, 0, 0, 0, 0, 0, 0) != address {
        return None;
    }
    result.into_units()
}

unsafe fn name(p: *mut Facet, kind: Kind, slot: usize) -> Option<Vec<u16>> {
    if kind == Kind::Char {
        Some(string::<u8>(p, slot)?.into_iter().map(u16::from).collect())
    } else {
        string(p, slot)
    }
}

pub(in crate::misc) unsafe fn punctuation(loc: *const Locale, kind: Kind) -> Option<Punctuation> {
    let id = id_value(key(kind).0.get().cast());
    let p = locale_getfacet(loc, id);
    if p.is_null() {
        return Some(Punctuation::default());
    }
    // Consult the virtuals even when just one field has been overridden.
    // The scalar return values in particular have unspecified high bits.
    Some(Punctuation {
        decimal: scalar(p, kind, 3)?,
        thousands: scalar(p, kind, 4)?,
        grouping: string(p, 5)?,
        falsename: name(p, kind, 6)?,
        truename: name(p, kind, 7)?,
    })
}

unsafe fn old_string<T: Copy + Default + Eq>(
    old: super::legacy::Old,
    p: *mut Facet,
    slot: usize,
) -> Option<Vec<T>> {
    let method = facet_slot(p, slot);
    if method == 0 {
        return None;
    }
    let mut storage = [0u8; 40];
    let result = storage.as_mut_ptr();
    if crate::call_guest8(method, p as u64, result as u64, 0, 0, 0, 0, 0, 0) != result as u64 {
        return None;
    }
    old.take_units(result)
}

/// Prior to VS 2012 there are no virtual reference-count methods, and
/// grouping and boolean names use version-specific string return storage.
pub(in crate::misc) unsafe fn legacy_punctuation<const V: u32>(
    loc: *const usize,
    kind: Kind,
) -> Option<Punctuation> {
    if V == 110 || V == 120 {
        return punctuation(&super::legacy::as_140(loc), kind);
    }
    let old = super::legacy::old::abi::<V>();
    let kind = if V == 60 && kind == Kind::Wide {
        Kind::Short
    } else {
        kind
    };
    let id = id_value(key(kind).0.get().cast());
    let p = old.locale_getfacet(loc, id);
    if p.is_null() {
        return Some(Punctuation::default());
    }
    let text = |slot| {
        if kind == Kind::Char {
            Some(
                old_string::<u8>(old, p, slot)?
                    .into_iter()
                    .map(u16::from)
                    .collect(),
            )
        } else {
            old_string(old, p, slot)
        }
    };
    Some(Punctuation {
        decimal: scalar(p, kind, 1)?,
        thousands: scalar(p, kind, 2)?,
        grouping: old_string(old, p, 3)?,
        falsename: text(4)?,
        truename: text(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        add_facet, locale_dtor, new_locimp,
        tests::{resolve, Storage, RUNTIMES},
        with_locinfo,
    };
    use super::*;

    #[test]
    fn punctuation_ids_select_named_snapshots_and_default_when_absent() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let imp = new_locimp(0);
                let mut loc = [0, imp as usize];
                for (kind, code) in [(Kind::Char, "D"), (Kind::Wide, "_W"), (Kind::Short, "G")] {
                    let slot = resolve(&format!("?id@?$numpunct@{code}@std@@2V0locale@2@A"));
                    assert_eq!(slot, key(kind).0.get().cast());
                    assert_eq!(punctuation(&loc, kind), Some(Punctuation::default()));
                    let p = with_locinfo(c"de-DE".as_ptr(), |_| create(kind, false)).unwrap();
                    assert!(!p.is_null());
                    assert!(add_facet(imp, p, id_value(slot.cast_mut().cast())));
                }
                for kind in [Kind::Char, Kind::Wide, Kind::Short] {
                    let got = punctuation(&loc, kind).unwrap();
                    assert_eq!((got.decimal, got.thousands), (b',' as u16, b'.' as u16));
                    assert_eq!(got.grouping, [3]);
                    assert_eq!(String::from_utf16(&got.falsename).unwrap(), "false");
                    assert_eq!(String::from_utf16(&got.truename).unwrap(), "true");
                }
                locale_dtor(&mut loc);
            }
        }
    }

    unsafe extern "win64" fn decimal_override(_this: *const Facet) -> u64 {
        0xaaaa_aaaa_aaaa_3002
    }

    unsafe extern "win64" fn long_true(
        _this: *const Facet,
        out: *mut BasicString,
    ) -> *mut BasicString {
        let units: Vec<_> = "extended ✓".encode_utf16().collect();
        BasicString::construct(out, units.as_ptr(), units.len(), true)
    }

    unsafe extern "win64" fn invalid_grouping(
        _this: *const Facet,
        out: *mut BasicString,
    ) -> *mut BasicString {
        write_unaligned(
            out,
            BasicString {
                len: 20,
                capacity: 15,
                ..BasicString::default()
            },
        );
        out
    }

    #[test]
    fn derived_facet_supports_wide_ownership_and_rejects_invalid_sret() {
        unsafe {
            let mut slots = WIDE.slots;
            slots[3] = Ptr(decimal_override as *const ());
            slots[7] = Ptr(long_true as *const ());
            for slot in [slots[3], slots[7], Ptr(invalid_grouping as *const ())] {
                crate::register_native_va(slot.0 as u64, slot.0 as usize);
            }
            let p = create(Kind::Wide, true);
            let imp = new_locimp(0);
            let mut loc = [0, imp as usize];
            write_field(p, 0, slots.as_ptr());
            assert!(add_facet(imp, p, id_value(ID_NUMPUNCT_W.0.get().cast())));
            let got = punctuation(&loc, Kind::Wide).unwrap();
            assert_eq!(got.decimal, 0x3002);
            assert_eq!(got.thousands, b',' as u16);
            assert_eq!(String::from_utf16(&got.truename).unwrap(), "extended ✓");
            slots[5] = Ptr(invalid_grouping as *const ());
            write_field(p, 0, slots.as_ptr());
            assert!(punctuation(&loc, Kind::Wide).is_none());
            locale_dtor(&mut loc);
        }
    }

    #[test]
    fn basic_string_sso_boundary_and_large_deallocation_match_guest_layout() {
        unsafe {
            let mut storage = Storage::<34>::new();
            let p = storage.guest::<BasicString>();
            for len in [0, 7, 8, 15, 16, 2047, 2048] {
                let units: Vec<u16> = (0..len as u16).collect();
                assert_eq!(BasicString::construct(p, units.as_ptr(), len, true), p);
                let value = read_unaligned(p);
                assert_eq!(value.len, len);
                assert_eq!(value.capacity, len | 7);
                if len >= 2047 {
                    let data = read_unaligned(value.buf.as_ptr().cast::<usize>());
                    assert_eq!(data % 32, 0);
                }
                assert_eq!(value.into_units::<u16>(), Some(units));
            }
            let empty = [0u8; 1];
            assert!(BasicString::construct(p, empty.as_ptr(), usize::MAX, true).is_null());
            assert_eq!(read_unaligned(p).into_units::<u8>(), Some(Vec::new()));
            storage.check();
        }
    }
}
