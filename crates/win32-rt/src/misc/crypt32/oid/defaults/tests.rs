//! Wincrypt.h defaults and per-call reference ownership. No provider DLL loads.

use super::super::GuestEntry;
use crate::misc::crypt32::{
    CryptFreeOIDFunctionAddress as release, CryptGetDefaultOIDDllList as list,
    CryptGetDefaultOIDFunctionAddress as address, CryptInitOIDFunctionSet as init,
    CryptInstallOIDFunctionAddress as install,
};
use crate::types::{err, FALSE, TRUE};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

#[test]
fn default_lists_reject_truncated_or_hidden_names() {
    for units in [
        vec![65],
        vec![65, 0],
        vec![0, 65, 0, 0],
        vec![65, 0, 0, 66, 0, 0],
    ] {
        assert_eq!(super::checked_list(units), Err(err::ERROR_INVALID_DATA));
    }
    assert_eq!(super::checked_list(vec![0, 0]), Ok(vec![0]));
    let two = vec![65, 0, 66, 67, 0, 0];
    assert_eq!(super::checked_list(two.clone()), Ok(two));
}

#[test]
fn default_list_absent_keys_have_one_terminator_and_report_required_wide_units() {
    unsafe {
        let set = init(c"Test.Crypt32.EmptyDefaults".as_ptr().cast(), 0);
        let mut raw = [0xa5u8; 9];
        let size = raw.as_mut_ptr().add(1).cast::<u32>();
        let output = raw.as_mut_ptr().add(5).cast::<u16>();
        assert_eq!(list(set, 1, null_mut(), size), TRUE);
        assert_eq!(size.read_unaligned(), 1);
        size.write_unaligned(0);
        assert_eq!(list(set, 1, output, size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(size.read_unaligned(), 1);
        assert_eq!(output.read_unaligned(), 0xa5a5);
        assert_eq!(list(set, 1, output, size), TRUE);
        assert_eq!(output.read_unaligned(), 0);
        assert_eq!(raw[0], 0xa5);
        assert_eq!(raw[7..], [0xa5, 0xa5]);
        assert_eq!(list(set, 1, size.cast(), size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(size.read_unaligned(), 1);
        assert_eq!(list(null_mut(), 1, output, size), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(list(set, 1, output, null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn installed_defaults_snapshot_and_consume_exactly_one_reference_per_step() {
    unsafe {
        let name = c"Test.Crypt32.LocalDefaults".as_ptr().cast();
        let set = init(name, 0);
        let entry = |address| GuestEntry {
            oid: c"DEFAULT".as_ptr().cast(),
            address,
        };
        let batch = [
            entry(0x1_0000_0001),
            GuestEntry {
                oid: c"1.2.3.4".as_ptr().cast(),
                address: 0x2_0000_0002,
            },
            entry(0x3_0000_0003),
        ];
        assert_eq!(
            install(null_mut(), 1, name, 3, batch.as_ptr().cast(), 0),
            TRUE
        );
        let mut raw = [0u8; 17];
        let function = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
        let reference = function.add(1);
        assert_eq!(address(set, 2, null(), 0, function, reference), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(address(set, 1, null(), 0, function, reference), TRUE);
        assert_eq!(function.read_unaligned() as usize, batch[0].address);
        let first = reference.read_unaligned();
        assert!(!first.is_null());
        let before = entry(0x4_0000_0004);
        assert_eq!(
            install(null_mut(), 1, name, 1, (&raw const before).cast(), 1),
            TRUE
        );
        assert_eq!(address(set, 0x10001, null(), 0, function, reference), TRUE);
        assert_eq!(function.read_unaligned() as usize, batch[2].address);
        assert_eq!(release(first, 0), FALSE);
        let last = reference.read_unaligned();
        assert_eq!(address(set, 1, null(), 0, function, reference), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert!(function.read_unaligned().is_null());
        assert!(reference.read_unaligned().is_null());
        assert_eq!(release(last, 0), FALSE);
        assert_eq!(address(set, 1, null(), 0, function, reference), TRUE);
        assert_eq!(function.read_unaligned() as usize, before.address);
        let stale = reference.read_unaligned();
        assert_eq!(address(set, 2, null(), 0, function, reference), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(release(stale, 0), FALSE);
        assert!(reference.read_unaligned().is_null());
    }
}

#[test]
fn explicit_default_codec_uses_the_builtin_export_and_preserves_prior_references() {
    unsafe {
        let name = c"WVTAsn1SpcLinkDecode".as_ptr().cast();
        let set = init(name, 0);
        let dll = crate::strings::to_wide_z("WINTRUST.dll");
        let mut function = null_mut();
        let mut reference = null_mut();
        for _ in 0..2 {
            let previous = reference;
            assert_eq!(
                address(set, 1, dll.as_ptr(), 0, &mut function, &mut reference),
                TRUE
            );
            assert_eq!(
                function,
                crate::misc::wintrust::WVTAsn1SpcLinkDecode as *const () as *mut c_void
            );
            assert!(!reference.is_null());
            assert_ne!(reference, previous);
            if !previous.is_null() {
                assert_eq!(release(previous, 0), TRUE);
            }
        }
        let previous = reference;
        let outside = crate::strings::to_wide_z(r"C:\wintrust.dll");
        assert_eq!(
            address(set, 1, outside.as_ptr(), 0, &mut function, &mut reference),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert!(function.is_null() && reference.is_null());
        assert_eq!(release(previous, 0), TRUE);
        assert_eq!(release(previous, 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}
