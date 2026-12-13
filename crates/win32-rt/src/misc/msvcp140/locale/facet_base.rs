// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI names and slot order checked against Wine 12.0-rc2
// dlls/msvcp90/locale.c, copyright 2010 Piotr Caban for CodeWeavers,
// and the msvcp110, msvcp120, msvcp140 and msvcp_win specifications.

//! Microsoft STL xfacet declares an abstract base with a virtual destructor
//! and pure virtual _Incref and _Decref. It owns just the vptr. Touching the
//! reference count of a concrete locale::facet here would write past the end
//! of the base. Clang's x86_64-pc-windows-msvc record and vtable dumps
//! confirm the eight-byte layout and the two _purecall entries.

use super::super::rtti::{deleting_dtor, register_slots, Table};
use crate::Ptr;
use std::ptr::{null_mut, write_unaligned};

macro_rules! base_table {
    ($name:ident, $purecall:path) => {
        pub(in crate::misc) static $name: Table<3, 1> = Table::new(
            &raw const $name,
            [b".?AV_Facet_base@std@@"],
            [
                Ptr(delete as *const ()),
                Ptr($purecall as *const ()),
                Ptr($purecall as *const ()),
            ],
        );
    };
}

base_table!(VC11, crate::msvcrt::startup::msvcr120_purecall);
base_table!(VC14, crate::misc::vcruntime140::_purecall);

pub(super) fn register_vtables() {
    register_slots(&VC11.slots);
    register_slots(&VC14.slots);
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const MODERN: bool>(
    this: *mut *const Ptr,
) -> *mut *const Ptr {
    if !this.is_null() {
        let table = if MODERN { &VC14 } else { &VC11 };
        write_unaligned(this, table.slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn copy<const MODERN: bool>(
    this: *mut *const Ptr,
    src: *const *const Ptr,
) -> *mut *const Ptr {
    if src.is_null() {
        return null_mut();
    }
    // A base constructor initializes its own vptr even for a derived source.
    ctor::<MODERN>(this)
}

pub(in crate::misc) unsafe extern "win64" fn assign(
    this: *mut *const Ptr,
    src: *const *const Ptr,
) -> *mut *const Ptr {
    // The implicit assignment operator preserves the destination's dynamic
    // type. There are no non-static data members to assign.
    if src.is_null() {
        null_mut()
    } else {
        this
    }
}

pub(in crate::misc) unsafe extern "win64" fn destroy(_this: *mut *const Ptr) {
    // The user-declared virtual destructor has an empty body. Only a
    // deleting destructor owns the allocation.
}

unsafe extern "win64" fn delete(this: *mut *const Ptr, flags: u32) -> *mut *const Ptr {
    deleting_dtor(this, flags, |p| destroy(p))
}

#[cfg(test)]
mod tests {
    use super::super::tests::Storage;
    use super::*;
    use std::mem::transmute;
    use std::ptr::{null, read_unaligned};

    type Object = *mut *const Ptr;

    #[test]
    fn abstract_base_lifecycle_uses_one_word_and_preserves_assignment_vptr() {
        for dll in [
            "msvcp110.dll",
            "msvcp120.dll",
            "msvcp140.dll",
            "msvcp_win.dll",
        ] {
            let resolve = |name| crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
            unsafe {
                let ctor: unsafe extern "win64" fn(Object) -> Object =
                    transmute(resolve("??0_Facet_base@std@@QEAA@XZ"));
                let copy: unsafe extern "win64" fn(Object, *const *const Ptr) -> Object =
                    transmute(resolve("??0_Facet_base@std@@QEAA@AEBV01@@Z"));
                let assign: unsafe extern "win64" fn(Object, *const *const Ptr) -> Object =
                    transmute(resolve("??4_Facet_base@std@@QEAAAEAV01@AEBV01@@Z"));
                let destroy: unsafe extern "win64" fn(Object) =
                    transmute(resolve("??1_Facet_base@std@@UEAA@XZ"));
                let vptr = resolve("??_7_Facet_base@std@@6B@").cast::<Ptr>();
                let derived = resolve("??_7facet@locale@std@@6B@").cast::<Ptr>();
                assert_ne!(vptr, derived);
                let mut a = Storage::<10>::new();
                let mut b = Storage::<10>::new();
                let x = a.guest();
                let y = b.guest();
                assert!(ctor(null_mut()).is_null());
                assert_eq!(ctor(x), x);
                assert_eq!(read_unaligned(x), vptr);
                write_unaligned(x, derived);
                assert!(copy(y, null()).is_null());
                assert_eq!(copy(y, x), y);
                assert_eq!(read_unaligned(y), vptr);
                assert_eq!(assign(x, y), x);
                assert_eq!(read_unaligned(x), derived);
                assert!(assign(x, null()).is_null());
                assert_eq!(read_unaligned(x), derived);
                destroy(x);
                // The two pure virtual slots terminate execution. Exercise
                // the deleting destructor in process, including flag zero.
                assert!(!read_unaligned(vptr.add(1)).0.is_null());
                assert!(!read_unaligned(vptr.add(2)).0.is_null());
                let delete: unsafe extern "win64" fn(Object, u32) -> Object =
                    transmute(read_unaligned(vptr).0);
                assert_eq!(delete(y, 0), y);
                a.check();
                b.check();
                let owned = crate::ucrt::heap::malloc(8).cast();
                assert!(!ctor(owned).is_null());
                assert_eq!(crate::heap::size(owned.cast()), Some(8));
                assert_eq!(delete(owned, 1), owned);
            }
        }
    }
}
