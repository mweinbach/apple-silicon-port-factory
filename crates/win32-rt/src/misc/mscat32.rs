// Wine 12.0-rc2 dlls/mscat32/mscat32.spec and include/mscat.h.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Legacy catalog entry points share the WinTrust implementation and
//! handles. A private DLL registration function is not interchangeable
//! with another provider's DllRegisterServer.

pub use super::wintrust::{
    CryptCATAdminAcquireContext, CryptCATAdminAddCatalog, CryptCATAdminCalcHashFromFileHandle,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCDFClose, CryptCATCDFEnumAttributes,
    CryptCATCDFEnumAttributesWithCDFTag, CryptCATCDFEnumCatAttributes, CryptCATCDFEnumMembers,
    CryptCATCDFEnumMembersByCDFTag, CryptCATCDFEnumMembersByCDFTagEx, CryptCATCDFOpen,
    CryptCATCatalogInfoFromContext, CryptCATClose, CryptCATEnumerateAttr, CryptCATEnumerateCatAttr,
    CryptCATEnumerateMember, CryptCATGetAttrInfo, CryptCATGetCatAttrInfo, CryptCATGetMemberInfo,
    CryptCATHandleFromStore, CryptCATOpen, CryptCATPersistStore, CryptCATPutAttrInfo,
    CryptCATPutCatAttrInfo, CryptCATPutMemberInfo, CryptCATStoreFromHandle, IsCatalogFile,
    MsCatConstructHashTag, MsCatFreeHashTag,
};
// @exports MsCatConstructHashTag MsCatFreeHashTag
// @exports CryptCATAdminAddCatalog
// @exports CryptCATAdminAcquireContext CryptCATAdminCalcHashFromFileHandle
// @exports CryptCATAdminEnumCatalogFromHash CryptCATAdminReleaseCatalogContext
// @exports CryptCATAdminReleaseContext CryptCATCatalogInfoFromContext CryptCATClose
// @exports CryptCATCDFOpen CryptCATCDFClose CryptCATCDFEnumCatAttributes
// @exports CryptCATCDFEnumMembers CryptCATCDFEnumMembersByCDFTag CryptCATCDFEnumMembersByCDFTagEx
// @exports CryptCATCDFEnumAttributes CryptCATCDFEnumAttributesWithCDFTag
// @exports CryptCATHandleFromStore CryptCATPersistStore CryptCATPutAttrInfo
// @exports CryptCATPutCatAttrInfo CryptCATPutMemberInfo CryptCATStoreFromHandle
// @exports CryptCATEnumerateAttr CryptCATEnumerateCatAttr CryptCATEnumerateMember
// @exports CryptCATGetAttrInfo CryptCATGetCatAttrInfo CryptCATGetMemberInfo CryptCATOpen IsCatalogFile

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
// #1 is the untyped CryptCATVerifyMember slot.
pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HANDLE;
    use std::ptr::{null, null_mut};

    #[test]
    fn legacy_catalog_exports_keep_win64_handles_and_do_not_leak_other_providers() {
        type Acquire = unsafe extern "win64" fn(*mut HANDLE, *const u8, u32) -> i32;
        type Hash = unsafe extern "win64" fn(HANDLE, *mut u32, *mut u8, u32) -> i32;
        type NextCatalog =
            unsafe extern "win64" fn(HANDLE, *const u8, u32, u32, *mut HANDLE) -> HANDLE;
        type Release = unsafe extern "win64" fn(HANDLE, u32) -> i32;
        type Catalog = unsafe extern "win64" fn(HANDLE, HANDLE, u32) -> i32;
        macro_rules! api {
            ($dll:expr, $name:ident, $signature:ty) => {{
                let _: $signature = $name;
                let entry = crate::lookup($dll, stringify!($name)).expect(stringify!($name));
                unsafe { std::mem::transmute::<*const (), $signature>(entry) }
            }};
        }
        // Each provider must accept handles created by the other. Call the
        // registered entries since codegen can emit duplicate function bodies.
        for (source, target) in [
            ("mscat32.dll", "wintrust.dll"),
            ("wintrust.dll", "mscat32.dll"),
        ] {
            let acquire = api!(source, CryptCATAdminAcquireContext, Acquire);
            let release = api!(target, CryptCATAdminReleaseContext, Release);
            let hash = api!(source, CryptCATAdminCalcHashFromFileHandle, Hash);
            let next = api!(source, CryptCATAdminEnumCatalogFromHash, NextCatalog);
            let release_info = api!(target, CryptCATAdminReleaseCatalogContext, Catalog);
            let info = api!(target, CryptCATCatalogInfoFromContext, Catalog);
            let mut storage = [0x55u8; 10];
            unsafe {
                let slot = storage.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(acquire(slot, null(), 0), 1);
                let admin = slot.read_unaligned();
                assert!(!admin.is_null());
                assert_eq!((storage[0], storage[9]), (0x55, 0x55));
                assert_eq!(hash(null_mut(), null_mut(), null_mut(), 0), 0);
                assert!(next(admin, null(), 0, 0, null_mut()).is_null());
                assert_eq!(release_info(admin, null_mut(), 0), 0);
                assert_eq!(info(admin, null_mut(), 0), 0);
                assert_eq!(release(admin, 1), 0);
                assert_eq!(release(admin, 0), 1);
                assert_eq!(release(admin, 0), 0);
                assert_eq!(
                    crate::teb::last_error(),
                    crate::types::err::ERROR_INVALID_PARAMETER
                );
            }
        }
        // WinTrust's catalog tests also type-check the nine read-only
        // member and attribute functions against both DLL tables.
        assert_eq!(
            crate::lookup_ordinal("mscat32.dll", 1),
            crate::lookup("mscat32.dll", "CryptCATVerifyMember")
        );
        for name in [
            "SfcIsFileProtected",
            "WinVerifyTrust",
            "SoftpubInitialize",
            "Tbsi_GetDeviceInfo",
        ] {
            assert_eq!(crate::lookup("mscat32.dll", name), None);
        }
    }
}
