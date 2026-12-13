// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,string.c,locale.c}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6/8/9 money_base and the static money_put iterator algorithms.
//! MSVC 9.0 xlocmon lines 20-40 and 881-895 define the empty base,
//! _Put and _Rep. These methods do not receive a money_put object.
//! Wine msvcp90.h:508,551 and string.c:4626-4651 define both iterator
//! layouts. Win64 passes the output iterator by value indirectly, after
//! a hidden result pointer. VC6 uses a character pointer for the source.

use super::{
    super::{
        locale::{
            legacy::{facet100_ctor, facet100_dtor},
            OutputIterator,
        },
        num_put::early,
    },
    deleting_dtor, read_field, register_slots, write_field, Facet, Ptr, Table, BASE, FACET,
    MONETARY,
};
use std::ptr::{null, null_mut};

pub(in crate::misc) mod punct;
pub(in crate::misc) mod facets;

static MONEY_BASE: Table<1, 2> = Table::new(
    &raw const MONEY_BASE,
    [BASE, FACET],
    [Ptr(delete as *const ())],
);

pub(super) fn register() {
    register_slots(&MONEY_BASE.slots);
    punct::register();
    facets::register();
}

pub(in crate::misc) unsafe extern "win64" fn base_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if !facet100_ctor(this, refs).is_null() {
        write_field(this, 0, MONEY_BASE.slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_default(this: *mut Facet) {
    base_refs(this, 0);
}

pub(in crate::misc) unsafe extern "win64" fn base_dtor(this: *mut Facet) {
    facet100_dtor(this)
}

unsafe extern "win64" fn delete(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| base_dtor(p))
}

// The VC6 _Getcat signatures are static queries with no output argument.
// The return value is the LC_MONETARY category from xlocinfo.h.
pub(in crate::misc) extern "win64" fn category60() -> usize {
    MONETARY
}

pub(in crate::misc) unsafe extern "win64" fn put<const V: u32, const K: u8>(
    out: *mut OutputIterator,
    first: *const OutputIterator,
    source: *const u8,
    count: usize,
) -> *mut OutputIterator {
    if out.is_null() || first.is_null() || (source.is_null() && count != 0) {
        return null_mut();
    }
    let data = if V == 60 || count == 0 {
        source
    } else {
        // _String_const_iterator stores its position after its owner.
        read_field(source, 8)
    };
    early::put_text::<V, K>(null(), out, first, data, count)
}

// A static _Rep has the unit in R8B for char, R8W for the two
// wide specializations. Do not rely on zero/sign extension by the guest.
pub(in crate::misc) unsafe extern "win64" fn rep_narrow<const V: u32>(
    out: *mut OutputIterator,
    first: *const OutputIterator,
    unit: u8,
    count: usize,
) -> *mut OutputIterator {
    early::rep::<V, b'D'>(null(), out, first, u16::from(unit), count)
}

pub(in crate::misc) unsafe extern "win64" fn rep<const V: u32, const K: u8>(
    out: *mut OutputIterator,
    first: *const OutputIterator,
    unit: u16,
    count: usize,
) -> *mut OutputIterator {
    early::rep::<V, K>(null(), out, first, unit, count)
}

#[cfg(test)]
mod tests {
    use super::super::super::BasicStreambuf;
    use super::*;
    use crate::{
        misc::{msvcp60, msvcp80, msvcp90},
        Export,
    };
    use std::mem::{offset_of, transmute};

    const DLLS: [(u32, &[Export]); 3] = [
        (60, msvcp60::EXTRA_EXPORTS),
        (80, msvcp80::EXTRA_EXPORTS),
        (90, msvcp90::EXTRA_EXPORTS),
    ];

    fn lookup(exports: &[Export], name: &str) -> *const () {
        let mut found = exports.iter().filter(|x| x.name == name);
        let addr = found
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!addr.is_null() && found.next().is_none());
        addr
    }

    #[test]
    fn money_base_has_only_the_legacy_facet_header_and_64_bit_reference_count() {
        unsafe {
            for (_, exports) in DLLS {
                let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                    transmute(lookup(exports, "??0money_base@std@@QEAA@_K@Z"));
                let default: unsafe extern "win64" fn(*mut Facet) =
                    transmute(lookup(exports, "??_Fmoney_base@std@@QEAAXXZ"));
                let dtor: unsafe extern "win64" fn(*mut Facet) =
                    transmute(lookup(exports, "??1money_base@std@@UEAA@XZ"));
                let mut storage = [0x55u8; 18];
                let p = storage.as_mut_ptr().add(1).cast::<Facet>();
                default(p);
                assert_eq!(read_field::<_, usize>(p, 8), 0);
                assert_eq!(read_field::<_, *const Ptr>(p, 0), MONEY_BASE.slots.as_ptr());
                dtor(p);
                let base = read_field::<_, *const Ptr>(p, 0);
                assert_ne!(base, MONEY_BASE.slots.as_ptr());
                let refs = 0x1_0000_0002usize;
                assert_eq!(ctor(p, refs), p);
                assert_eq!(read_field::<_, usize>(p, 8), refs);
                let vt = read_field::<_, *const Ptr>(p, 0);
                let destroy: unsafe extern "win64" fn(*mut Facet, u32) -> *mut Facet =
                    transmute(vt.read_unaligned().0);
                assert_eq!(destroy(p, 0), p);
                assert_eq!(read_field::<_, *const Ptr>(p, 0), base);
                assert_eq!([storage[0], storage[17]], [0x55; 2]);
            }
        }
    }

    #[test]
    fn vc6_category_queries_have_no_facet_argument() {
        for tag in ["D", "G"] {
            for class in [
                format!("?$_Mpunct@{tag}"),
                format!("?$moneypunct@{tag}$00"),
                format!("?$moneypunct@{tag}$0A@"),
                format!(
                    "?$money_get@{tag}V?$istreambuf_iterator@{tag}U?$char_traits@{tag}@std@@@std@@"
                ),
                format!(
                    "?$money_put@{tag}V?$ostreambuf_iterator@{tag}U?$char_traits@{tag}@std@@@std@@"
                ),
            ] {
                let name = format!("?_Getcat@{class}@std@@SA_KXZ");
                let query: extern "win64" fn() -> usize =
                    unsafe { transmute(lookup(msvcp60::EXTRA_EXPORTS, &name)) };
                assert_eq!(query(), 3);
            }
        }
    }

    type Put = unsafe extern "win64" fn(
        *mut OutputIterator,
        *const OutputIterator,
        *const u8,
        usize,
    ) -> *mut OutputIterator;
    type Rep<T> = unsafe extern "win64" fn(
        *mut OutputIterator,
        *const OutputIterator,
        T,
        usize,
    ) -> *mut OutputIterator;

    #[test]
    fn static_put_and_rep_preserve_iterator_prefix_and_propagate_overflow() {
        unsafe {
            for (v, exports) in DLLS {
                for tag in ["D", "G", "_W"] {
                    if v == 60 && tag == "_W" {
                        continue;
                    }
                    let itr = format!("?$ostreambuf_iterator@{tag}U?$char_traits@{tag}@std@@");
                    let method = format!("?$money_put@{tag}V{itr}@std@@@std@@CA?AV{itr}@2@V32@");
                    let src = if v == 60 {
                        format!("PEB{tag}")
                    } else {
                        format!("V?$_String_const_iterator@{tag}U?$char_traits@{tag}@std@@V?$allocator@{tag}@2@@2@")
                    };
                    let put: Put = transmute(lookup(exports, &format!("?_Put@{method}{src}_K@Z")));
                    let repeat = lookup(exports, &format!("?_Rep@{method}{tag}_K@Z"));

                    let unit = if tag == "D" { 1 } else { 2 };
                    let mut sb = [0u8; 114];
                    let buffer = sb.as_mut_ptr().add(1);
                    let fields = buffer.add(if v == 60 { 0 } else { 8 });
                    let mut bytes = [0x55u8; 12];
                    let start = bytes.as_mut_ptr().add(1);
                    let mut next = start;
                    let mut left = 5i32;
                    write_field(fields, offset_of!(BasicStreambuf, ipnext), &raw mut next);
                    write_field(fields, offset_of!(BasicStreambuf, ipcount), &raw mut left);

                    let prefix = if v == 80 { 8 } else { 0 };
                    let mut raw = [0x77u8; 74];
                    let first = raw.as_mut_ptr().add(1);
                    let second = first.add(24);
                    let third = second.add(24);
                    write_field(first, prefix, 0u8);
                    write_field(first, prefix + 8, buffer);
                    let mut text = [0u8; 8];
                    let data = text.as_mut_ptr().add(1);
                    for (i, ch) in [65u16, 0, 66].into_iter().enumerate() {
                        if unit == 1 {
                            data.add(i).write(ch as u8);
                        } else {
                            data.cast::<u16>().add(i).write_unaligned(ch);
                        }
                    }
                    let mut arg = [0u8; 17];
                    let src = if v == 60 {
                        data
                    } else {
                        let obj = arg.as_mut_ptr().add(1);
                        write_field(obj, 0, text.as_ptr());
                        write_field(obj, 8, data);
                        obj
                    };
                    assert!(put(second.cast(), first.cast(), null(), 1).is_null());
                    assert_eq!(left, 5);
                    assert_eq!(put(second.cast(), first.cast(), src, 3), second.cast());
                    assert_eq!(left, 2);
                    assert_eq!(read_field::<_, u8>(second, prefix), 0);
                    assert_eq!(read_field::<_, *mut u8>(second, prefix + 8), buffer);
                    let repeated = if unit == 1 {
                        let rep: Rep<u8> = transmute(repeat);
                        assert_eq!(rep(third.cast(), second.cast(), 0xe5, 3), third.cast());
                        0xe5
                    } else {
                        let rep: Rep<u16> = transmute(repeat);
                        assert_eq!(rep(third.cast(), second.cast(), 0x2665, 3), third.cast());
                        0x2665
                    };
                    assert_eq!(left, 0);
                    assert_eq!(next, start.add(5 * unit));
                    assert_eq!(read_field::<_, u8>(second, prefix), 0);
                    assert_eq!(read_field::<_, u8>(third, prefix), 1);
                    assert_eq!(read_field::<_, *mut u8>(third, prefix + 8), buffer);
                    if prefix != 0 {
                        assert_eq!(read_field::<_, usize>(third, 0), 0x7777_7777_7777_7777);
                    }
                    for (i, x) in [65u16, 0, 66, repeated, repeated].into_iter().enumerate() {
                        if unit == 1 {
                            assert_eq!(start.add(i).read(), x as u8);
                        } else {
                            assert_eq!(start.cast::<u16>().add(i).read_unaligned(), x);
                        }
                    }
                    assert_eq!([bytes[0], bytes[1 + 5 * unit]], [0x55; 2]);
                    assert_eq!([raw[0], raw[49 + prefix + 16]], [0x77; 2]);
                }
            }
        }
    }
}
