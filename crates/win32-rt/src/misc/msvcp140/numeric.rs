// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Numeric facet infrastructure for VC11, VC12 and VC14. The locale object
//! changes at VC14. The ios_base prefix, facet and iterator keep their layout.

use super::{ctype, facet_ctor, locale, locale::Kind, read_field, write_field, BasicIos, Facet};
use crate::Ptr;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

pub(super) const DEC: i32 = 0x0200;
pub(super) const OCT: i32 = 0x0400;
pub(super) const HEX: i32 = 0x0800;
pub(super) const BASE: i32 = DEC | OCT | HEX;
pub(super) const BOOLALPHA: i32 = 0x4000;

pub(super) unsafe fn borrowed_locale(loc: *const [usize; 2], legacy: bool) -> [usize; 2] {
    if loc.is_null() {
        [0, 0]
    } else if legacy {
        locale::legacy::as_140(loc.cast())
    } else {
        // The first word is reserved. It can be uninitialized in guest objects.
        [0, loc.cast::<usize>().add(1).read_unaligned()]
    }
}

pub(super) unsafe fn ios_locale(ios: *const BasicIos, legacy: bool) -> [usize; 2] {
    borrowed_locale(read_field(ios, offset_of!(BasicIos, ploc)), legacy)
}

// The STL's temporary getloc() owns a reference until the last virtual
// operation has returned. A guest facet may re-imbue the stream from
// inside num_put, ctype or numpunct and release its original locale.
pub(super) struct HeldLocale {
    pub(super) words: [usize; 2],
}

impl HeldLocale {
    pub(super) unsafe fn from_ios(ios: *const BasicIos, legacy: bool) -> Self {
        let mut held = Self { words: [0; 2] };
        if !ios.is_null() {
            // VC11/12 store one word on the stream but share the VC14
            // _Locimp reference-count layout. Normalize before retaining.
            let source = ios_locale(ios, legacy);
            locale::locale_copy_ctor(&mut held.words, &source);
        }
        held
    }
}

impl Drop for HeldLocale {
    fn drop(&mut self) {
        unsafe { locale::locale_dtor(&mut self.words) };
    }
}

pub(super) unsafe fn flags(ios: *const BasicIos) -> i32 {
    read_field(ios, offset_of!(BasicIos, fmtfl))
}

pub(super) unsafe fn slot(this: *const Facet, n: usize) -> usize {
    if this.is_null() {
        return 0;
    }
    let table: *const Ptr = read_field(this, 0);
    if table.is_null() {
        0
    } else {
        table.add(n).read_unaligned().0 as usize
    }
}

pub(super) unsafe fn construct(this: *mut Facet, refs: usize, table: *const Ptr) -> *mut Facet {
    if !this.is_null() {
        facet_ctor(this, refs);
        write_field(this, 0, table);
    }
    this
}

pub(super) unsafe fn getcat(out: *mut *const Facet, table: *const Ptr) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        let obj = crate::ucrt::heap::malloc(size_of::<Facet>()).cast::<Facet>();
        out.write_unaligned(construct(obj, 0, table));
    }
    4 // LC_NUMERIC
}

// VC11 and later removed the _Cvtvec member. Both MSVC xlocnum and
// Wine locale.c define _Init as empty for these stateless specializations.
pub(in crate::misc) unsafe extern "win64" fn init(_this: *mut Facet, _locinfo: *const c_void) {}

macro_rules! facet_constructors {
    () => {
        pub(in crate::misc) unsafe extern "win64" fn ctor(this: *mut Facet) -> *mut Facet {
            ctor_refs(this, 0)
        }

        pub(in crate::misc) unsafe extern "win64" fn ctor_refs(
            this: *mut Facet,
            refs: usize,
        ) -> *mut Facet {
            numeric::construct(this, refs, TABLE.slots.as_ptr())
        }

        pub(in crate::misc) unsafe extern "win64" fn ctor_locinfo(
            this: *mut Facet,
            _locinfo: *const c_void,
            refs: usize,
        ) -> *mut Facet {
            ctor_refs(this, refs)
        }

        pub(in crate::misc) unsafe extern "win64" fn getcat(
            out: *mut *const Facet,
            _loc: *const c_void,
        ) -> usize {
            numeric::getcat(out, TABLE.slots.as_ptr())
        }
    };
}

pub(super) use facet_constructors;

// A guest can install a custom ctype, including its bulk widening virtual.
pub(super) unsafe fn widen(loc: *const [usize; 2], kind: Kind, bytes: &[u8]) -> Option<Vec<u16>> {
    let first = bytes.as_ptr();
    let end = first.add(bytes.len());
    let mut out = vec![0u16; bytes.len()];
    match kind {
        Kind::Char => {
            let facet = ctype::use_char_facet(loc);
            let mut temp = vec![0; bytes.len()];
            if facet.is_null() || ctype::char_widen(facet, first, end, temp.as_mut_ptr()) != end {
                return None;
            }
            for (unit, byte) in out.iter_mut().zip(temp) {
                *unit = byte.into();
            }
        }
        Kind::Wide | Kind::Short => {
            let facet = ctype::use_wide_facet(loc, kind == Kind::Short);
            if facet.is_null() || ctype::wide_widen(facet, first, end, out.as_mut_ptr()) != end {
                return None;
            }
        }
    }
    Some(out)
}

// A grouping byte describes a group counted from the right. Repeat the last
// size when the string ends. CHAR_MAX means "leave all earlier digits alone".
pub(super) fn grouping_width(grouping: &[u8], index: usize) -> Option<usize> {
    let n = grouping.get(index).or_else(|| grouping.last()).copied()?;
    (1..127).contains(&n).then_some(usize::from(n))
}

use locale::legacy::Old;
use locale::numpunct::{legacy_punctuation, Punctuation};

// The older _Locimp and ctype virtual slots are incompatible with those
// introduced in VC11. Borrow each through the release-specific helpers.
#[derive(Clone, Copy)]
pub(super) struct EarlyLocale {
    pub(super) old: Old,
    pub(super) raw: *const usize,
}

pub(super) struct HeldEarlyLocale {
    old: Old,
    pointer: usize,
}

impl HeldEarlyLocale {
    pub(super) unsafe fn from_ios(version: u32, ios: *const BasicIos) -> Self {
        let source = EarlyLocale::from_ios(version, ios);
        let mut held = Self {
            old: source.old,
            pointer: 0,
        };
        held.old.locale_copy_ctor(&mut held.pointer, source.raw);
        held
    }

    pub(super) fn view(&self) -> EarlyLocale {
        EarlyLocale {
            old: self.old,
            raw: &self.pointer,
        }
    }
}

impl Drop for HeldEarlyLocale {
    fn drop(&mut self) {
        unsafe { self.old.locale_dtor(&mut self.pointer) };
    }
}

impl EarlyLocale {
    pub(super) fn new(version: u32, raw: *const usize) -> Self {
        let old = match version {
            60 => Old::V60,
            80 => Old::V80,
            90 => Old::V90,
            100 => Old::V100,
            _ => unreachable!(),
        };
        Self { old, raw }
    }

    pub(super) unsafe fn from_ios(version: u32, ios: *const BasicIos) -> Self {
        Self::new(version, super::ios::legacy::raw_locale(version, ios))
    }

    pub(super) unsafe fn punctuation(self, kind: Kind) -> Option<Punctuation> {
        match self.old {
            Old::V60 => legacy_punctuation::<60>(self.raw, kind),
            Old::V80 => legacy_punctuation::<80>(self.raw, kind),
            Old::V90 => legacy_punctuation::<90>(self.raw, kind),
            Old::V100 => legacy_punctuation::<100>(self.raw, kind),
        }
    }

    pub(super) unsafe fn widen(self, kind: Kind, bytes: &[u8]) -> Option<Vec<u16>> {
        use ctype::legacy as early;
        let first = bytes.as_ptr();
        let end = first.add(bytes.len());
        let mut out = vec![0u16; bytes.len()];
        match kind {
            Kind::Char => {
                let facet = early::use_char_facet(self.old, self.raw);
                let mut temp = vec![0; bytes.len()];
                if facet.is_null() || early::char_widen(facet, first, end, temp.as_mut_ptr()) != end
                {
                    return None;
                }
                for (unit, byte) in out.iter_mut().zip(temp) {
                    *unit = byte.into();
                }
            }
            Kind::Wide | Kind::Short => {
                let short = kind == Kind::Short || self.old == Old::V60;
                let facet = early::use_wide_facet(self.old, self.raw, short);
                if facet.is_null() || early::wide_widen(facet, first, end, out.as_mut_ptr()) != end
                {
                    return None;
                }
            }
        }
        Some(out)
    }
}

// Through VC10 both numeric facets contain a trailing two-word _Cvtvec.
// Their reference count is a size_t, with no virtual Incref/Decref slots.
#[repr(C)]
struct EarlyFacet {
    facet: Facet,
    cvt: u64,
}

const _: () = {
    assert!(offset_of!(EarlyFacet, cvt) == 16);
    assert!(size_of::<EarlyFacet>() == 24);
};

pub(in crate::misc) unsafe extern "win64" fn init_early(this: *mut Facet, _info: *const c_void) {
    if !this.is_null() {
        write_field(this, offset_of!(EarlyFacet, cvt), locale::legacy::cvtvec());
    }
}

pub(super) unsafe fn construct_early(
    this: *mut Facet,
    refs: usize,
    table: *const Ptr,
    info: *const c_void,
) -> *mut Facet {
    if !this.is_null() {
        locale::legacy::facet100_ctor(this, refs);
        write_field(this, 0, table);
        init_early(this, info);
    }
    this
}

pub(super) unsafe extern "win64" fn delete_early(this: *mut Facet, flags: u32) -> *mut Facet {
    super::rtti::deleting_dtor(this.cast::<EarlyFacet>(), flags, |p| {
        locale::legacy::facet100_dtor(p.cast())
    })
    .cast()
}

pub(super) unsafe fn make_early(
    version: u32,
    out: *mut *const Facet,
    loc: *const usize,
    table: *const Ptr,
) -> usize {
    use crate::ucrt::heap;
    if !out.is_null() && out.read_unaligned().is_null() {
        let dst = heap::malloc(size_of::<EarlyFacet>()).cast::<Facet>();
        if dst.is_null() {
            return usize::MAX;
        }
        let name = if loc.is_null() {
            c"C".as_ptr()
        } else {
            EarlyLocale::new(version, loc).old.locale_name(loc)
        };
        let Some(facet) =
            locale::with_locinfo(name, |info| construct_early(dst, 0, table, info.cast()))
        else {
            heap::free(dst.cast());
            return usize::MAX;
        };
        out.write_unaligned(facet);
    }
    4
}

pub(super) const fn early_kind(tag: u8) -> Kind {
    match tag {
        b'D' => Kind::Char,
        b'W' => Kind::Wide,
        b'G' => Kind::Short,
        _ => panic!("unknown numeric facet type"),
    }
}

// The two families share constructor, reference-count and iterator-width
// rules. Keep the virtual method signatures and tables in their own files.
macro_rules! early_constructors {
    ($slots:literal) => {
        pub(in crate::misc) const fn slots(version: u32, kind: Kind) -> *const Ptr {
            let table = match (version, kind) {
                (60, Kind::Char) => &CHAR60,
                (60, _) => &SHORT60,
                (80, Kind::Char) => &CHAR80,
                (80, Kind::Wide) => &WIDE80,
                (80, Kind::Short) => &SHORT80,
                (90, Kind::Char) => &CHAR90,
                (90, Kind::Wide) => &WIDE90,
                (90, Kind::Short) => &SHORT90,
                (100, Kind::Char) => &CHAR100,
                (100, Kind::Wide) => &WIDE100,
                (100, Kind::Short) => &SHORT100,
                _ => panic!("unknown numeric facet ABI"),
            };
            table.slots.as_ptr()
        }
        static CHAR60: Table<$slots, 2> = table::<60, b'D'>(&raw const CHAR60);
        static SHORT60: Table<$slots, 2> = table::<60, b'G'>(&raw const SHORT60);
        static CHAR80: Table<$slots, 2> = table::<80, b'D'>(&raw const CHAR80);
        static WIDE80: Table<$slots, 2> = table::<80, b'W'>(&raw const WIDE80);
        static SHORT80: Table<$slots, 2> = table::<80, b'G'>(&raw const SHORT80);
        static CHAR90: Table<$slots, 2> = table::<90, b'D'>(&raw const CHAR90);
        static WIDE90: Table<$slots, 2> = table::<90, b'W'>(&raw const WIDE90);
        static SHORT90: Table<$slots, 2> = table::<90, b'G'>(&raw const SHORT90);
        static CHAR100: Table<$slots, 2> = table::<100, b'D'>(&raw const CHAR100);
        static WIDE100: Table<$slots, 2> = table::<100, b'W'>(&raw const WIDE100);
        static SHORT100: Table<$slots, 2> = table::<100, b'G'>(&raw const SHORT100);

        pub(super) fn register_static_vtables() {
            for table in [
                &CHAR60, &SHORT60, &CHAR80, &WIDE80, &SHORT80, &CHAR90, &WIDE90, &SHORT90,
                &CHAR100, &WIDE100, &SHORT100,
            ] {
                crate::misc::msvcp140::rtti::register_slots(&table.slots);
            }
        }

        pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(
            this: *mut Facet,
        ) -> *mut Facet {
            ctor_refs::<V, K>(this, 0)
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor_refs<const V: u32, const K: u8>(
            this: *mut Facet,
            refs: usize,
        ) -> *mut Facet {
            ctor_locinfo::<V, K>(this, ptr::null(), refs)
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor_locinfo<const V: u32, const K: u8>(
            this: *mut Facet,
            info: *const c_void,
            refs: usize,
        ) -> *mut Facet {
            numeric::construct_early(this, refs, slots(V, numeric::early_kind(K)), info)
        }
        pub(in crate::misc) unsafe extern "win64" fn getcat<const V: u32, const K: u8>(
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            super::make_facet::<V>(numeric::early_kind(K), out, loc)
        }
        pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8>(
            out: *mut *const Facet,
        ) -> usize {
            getcat::<80, K>(out, ptr::null())
        }
    };
}
pub(super) use early_constructors;

macro_rules! numeric_factory {
    ($narrow:ident,$wide:ident,$short:ident) => {
        pub(in crate::misc) const fn facet_id<const V: u32>(kind: Kind) -> *const super::LocaleId {
            match kind {
                Kind::Char => &locale::$narrow,
                Kind::Wide if V != 60 => &locale::$wide,
                _ => &locale::$short,
            }
        }

        pub(in crate::misc) unsafe fn make_facet<const V: u32>(
            kind: Kind,
            out: *mut *const Facet,
            loc: *const usize,
        ) -> usize {
            if V <= 100 {
                return numeric::make_early(V, out, loc, early::slots(V, kind));
            }
            let table = match (V < 140, kind) {
                (true, Kind::Char) => &old_narrow::TABLE,
                (true, Kind::Wide) => &old_wide::TABLE,
                (true, Kind::Short) => &old_short::TABLE,
                (false, Kind::Char) => &narrow::TABLE,
                (false, Kind::Wide) => &wide::TABLE,
                (false, Kind::Short) => &short::TABLE,
            };
            numeric::getcat(out, table.slots.as_ptr())
        }
    };
}
pub(super) use numeric_factory;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_locale_survives_removal_from_an_odd_stream() {
        unsafe {
            for legacy in [false, true] {
                let mut storage = [0x6au8; size_of::<BasicIos>() + 2];
                let ios = storage.as_mut_ptr().add(1).cast::<BasicIos>();
                let mut source = [0usize; 2];
                assert!(!locale::locale_empty(&mut source).is_null());
                let imp = source[1] as *mut c_void;
                let words = source.as_mut_ptr().add(usize::from(legacy));
                write_field(ios, offset_of!(BasicIos, ploc), words);
                let held = HeldLocale::from_ios(ios, legacy);
                assert_eq!(held.words, [0, imp as usize]);
                if legacy {
                    locale::legacy::locale_dtor(words);
                } else {
                    locale::locale_dtor(&mut source);
                }
                assert!(crate::heap::is_ours(imp));
                drop(held);
                assert!(!crate::heap::is_ours(imp));
                assert_eq!([storage[0], storage[size_of::<BasicIos>() + 1]], [0x6a; 2]);
            }
            for old in [Old::V60, Old::V80, Old::V90, Old::V100] {
                let mut storage = [0x8cu8; size_of::<BasicIos>() + 2];
                let ios = storage.as_mut_ptr().add(1).cast::<BasicIos>();
                let mut source = 0usize;
                if old != Old::V60 {
                    write_field(ios, offset_of!(BasicIos, ploc), &raw mut source);
                }
                let slot = super::super::ios::legacy::raw_locale(old as u32, ios).cast_mut();
                use locale::legacy::old::empty;
                let result = match old {
                    Old::V60 => empty::<60>(slot),
                    Old::V80 => empty::<80>(slot),
                    Old::V90 => empty::<90>(slot),
                    Old::V100 => empty::<100>(slot),
                };
                assert_eq!(result, slot);
                let imp = slot.read_unaligned() as *mut c_void;
                let held = HeldEarlyLocale::from_ios(old as u32, ios);
                old.locale_dtor(slot);
                assert!(crate::heap::is_ours(imp));
                assert_eq!(held.view().raw.read_unaligned(), imp as usize);
                drop(held);
                assert!(!crate::heap::is_ours(imp));
                assert_eq!([storage[0], storage[size_of::<BasicIos>() + 1]], [0x8c; 2]);
            }
        }
    }
}
