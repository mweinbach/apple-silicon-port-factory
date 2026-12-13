//! Adapted from Wine 12.0-rc2 dlls/wintrust/{softpub.c,tests/softpub.c}
//! and include/wintrust.h. Copyright 2007, 2010 Juan Lang, 2010 Andrey
//! Turkin and 2016 Mark Jansen. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Both initialization callbacks report the existing WVT initialization
//! step. Neither callback performs authentication or a final policy check.

use super::CryptProviderData;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use std::ffi::c_void;
use std::mem::offset_of;

const FINAL_WVTINIT: usize = 30;
const ERRORS: usize = offset_of!(CryptProviderData, padw_trust_step_errors);
const _: () = assert!(ERRORS == 80);

unsafe fn read<const N: usize>(base: usize, offset: usize) -> Option<[u8; N]> {
    let size = offset.checked_add(N)?;
    if base == 0
        || !guest_io_accessible(base, size, false)
        || crate::heap::size(base as *mut c_void).is_some_and(|n| n < size)
    {
        return None;
    }
    let mut bytes = [0; N];
    read_guest_io_bytes(base.checked_add(offset)? as *const u8, &mut bytes).ok()?;
    Some(bytes)
}

unsafe fn initialization_error(data: usize) -> Option<u32> {
    let size = u32::from_le_bytes(read(data, 0)?) as usize;
    if size != 0 && size < ERRORS + size_of::<usize>() {
        return None;
    }
    // Native tests pass a zero-initialized structure and cdwTrustStepErrors
    // equal to 0 or 1 with a full TRUSTERROR_MAX_STEPS array. The array slot,
    // not the reported count, determines the result.
    let errors = usize::from_le_bytes(read(data, ERRORS)?);
    Some(u32::from_le_bytes(read(errors, FINAL_WVTINIT * 4)?))
}

pub unsafe extern "win64" fn SoftpubInitialize(data: *mut c_void) -> i32 {
    i32::from(initialization_error(data as usize) != Some(0)) // S_FALSE or S_OK
}

pub unsafe extern "win64" fn SoftpubDefCertInit(data: *mut c_void) -> i32 {
    SoftpubInitialize(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_final_initialization_step_controls_both_callbacks() {
        unsafe {
            type Init = unsafe extern "win64" fn(*mut c_void) -> i32;
            for call in [SoftpubInitialize as Init, SoftpubDefCertInit as Init] {
                let mut data = [0u8; 2 + size_of::<CryptProviderData>()];
                let at = data.as_mut_ptr().add(1);
                let mut errors = [0u8; 2 + 38 * 4];
                let steps = errors.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(call(std::ptr::null_mut()), 1);
                assert_eq!(call(at.cast()), 1);
                at.add(ERRORS).cast::<*mut u32>().write_unaligned(steps);
                assert_eq!(call(at.cast()), 0);
                at.add(offset_of!(CryptProviderData, cdw_trust_step_errors))
                    .cast::<u32>()
                    .write_unaligned(1);
                assert_eq!(call(at.cast()), 0);
                errors.fill(0xba);
                assert_eq!(call(at.cast()), 1);
                steps.add(FINAL_WVTINIT).write_unaligned(0);
                let expected = (data, errors);
                crate::teb::set_last_error(0x5678);
                assert_eq!(call(at.cast()), 0);
                assert_eq!(crate::teb::last_error(), 0x5678);
                assert_eq!((data, errors), expected);
                at.cast::<u32>().write_unaligned(ERRORS as u32);
                assert_eq!(call(at.cast()), 1);
                at.cast::<u32>()
                    .write_unaligned(size_of::<CryptProviderData>() as u32);
                at.add(ERRORS)
                    .cast::<usize>()
                    .write_unaligned(usize::MAX - 8);
                assert_eq!(call(at.cast()), 1);
            }
        }
    }
}
