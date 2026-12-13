// std::time_base has no data members beyond locale::facet. Its own
// vptr, base chain, and the width of _Refs vary with the MSVC version.

use super::{deleting_dtor, facet_decref, facet_incref, locale, write_field, Facet, Ptr, Table};
use crate::misc::msvcp140::rtti::register_slots;

const TIME: &[u8] = b".?AUtime_base@std@@";
const FACET: &[u8] = b".?AVfacet@locale@std@@";
const BASE: &[u8] = b".?AV_Facet_base@std@@";

static EARLY: Table<1, 2> = Table::new(
    &raw const EARLY,
    [TIME, FACET],
    [Ptr(delete::<100> as *const ())],
);
static VC11: Table<3, 3> = Table::new(
    &raw const VC11,
    [TIME, FACET, BASE],
    [
        Ptr(delete::<110> as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
    ],
);
pub(in crate::misc) static VC14: Table<3, 4> = Table::new(
    &raw const VC14,
    [TIME, FACET, BASE, b".?AU_Crt_new_delete@std@@"],
    [
        Ptr(delete::<140> as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
    ],
);

pub(super) fn register() {
    register_slots(&EARLY.slots);
    register_slots(&VC11.slots);
    register_slots(&VC14.slots);
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if !this.is_null() {
        super::super::ensure_vtables_registered();
        let slots = if V < 110 {
            write_field(this, 8, refs);
            EARLY.slots.as_ptr()
        } else {
            // The high word is padding. Do not initialize it as a size_t.
            write_field(this, 8, refs as u32);
            if V < 140 {
                VC11.slots.as_ptr()
            } else {
                VC14.slots.as_ptr()
            }
        };
        write_field(this, 0, slots);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(this: *mut Facet) {
    ctor::<V>(this, 0);
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(this: *mut Facet) {
    if V < 110 {
        locale::legacy::facet100_dtor(this);
    } else if V < 140 {
        locale::facet_base::ctor::<false>(this.cast());
    } else {
        locale::facet_base::ctor::<true>(this.cast());
    }
}

unsafe extern "win64" fn delete<const V: u32>(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| dtor::<V>(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::transmute;

    #[test]
    fn time_base_fits_one_facet_and_destroys_to_the_matching_parent() {
        unsafe {
            for version in [60, 80, 90, 100, 110, 120, 140, 0] {
                let dll = if version == 0 {
                    "msvcp_win.dll".to_owned()
                } else {
                    format!("msvcp{version}.dll")
                };
                let get =
                    |name| crate::lookup(&dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
                let build: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                    transmute(get("??0time_base@std@@QEAA@_K@Z"));
                let default: unsafe extern "win64" fn(*mut Facet) =
                    transmute(get("??_Ftime_base@std@@QEAAXXZ"));
                let destroy: unsafe extern "win64" fn(*mut Facet) =
                    transmute(get("??1time_base@std@@UEAA@XZ"));
                let mut storage = [0xacu8; 18];
                let object = storage.as_mut_ptr().add(1).cast::<Facet>();
                let vptr = || object.cast::<*const Ptr>().read_unaligned();
                let refs = || object.cast::<u8>().add(8).cast::<usize>().read_unaligned();
                let old = (60..=100).contains(&version);
                assert!(build(std::ptr::null_mut(), 1).is_null());
                assert_eq!(build(object, 0x1_00000002), object);
                assert_eq!(
                    refs(),
                    if old {
                        0x1_00000002
                    } else {
                        0xacacacac_00000002
                    }
                );
                let table = vptr();
                for index in 0..if old { 1 } else { 3 } {
                    let addr = table.add(index).read_unaligned().0;
                    assert!(!addr.is_null());
                    crate::audit_guest_callable(addr as usize, "time_base").unwrap();
                }
                if version == 0 {
                    assert_eq!(table, get("??_7time_base@std@@6B@").cast());
                }
                destroy(object);
                let parent = if old {
                    locale::legacy::FACET100.slots.as_ptr()
                } else if (110..=120).contains(&version) {
                    locale::facet_base::VC11.slots.as_ptr()
                } else {
                    locale::facet_base::VC14.slots.as_ptr()
                };
                assert_eq!(vptr(), parent);
                default(object);
                assert_eq!(table, vptr());
                assert_eq!(refs(), if old { 0 } else { 0xacacacac_00000000 });
                let drop: unsafe extern "win64" fn(*mut Facet, u32) -> *mut Facet =
                    transmute(table.read_unaligned().0);
                assert_eq!(drop(object, 0), object);
                assert_eq!(vptr(), parent);
                assert_eq!([storage[0], storage[17]], [0xac; 2]);
            }
        }
    }
}
