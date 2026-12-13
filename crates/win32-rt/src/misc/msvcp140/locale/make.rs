// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c},
// copyright 2010 Piotr Caban for CodeWeavers.

//! _Locimp construction by category. The three _Make*loc helpers only
//! install facets. _Makeloc also commits the combination's name and mask.
//! LC_MONETARY affects the CRT on all versions. Monetary facets have separate
//! registration paths for VC6/8/9 and VC14.x.

use super::super::{
    codecvt, ctype, locinfo_getname, messages, money, num_get, num_put, time_get, ID_COLLATE_D,
    ID_CTYPE_D, ID_CTYPE_W, ID_TIME_PUT_D,
};
use super::legacy::old::{self, abi};
use super::{
    collate, field_ptr, id_value, legacy, locale_getfacet, numpunct, read_field, release_facet,
    reserve_facets, retain_facet, time_put, vector_size, write_field, yarn_char_from, yarn_tidy,
    Facet, Kind, LocaleId, LocaleLock, Locimp, FACETS, ID_COLLATE_G, ID_COLLATE_W, ID_CTYPE_G,
    ID_MESSAGES_D, ID_MESSAGES_G, ID_MESSAGES_W, ID_MONEYPUNCT_D, ID_MONEYPUNCT_G,
    ID_MONEYPUNCT_INTL_D, ID_MONEYPUNCT_INTL_G, ID_MONEYPUNCT_INTL_W, ID_MONEYPUNCT_W,
    ID_MONEY_GET_D, ID_MONEY_GET_G, ID_MONEY_GET_W, ID_MONEY_PUT_D, ID_MONEY_PUT_G, ID_MONEY_PUT_W,
    ID_TIME_GET_D, ID_TIME_GET_G, ID_TIME_GET_W, ID_TIME_PUT_G, ID_TIME_PUT_W, LOCIMP_NAME, MASK,
};
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{self, null, null_mut, read_unaligned, write_unaligned};

#[derive(Clone, Copy)]
enum Family {
    Ctype,
    NumGet,
    NumPut,
    NumPunct,
    MoneyGet,
    MoneyPut,
    MoneyPunct,
    IntlMoneyPunct,
    Collate,
    TimeGet,
    TimePut,
    Codecvt,
    Messages,
}

impl Family {
    const ALL: [Self; 13] = [
        Self::Ctype,
        Self::NumGet,
        Self::NumPut,
        Self::NumPunct,
        Self::MoneyGet,
        Self::MoneyPut,
        Self::MoneyPunct,
        Self::IntlMoneyPunct,
        Self::Collate,
        Self::TimeGet,
        Self::TimePut,
        Self::Codecvt,
        Self::Messages,
    ];

    // _Getcat returns an LC_* number, but locale constructors accept
    // the corresponding 1 << (LC_* - 1) bit, or a combination of bits.
    const fn category<const V: u32>(self) -> i32 {
        match self {
            Self::Collate => 1,
            Self::Ctype | Self::Codecvt => 2,
            Self::MoneyGet | Self::MoneyPut | Self::MoneyPunct | Self::IntlMoneyPunct => {
                if V <= 90 || V >= 140 {
                    4
                } else {
                    0
                }
            }
            Self::NumGet | Self::NumPut | Self::NumPunct => 8,
            Self::TimeGet | Self::TimePut => 16,
            Self::Messages => 32,
        }
    }

    unsafe fn id<const V: u32>(self, kind: Kind) -> usize {
        use Kind::{Char, Short, Wide};
        let key: *const LocaleId = match self {
            Self::Ctype => match kind {
                Char => &ID_CTYPE_D,
                Wide => &ID_CTYPE_W,
                Short => &ID_CTYPE_G,
            },
            Self::NumGet => num_get::facet_id::<V>(kind),
            Self::NumPut => num_put::facet_id::<V>(kind),
            Self::NumPunct => numpunct::key(kind),
            Self::MoneyGet => match kind {
                Char => &ID_MONEY_GET_D,
                Wide => &ID_MONEY_GET_W,
                Short => &ID_MONEY_GET_G,
            },
            Self::MoneyPut => match kind {
                Char => &ID_MONEY_PUT_D,
                Wide => &ID_MONEY_PUT_W,
                Short => &ID_MONEY_PUT_G,
            },
            Self::MoneyPunct => match kind {
                Char => &ID_MONEYPUNCT_D,
                Wide => &ID_MONEYPUNCT_W,
                Short => &ID_MONEYPUNCT_G,
            },
            Self::IntlMoneyPunct => match kind {
                Char => &ID_MONEYPUNCT_INTL_D,
                Wide => &ID_MONEYPUNCT_INTL_W,
                Short => &ID_MONEYPUNCT_INTL_G,
            },
            Self::Collate => match kind {
                Char => &ID_COLLATE_D,
                Wide => &ID_COLLATE_W,
                Short => &ID_COLLATE_G,
            },
            Self::TimeGet => match kind {
                Char => &ID_TIME_GET_D,
                Wide => &ID_TIME_GET_W,
                Short => &ID_TIME_GET_G,
            },
            Self::TimePut => match kind {
                Char => &ID_TIME_PUT_D,
                Wide => &ID_TIME_PUT_W,
                Short => &ID_TIME_PUT_G,
            },
            Self::Messages => match kind {
                Char => &ID_MESSAGES_D,
                Wide => &ID_MESSAGES_W,
                Short => &ID_MESSAGES_G,
            },
            Self::Codecvt => return id_value(codecvt::facet_id::<V>(kind)),
        };
        // The writable size_t belongs to LocaleId's UnsafeCell.
        if key.is_null() {
            0
        } else {
            id_value(ptr::addr_of!((*key).0).cast_mut().cast())
        }
    }

    // _Getcat factories return newly allocated facets with zero references.
    // With no source locale the caller has already installed its _Locinfo.
    unsafe fn create<const V: u32>(self, kind: Kind, src: *const c_void) -> *mut Facet {
        use Kind::{Char, Short, Wide};
        let mut result = null();
        let out = &mut result;
        match self {
            Self::Ctype if V <= 100 => ctype::legacy::getcat(abi::<V>(), kind, out, src.cast()),
            Self::Ctype if V < 140 => ctype::legacy::getcat_110(kind, out, src.cast()),
            Self::Ctype => match kind {
                Char => ctype::char_getcat(out, src),
                Wide => ctype::wide_getcat(out, src),
                Short => ctype::short_getcat(out, src),
            },
            Self::NumGet => num_get::make_facet::<V>(kind, out, src.cast()),
            Self::NumPut => num_put::make_facet::<V>(kind, out, src.cast()),
            Self::NumPunct => {
                // A missing use_facet falls back to default punctuation.
                // A constructor instead captures the active localeconv().
                return if V <= 100 {
                    numpunct::legacy::create::<V>(kind, !src.is_null())
                } else {
                    numpunct::create(kind, !src.is_null())
                };
            }
            Self::MoneyGet => money::get::getcat::<V>(kind, out),
            Self::MoneyPut => money::put::getcat::<V>(kind, out),
            Self::MoneyPunct => money::getcat::<V>(kind, false, out, src),
            Self::IntlMoneyPunct => money::getcat::<V>(kind, true, out, src),
            Self::Collate => collate::make_facet::<V>(kind, out, src),
            Self::TimeGet if V <= 100 => {
                time_get::legacy::getcat(abi::<V>(), kind, out, src.cast())
            }
            Self::TimeGet if V < 140 => time_get::legacy::getcat_110(kind, out, src.cast()),
            Self::TimeGet => match kind {
                Char => time_get::char_getcat(out, src),
                Wide => time_get::wide_getcat(out, src),
                Short => time_get::short_getcat(out, src),
            },
            Self::TimePut if V < 140 => time_put::legacy::make_facet::<V>(kind, out, src.cast()),
            Self::TimePut => match kind {
                Char => time_put::char_getcat(out, src),
                Wide => time_put::wide_getcat(out, src),
                Short => time_put::short_getcat(out, src),
            },
            Self::Messages => messages::getcat::<V>(kind, out),
            Self::Codecvt => codecvt::make_facet::<V>(kind, out, src),
        };
        result.cast_mut()
    }
}

unsafe fn lookup<const V: u32>(src: *const c_void, id: usize) -> *mut Facet {
    if src.is_null() {
        null_mut()
    } else if V <= 100 {
        abi::<V>().locale_getfacet(src.cast(), id)
    } else if V < 140 {
        legacy::locale_getfacet(src.cast(), id)
    } else {
        locale_getfacet(src.cast(), id)
    }
}

unsafe fn release<const V: u32>(value: *mut Facet) {
    if V <= 100 {
        legacy::release100(value);
    } else {
        release_facet(value);
    }
}

// Hold one reference for each pending replacement. After the commit those
// same slots own the displaced references. A failed factory or vector
// allocation leaves the original implementation intact.
struct Pending<const V: u32> {
    entries: [(usize, *mut Facet); 3 * Family::ALL.len()],
    count: usize,
    name: [u8; 40],
    name_len: usize,
}

impl<const V: u32> Pending<V> {
    fn new() -> Self {
        Self {
            entries: [(0, null_mut()); 3 * Family::ALL.len()],
            count: 0,
            name: [0; 40],
            name_len: 0,
        }
    }

    unsafe fn prepare_name(&mut self, info: *const u8) -> bool {
        if info.is_null() {
            return true;
        }
        let dst = self.name.as_mut_ptr();
        if V <= 100 {
            let old = abi::<V>();
            if !old.write_name(dst, old.active_name(info)) {
                return false;
            }
            self.name_len = old.imp_size() - LOCIMP_NAME;
        } else {
            if yarn_char_from(dst, locinfo_getname(info).cast()).is_null() {
                return false;
            }
            self.name_len = 16;
        }
        true
    }

    unsafe fn prepare(&mut self, kind: Kind, mask: i32, src: *const c_void) -> bool {
        for family in Family::ALL {
            if family.category::<V>() & mask == 0 {
                continue;
            }
            let id = family.id::<V>(kind);
            if id == 0 || id.checked_add(1).and_then(vector_size).is_none() {
                return false;
            }
            let mut facet = lookup::<V>(src, id);
            if facet.is_null() {
                facet = family.create::<V>(kind, src);
            }
            if facet.is_null() {
                return false;
            }
            if V <= 100 {
                legacy::facet100_incref(facet);
            } else {
                retain_facet(facet);
            }
            self.entries[self.count] = (id, facet);
            self.count += 1;
        }
        true
    }

    unsafe fn commit(mut self, imp: *mut Locimp, mask: i32) -> bool {
        let entries = &mut self.entries[..self.count];
        let _guard = LocaleLock::enter();
        if let Some(max) = entries.iter().map(|&(id, _)| id).max() {
            if !reserve_facets(imp, max) {
                return false;
            }
            let vector: *mut *mut Facet = read_field(imp, FACETS);
            for (id, replacement) in entries {
                let slot = vector.add(*id);
                let previous = read_unaligned(slot);
                write_unaligned(slot, *replacement);
                *replacement = previous;
            }
        }
        if self.name_len != 0 {
            ptr::swap_nonoverlapping(
                self.name.as_mut_ptr(),
                field_ptr(imp, LOCIMP_NAME),
                self.name_len,
            );
        }
        if mask != 0 {
            write_field(imp, MASK, read_field::<_, i32>(imp, MASK) | mask);
        }
        true
    }
}

impl<const V: u32> Drop for Pending<V> {
    fn drop(&mut self) {
        // Release outside the commit lock. Guest deleting destructors can
        // in turn consult, copy or modify the locale.
        unsafe {
            for &(_, facet) in &self.entries[..self.count] {
                release::<V>(facet);
            }
            if self.name_len != 0 {
                if V <= 100 {
                    abi::<V>().free_name(self.name.as_mut_ptr());
                } else {
                    yarn_tidy(self.name.as_mut_ptr());
                }
            }
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn make_one<const V: u32, const K: u8>(
    _info: *const u8,
    cat: i32,
    imp: *mut Locimp,
    src: *const c_void,
) {
    if imp.is_null() {
        return;
    }
    let mut pending = Pending::<V>::new();
    if !pending.prepare(Kind::code::<K>(), cat, src) || !pending.commit(imp, 0) {
        log::error!("MSVCP{V} _Locimp could not install facets for mask {cat:#x}");
    }
}

pub(in crate::misc) unsafe extern "win64" fn make_all<const V: u32>(
    info: *const u8,
    cat: i32,
    imp: *mut Locimp,
    src: *const c_void,
) -> *mut Locimp {
    let mut pending = Pending::<V>::new();
    if !pending.prepare_name(info)
        || !pending.prepare(Kind::Char, cat, src)
        || (V != 60 && !pending.prepare(Kind::Wide, cat, src))
        || !pending.prepare(Kind::Short, cat, src)
    {
        return null_mut();
    }
    let dst = if !imp.is_null() {
        imp
    } else if V <= 100 {
        abi::<V>().new_imp(0, c"*".as_ptr())
    } else {
        super::runtime::fresh::<V>(0)
    };
    if dst.is_null() {
        return null_mut();
    }
    if !pending.commit(dst, cat) {
        if imp.is_null() {
            release::<V>(dst.cast());
        }
        return null_mut();
    }
    dst
}

// VC6 through VC9 export the std::locale constructors themselves. With
// a base locale, clone its _Locimp and replace selected facets only.
unsafe fn finish<const V: u32>(
    dst: *mut usize,
    info: *const u8,
    base: *const Locimp,
    other: *const usize,
    mask: i32,
) -> *mut usize {
    let old = abi::<V>();
    let mut imp = null_mut();
    if !base.is_null() {
        imp = crate::ucrt::heap::malloc(old.imp_size()).cast();
        if old.copy_imp(imp, base).is_null() {
            crate::ucrt::heap::free(imp.cast());
            return null_mut();
        }
    }
    let result = make_all::<V>(info, mask, imp, other.cast());
    if result.is_null() {
        release::<V>(imp.cast());
        return null_mut();
    }
    old::from_imp(dst, result)
}

unsafe fn construct_named<const V: u32>(
    dst: *mut usize,
    base: *const Locimp,
    name: *const c_char,
    mask: i32,
) -> *mut usize {
    if dst.is_null() {
        return null_mut();
    }
    let mut storage = [0u8; 168];
    let info = legacy::info::from_category::<V>(storage.as_mut_ptr(), mask, name);
    if info.is_null() {
        return null_mut();
    }
    let active = abi::<V>().active_name(info);
    if active.is_null() || CStr::from_ptr(active) == c"*" {
        // SEH takes control immediately. Restore the CRT locale and
        // release the recursive locale lock before raising the exception.
        legacy::info::destroy::<V>(info);
        legacy::bad_name(V);
    }
    let result = finish::<V>(dst, info, base, null(), mask);
    legacy::info::destroy::<V>(info);
    result
}

pub(in crate::misc) unsafe extern "win64" fn named<const V: u32>(
    dst: *mut usize,
    name: *const c_char,
    mask: i32,
) -> *mut usize {
    if dst.is_null() || old::init::<V>().is_null() {
        return null_mut();
    }
    construct_named::<V>(dst, null(), name, mask)
}

pub(in crate::misc) unsafe extern "win64" fn replace_named<const V: u32>(
    dst: *mut usize,
    src: *const usize,
    name: *const c_char,
    mask: i32,
) -> *mut usize {
    let base = old::get_imp(src);
    if base.is_null() {
        return null_mut();
    }
    construct_named::<V>(dst, base, name, mask)
}

pub(in crate::misc) unsafe extern "win64" fn combine<const V: u32>(
    dst: *mut usize,
    src: *const usize,
    other: *const usize,
    mask: i32,
) -> *mut usize {
    let base = old::get_imp(src);
    let second = old::get_imp(other);
    if dst.is_null() || base.is_null() || second.is_null() {
        return null_mut();
    }
    let old = abi::<V>();
    let mut storage = [0u8; 168];
    let info = legacy::info::from_category::<V>(
        storage.as_mut_ptr(),
        read_field(base, MASK),
        old.locale_name(src),
    );
    if info.is_null() {
        return null_mut();
    }
    let selected = mask & read_field::<_, i32>(second, MASK);
    let result = if legacy::info::addcats::<V>(info, selected, old.locale_name(other)).is_null() {
        null_mut()
    } else {
        finish::<V>(dst, info, base, other, mask)
    };
    legacy::info::destroy::<V>(info);
    result
}

#[cfg(test)]
mod tests {
    use super::super::{
        locimp_ctor, locimp_destroy, lookup_facet,
        tests::{resolve, Storage, RUNTIMES},
        yarn_char_str, COUNT,
    };
    use super::*;
    use std::mem::transmute;

    type Make = unsafe extern "win64" fn(*const u8, i32, *mut Locimp, *const c_void) -> *mut Locimp;
    type One = unsafe extern "win64" fn(*const u8, i32, *mut Locimp, *const c_void);

    const MONETARY: [Family; 4] = [
        Family::MoneyGet,
        Family::MoneyPut,
        Family::MoneyPunct,
        Family::IntlMoneyPunct,
    ];

    unsafe fn check_make<const V: u32, const N: usize>(dll: &str) {
        let get = |name: &str| resolve(dll, name);
        let ctor: unsafe extern "win64" fn(*mut u8, *const c_char) -> *mut u8 =
            transmute(get("??0_Locinfo@std@@QEAA@PEBD@Z"));
        let dtor: unsafe extern "win64" fn(*mut u8) = transmute(get("??1_Locinfo@std@@QEAA@XZ"));
        let make: Make = transmute(get(
            "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z",
        ));
        let mut raw = Storage::<N>::new();
        let imp: *mut Locimp = raw.guest();
        if V <= 100 {
            assert_eq!(old::imp_default::<V>(imp), imp);
        } else {
            assert_eq!(locimp_ctor(imp, 0), imp);
        }
        let mut bytes = Storage::<170>::new();
        let info = bytes.guest();
        assert_eq!(ctor(info, c"de-DE".as_ptr()), info);
        for (kind, code) in [(Kind::Char, "x"), (Kind::Wide, "w"), (Kind::Short, "ush")] {
            let one: One = transmute(get(&format!(
                "?_Make{code}loc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z"
            )));
            assert!(lookup_facet(imp, Family::NumPunct.id::<V>(kind)).is_null());
            one(info, 8, imp, null());
            assert_eq!(read_field::<_, i32>(imp, MASK), 0);
            for family in [Family::NumGet, Family::NumPut, Family::NumPunct] {
                let p = lookup_facet(imp, family.id::<V>(kind));
                assert!(!p.is_null(), "{dll} {kind:?}");
                assert_eq!(read_field::<_, u32>(p, 8), 1);
            }
            assert!(lookup_facet(imp, Family::Ctype.id::<V>(kind)).is_null());
            if V <= 90 || V >= 140 {
                for family in MONETARY {
                    assert!(lookup_facet(imp, family.id::<V>(kind)).is_null());
                }
            }
        }
        let owner = [0, imp as usize];
        let src = if V < 140 {
            owner.as_ptr().add(1)
        } else {
            owner.as_ptr()
        };
        let punct_id = Family::NumPunct.id::<V>(Kind::Char);
        let punct = lookup_facet(imp, punct_id);
        // Constructor-level replacement can inherit an existing facet
        // from the very implementation it is updating.
        assert_eq!(make(info, 8, imp, src.cast()), imp);
        assert_eq!(lookup_facet(imp, punct_id), punct);
        assert_eq!(read_field::<_, u32>(punct, 8), 1);
        assert_eq!(read_field::<_, i32>(imp, MASK), 8);
        assert_eq!(make(info, 0x37, imp, null()), imp);
        assert_eq!(read_field::<_, i32>(imp, MASK), 0x3f);
        let name = if V <= 100 {
            abi::<V>().locale_name(src)
        } else {
            yarn_char_str(imp.cast::<u8>().add(LOCIMP_NAME)).cast()
        };
        assert_ne!(CStr::from_ptr(name), c"*");
        assert_ne!(CStr::from_ptr(name), c"C");
        let mut monetary = Vec::new();
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            if V <= 90 || V >= 140 {
                for family in MONETARY {
                    let p = lookup_facet(imp, family.id::<V>(kind));
                    assert!(!p.is_null() && !monetary.contains(&p));
                    assert_eq!(read_field::<_, u32>(p, 8), 1);
                    monetary.push(p);
                }
            }
            for family in [
                Family::Ctype,
                Family::Codecvt,
                Family::Collate,
                Family::TimeGet,
                Family::TimePut,
                Family::Messages,
            ] {
                let id = family.id::<V>(kind);
                assert_ne!(id, 0);
                assert!(!lookup_facet(imp, id).is_null(), "{dll} {kind:?}");
            }
        }

        // A malformed destination must reject the whole update, release
        // borrowed references and leave its original name and mask intact.
        let next = make(null(), 0, null_mut(), null());
        assert!(!next.is_null());
        write_field(next, COUNT, 1usize);
        assert!(make(info, 8, next, src.cast()).is_null());
        assert_eq!(read_field::<_, i32>(next, MASK), 0);
        assert_eq!(read_field::<_, u32>(punct, 8), 1);
        write_field(next, COUNT, 0usize);
        assert_eq!(make(info, 8, next, src.cast()), next);
        assert_eq!(lookup_facet(next, punct_id), punct);
        assert_eq!(read_field::<_, u32>(punct, 8), 2);
        dtor(info);
        if V <= 100 {
            old::imp_dtor::<V>(imp);
        } else {
            locimp_destroy(imp);
        }
        assert_eq!(read_field::<_, u32>(punct, 8), 1);
        let loc = [0, next as usize];
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            let data = if V < 140 {
                numpunct::legacy_punctuation::<V>(loc.as_ptr().add(1), kind)
            } else {
                numpunct::punctuation(&loc, kind)
            }
            .unwrap();
            assert_eq!((data.decimal, data.thousands), (b',' as u16, b'.' as u16));
            assert_eq!(data.grouping, [3]);
        }
        release::<V>(next.cast());
        raw.check();
        bytes.check();
    }

    #[test]
    fn make_facets_selects_categories_and_retains_inherited_snapshots() {
        unsafe {
            for dll in RUNTIMES {
                check_make::<140, 58>(dll);
            }
            check_make::<120, 58>("msvcp120.dll");
            check_make::<110, 58>("msvcp110.dll");
            check_make::<100, 58>("msvcp100.dll");
            check_make::<90, 82>("msvcp90.dll");
            check_make::<80, 82>("msvcp80.dll");
        }
    }

    unsafe fn check_named<const V: u32>(dll: &str) {
        let get = |name: &str| resolve(dll, name);
        let named: unsafe extern "win64" fn(*mut usize, *const c_char, i32) -> *mut usize =
            transmute(get("??0locale@std@@QEAA@PEBDH@Z"));
        let replace: unsafe extern "win64" fn(
            *mut usize,
            *const usize,
            *const c_char,
            i32,
        ) -> *mut usize = transmute(get("??0locale@std@@QEAA@AEBV01@PEBDH@Z"));
        let combine: unsafe extern "win64" fn(
            *mut usize,
            *const usize,
            *const usize,
            i32,
        ) -> *mut usize = transmute(get("??0locale@std@@QEAA@AEBV01@0H@Z"));
        let dtor: unsafe extern "win64" fn(*mut usize) = transmute(get("??1locale@std@@QEAA@XZ"));
        let mut a = Storage::<10>::new();
        let mut b = Storage::<10>::new();
        let mut c = Storage::<10>::new();
        let (first, second, third) = (a.guest(), b.guest(), c.guest());
        let old = abi::<V>();
        assert!(named(null_mut(), c"C".as_ptr(), 8).is_null());
        assert_eq!(named(first, c"de-DE".as_ptr(), 0x3f), first);
        assert!(replace(second, null(), c"C".as_ptr(), 8).is_null());
        assert_eq!(replace(second, first, c"C".as_ptr(), 8), second);
        assert!(combine(third, first, null(), 8).is_null());
        assert_eq!(combine(third, second, first, 8), third);
        let index = Family::NumPunct.id::<V>(Kind::Short);
        let original = old.locale_getfacet(first, index);
        assert!(!original.is_null());
        assert_ne!(old.locale_getfacet(second, index), original);
        assert_eq!(old.locale_getfacet(third, index), original);
        let ctype = Family::Ctype.id::<V>(Kind::Char);
        assert_eq!(
            old.locale_getfacet(first, ctype),
            old.locale_getfacet(second, ctype)
        );
        assert_eq!(read_field::<_, u32>(original, 8), 2);
        dtor(first);
        dtor(second);
        assert_eq!(read_field::<_, u32>(original, 8), 1);
        let punct = numpunct::legacy_punctuation::<V>(third, Kind::Short).unwrap();
        assert_eq!(punct.decimal, b',' as u16);
        dtor(third);
        a.check();
        b.check();
        c.check();
    }

    #[test]
    fn legacy_named_locale_constructors_clone_replace_and_combine() {
        unsafe {
            check_named::<60>("msvcp60.dll");
            check_named::<80>("msvcp80.dll");
            check_named::<90>("msvcp90.dll");
        }
    }
}
