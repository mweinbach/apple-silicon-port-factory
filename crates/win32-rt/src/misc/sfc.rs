//! Public SFC forwards from Wine 12.0-rc2 dlls/sfc/sfc.spec to sfc_os.
//! Copyright the Wine project authors (LGPL-2.1-or-later).

use crate::misc::sfc_os;
use crate::{Export, Ptr};

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "SfcGetNextProtectedFile", ptr: Ptr(sfc_os::SfcGetNextProtectedFile as *const ()) },
    Export { name: "SfcIsFileProtected", ptr: Ptr(sfc_os::SfcIsFileProtected as *const ()) },
    Export { name: "SfcIsKeyProtected", ptr: Ptr(sfc_os::SfcIsKeyProtected as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR};
    use std::ptr::{null, null_mut};

    #[test]
    fn exports_forward_only_the_documented_queries() {
        type Next = unsafe extern "win64" fn(HANDLE, *mut sfc_os::ProtectedFileData) -> BOOL;
        type File = unsafe extern "win64" fn(HANDLE, LPCWSTR) -> BOOL;
        type Key = unsafe extern "win64" fn(HANDLE, LPCWSTR, u32) -> BOOL;
        let _: Next = sfc_os::SfcGetNextProtectedFile;
        let _: File = sfc_os::SfcIsFileProtected;
        let _: Key = sfc_os::SfcIsKeyProtected;
        for dll in ["sfc.dll", "sfc_os.dll", "ext-ms-win-wrp-sfc-l1-1-0.dll"] {
            let entry = |name| crate::lookup(dll, name).expect(name);
            unsafe {
                let next: Next = std::mem::transmute(entry("SfcGetNextProtectedFile"));
                let file: File = std::mem::transmute(entry("SfcIsFileProtected"));
                let key: Key = std::mem::transmute(entry("SfcIsKeyProtected"));
                assert_eq!(next(null_mut(), null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(file(null_mut(), null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(key(null_mut(), null(), 0), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            }
            assert!(crate::lookup(dll, "WinVerifyTrust").is_none());
            assert!(crate::lookup(dll, "SfcConnectToServer").is_none());
            assert!(crate::lookup_ordinal(dll, 3).is_none());
        }
        assert!(crate::lookup("wintrust.dll", "SfcIsFileProtected").is_none());
    }
}
