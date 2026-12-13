//! MSVCRT uses unqualified exception names. VC80 and later use the std
//! namespace (Wine 12.0-rc2, dlls/msvcrt/cpp.c). The object layout and
//! Win64 cast ABI are shared, but the two sets of catch types are distinct.

use crate::ucrt::cxx::throw_legacy_rtti_failure;
use std::ffi::c_void;

pub unsafe extern "win64" fn __RTCastToVoid(object: *mut c_void) -> *mut c_void {
    super::cast_to_void(object, throw_legacy_rtti_failure)
}

pub unsafe extern "win64" fn __RTDynamicCast(
    inptr: *mut u8,
    vfdelta: i32,
    src_type: *const u8,
    dst_type: *const u8,
    is_reference: i32,
) -> *mut u8 {
    super::cast_to_type(
        inptr,
        vfdelta,
        src_type,
        dst_type,
        is_reference,
        throw_legacy_rtti_failure,
    )
}

pub unsafe extern "win64" fn __RTtypeid(inptr: *mut u8) -> *const u8 {
    super::object_type(inptr, throw_legacy_rtti_failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_vc80_rtti_exports_use_the_legacy_throw_entry_points() {
        type DynamicCast =
            unsafe extern "win64" fn(*mut u8, i32, *const u8, *const u8, i32) -> *mut u8;
        let cast: DynamicCast = __RTDynamicCast;
        let void: unsafe extern "win64" fn(*mut c_void) -> *mut c_void = __RTCastToVoid;
        let typeid: unsafe extern "win64" fn(*mut u8) -> *const u8 = __RTtypeid;
        for (name, old, new) in [
            (
                "__RTCastToVoid",
                void as *const (),
                super::super::__RTCastToVoid as *const (),
            ),
            (
                "__RTDynamicCast",
                cast as *const (),
                super::super::__RTDynamicCast as *const (),
            ),
            (
                "__RTtypeid",
                typeid as *const (),
                super::super::__RTtypeid as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("msvcrt.dll", name), Some(old), "{name}");
            assert_eq!(crate::lookup("vcruntime140.dll", name), Some(new), "{name}");
            assert_ne!(old, new);
        }
    }
}
