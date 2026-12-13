//! NT-facing form of the guest registry root overrides. Wine 12.0-rc2
//! dlls/kernelbase/registry.c (Marcus Meissner, Matthew Becker, Sylvain
//! St-Germain, Alexandre Julliard, Dmitry Timoshkov and Nikolay Sivov).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ntdll;
use crate::types::{err, HANDLE, NTSTATUS};

pub unsafe extern "win64" fn RemapPredefinedHandleInternal(
    root: HANDLE,
    target: HANDLE,
) -> NTSTATUS {
    // RegOverridePredefKey keeps its own Arc, retires watches and swaps
    // the predefined root under the registry lock.
    match crate::advapi32::RegOverridePredefKey(root, target) {
        0 => 0,
        err::ERROR_INVALID_HANDLE => ntdll::STATUS_INVALID_HANDLE,
        1018 => 0xc000_017cu32 as i32, // STATUS_KEY_DELETED
        _ => ntdll::STATUS_UNSUCCESSFUL,
    }
}

pub unsafe extern "win64" fn DisablePredefinedHandleTableInternal(root: HANDLE) -> NTSTATUS {
    // The guest registry resolves non-overridden roots afresh on each
    // use. Retiring the current reference is the only cache invalidation.
    RemapPredefinedHandleInternal(root, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_status_is_native_not_a_dos_error() {
        unsafe {
            let root = 0x8000_0005usize as HANDLE;
            assert_eq!(DisablePredefinedHandleTableInternal(root), 0);
            assert_eq!(
                RemapPredefinedHandleInternal(root, 1usize as HANDLE),
                ntdll::STATUS_INVALID_HANDLE
            );
            assert_eq!(
                DisablePredefinedHandleTableInternal(std::ptr::null_mut()),
                ntdll::STATUS_INVALID_HANDLE
            );
        }
    }
}
