// Wine 12.0-rc2 dlls/softpub/softpub.spec and dlls/wintrust/wintrust.spec.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! The legacy provider exposes the same callbacks and shared provider
//! state as WinTrust. Only the explicitly numbered public slots apply.

pub use super::wintrust::{
    DriverCleanupPolicy, DriverFinalPolicy, DriverInitializePolicy, FindCertsByIssuer,
    GenericChainCertificateTrust, GenericChainFinalProv, HTTPSCertificateTrust, HTTPSFinalProv,
    OfficeCleanupPolicy, OfficeInitializePolicy, OpenPersonalTrustDBDialog, SoftpubAuthenticode,
    SoftpubCheckCert, SoftpubCleanup, SoftpubDefCertInit, SoftpubDumpStructure,
    SoftpubFreeDefUsageCallData, SoftpubInitialize, SoftpubLoadDefUsageCallData,
    SoftpubLoadMessage, SoftpubLoadSignature,
};
// @exports DriverCleanupPolicy DriverFinalPolicy DriverInitializePolicy
// @exports FindCertsByIssuer GenericChainCertificateTrust GenericChainFinalProv
// @exports HTTPSCertificateTrust HTTPSFinalProv OfficeCleanupPolicy
// @exports OfficeInitializePolicy OpenPersonalTrustDBDialog SoftpubAuthenticode
// @exports SoftpubCheckCert SoftpubCleanup SoftpubDefCertInit
// @exports SoftpubDumpStructure SoftpubInitialize SoftpubLoadMessage
// @exports SoftpubLoadSignature

// @exports SoftpubFreeDefUsageCallData SoftpubLoadDefUsageCallData
pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GenericChainCertificateTrust"),
    (2, "GenericChainFinalProv"),
    (3, "HTTPSCertificateTrust"),
    (4, "SoftpubDefCertInit"),
    (5, "SoftpubFreeDefUsageCallData"),
    (6, "SoftpubLoadDefUsageCallData"),
    (10, "DriverCleanupPolicy"),
    (11, "DriverFinalPolicy"),
    (12, "DriverInitializePolicy"),
    (13, "FindCertsByIssuer"),
    (14, "HTTPSFinalProv"),
    (15, "OfficeCleanupPolicy"),
    (16, "OfficeInitializePolicy"),
    (17, "OpenPersonalTrustDBDialog"),
    (18, "SoftpubAuthenticode"),
    (19, "SoftpubCheckCert"),
    (20, "SoftpubCleanup"),
    (21, "SoftpubDumpStructure"),
    (22, "SoftpubInitialize"),
    (23, "SoftpubLoadMessage"),
    (24, "SoftpubLoadSignature"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    #[test]
    fn provider_slots_resolve_only_to_their_named_forward() {
        for &(slot, name) in ORDINALS {
            let entry = crate::lookup("softpub.dll", name).expect(name);
            assert_eq!(crate::lookup_ordinal("softpub.dll", slot), Some(entry));
            assert!(crate::lookup("wintrust.dll", name).is_some(), "{name}");
        }
    }

    #[test]
    fn provider_step_callbacks_have_only_their_own_fixed_slots() {
        type Init = unsafe extern "win64" fn(*mut c_void) -> i32;
        for (slot, name, handler) in [
            (4, "SoftpubDefCertInit", SoftpubDefCertInit as Init),
            (22, "SoftpubInitialize", SoftpubInitialize as Init),
        ] {
            let entry = crate::lookup("softpub.dll", name).expect(name);
            assert_eq!(crate::lookup_ordinal("softpub.dll", slot), Some(entry));
            let owner = crate::lookup("wintrust.dll", name).expect(name);
            unsafe {
                let mut data = [0u8; 88];
                let mut steps = [0u32; 38];
                data.as_mut_ptr()
                    .add(80)
                    .cast::<*const u32>()
                    .write_unaligned(steps.as_ptr());
                for call in [
                    handler,
                    std::mem::transmute::<*const (), Init>(entry),
                    std::mem::transmute::<*const (), Init>(owner),
                ] {
                    steps[30] = 0;
                    assert_eq!(call(data.as_mut_ptr().cast()), 0);
                    steps[30] = 7;
                    assert_eq!(call(data.as_mut_ptr().cast()), 1);
                }
            }
            for dll in [
                "wintrust.dll",
                "sfc.dll",
                "sfc_os.dll",
                "mscat32.dll",
                "tbs.dll",
            ] {
                assert_ne!(crate::lookup_ordinal(dll, slot), Some(entry));
            }
        }
        for name in [
            "CryptCATOpen",
            "WinVerifyTrust",
            "Tbsi_GetDeviceInfo",
            "SfcIsFileProtected",
        ] {
            assert_eq!(crate::lookup("softpub.dll", name), None);
        }
    }
}
