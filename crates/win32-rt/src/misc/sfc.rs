//! Public SFC forwards from Wine 12.0-rc2 dlls/sfc/sfc.spec to sfc_os.
//! Copyright the Wine project authors (LGPL-2.1-or-later).

use crate::misc::sfc_os;
use crate::{Export, Ptr};

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "#3", ptr: Ptr(sfc_os::SfcConnectToServer as *const ()) },
    Export { name: "SRSetRestorePoint", ptr: Ptr(sfc_os::SRSetRestorePointA as *const ()) },
    Export { name: "SRSetRestorePointA", ptr: Ptr(sfc_os::SRSetRestorePointA as *const ()) },
    Export { name: "SRSetRestorePointW", ptr: Ptr(sfc_os::SRSetRestorePointW as *const ()) },
    Export { name: "SfpVerifyFile", ptr: Ptr(sfc_os::SfpVerifyFile as *const ()) },
    Export { name: "SfcGetNextProtectedFile", ptr: Ptr(sfc_os::SfcGetNextProtectedFile as *const ()) },
    Export { name: "SfcIsFileProtected", ptr: Ptr(sfc_os::SfcIsFileProtected as *const ()) },
    Export { name: "SfcIsKeyProtected", ptr: Ptr(sfc_os::SfcIsKeyProtected as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[(3, "#3")];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR};
    use std::ptr::{null, null_mut};

    #[test]
    fn all_nine_hidden_sfc_slots_have_their_own_sfc_os_target() {
        let mut targets = Vec::new();
        for (index, name) in [
            "SfcInitProt",
            "SfcTerminateWatcherThread",
            "SfcConnectToServer",
            "SfcClose",
            "SfcFileException",
            "SfcInitiateScan",
            "SfcInstallProtectedFiles",
            "SfpInstallCatalog",
            "SfpDeleteCatalog",
        ]
        .iter()
        .enumerate()
        {
            let ordinal = (index + 1) as u16;
            let err_before = 0x7200 + u32::from(ordinal);
            let ptr = crate::lookup_ordinal("sfc.dll", ordinal).expect(name);
            assert_eq!(Some(ptr), crate::lookup("sfc_os.dll", name));
            assert!(!crate::is_wine_stub(ptr));
            assert_eq!(crate::lookup("sfc.dll", name), None);
            assert_eq!(crate::lookup("sfc.dll", &format!("#{ordinal}")), None);
            assert_eq!(crate::lookup_ordinal("sfc_os.dll", ordinal), None);
            crate::teb::set_last_error(err_before);
            unsafe {
                match ordinal {
                    2 | 4 => {
                        let call: unsafe extern "win64" fn() = std::mem::transmute(ptr);
                        call();
                    }
                    3 => {
                        let call: unsafe extern "win64" fn(u32) -> u32 = std::mem::transmute(ptr);
                        assert_eq!(call(0), 0);
                    }
                    _ => {
                        let call: unsafe extern "win64" fn() -> u32 = std::mem::transmute(ptr);
                        let expected = match ordinal {
                            1 | 8 | 9 => err::ERROR_CALL_NOT_IMPLEMENTED,
                            5..=7 => 0,
                            _ => unreachable!(),
                        };
                        assert_eq!(call(), expected);
                    }
                }
            }
            assert_eq!(crate::teb::last_error(), err_before);
            targets.push(ptr);
        }
        for (a, b) in [(1, 8), (1, 9), (2, 4), (5, 6), (5, 7)] {
            assert_eq!(targets[a - 1], targets[b - 1]);
        }
    }

    #[test]
    fn exports_forward_the_queries_and_keep_the_connection_slot_anonymous() {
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
            assert!(crate::lookup(dll, "#3").is_none());
            let named = crate::lookup(dll, "SfcConnectToServer");
            let anonymous = crate::lookup_ordinal(dll, 3);
            if dll == "sfc_os.dll" {
                assert!(named.is_some());
                assert!(anonymous.is_none());
                assert!(crate::lookup(dll, "SRSetRestorePoint").is_none());
            } else {
                assert!(named.is_none());
                assert!(anonymous.is_some());
                assert_eq!(entry("SRSetRestorePoint"), entry("SRSetRestorePointA"));
            }
            let connect: unsafe extern "win64" fn(u32) -> u32 =
                unsafe { std::mem::transmute(named.or(anonymous).unwrap()) };
            crate::teb::set_last_error(0x1234);
            assert_eq!(unsafe { connect(0x89abcdef) }, 0);
            assert_eq!(crate::teb::last_error(), 0x1234);
            for name in ["SRSetRestorePointA", "SRSetRestorePointW", "SfpVerifyFile"] {
                assert!(crate::lookup(dll, name).is_some());
            }
        }
        assert!(crate::lookup("wintrust.dll", "SfcIsFileProtected").is_none());
    }
}
