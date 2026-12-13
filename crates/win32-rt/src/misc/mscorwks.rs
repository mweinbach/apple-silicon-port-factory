//! Legacy CLR workstation exports. Keep the mscoree targets shared with the
//! loader, including callback state and ownership of strong-name buffers.
//! Wine 12.0-rc2 dlls/mscorwks/mscorwks.spec lists this surface separately
//! from the mscoree shim. No numbered entries are specified here.

pub use super::mscoree::{
    _CorDllMain, _CorExeMain, _CorExeMain2, CoEEShutDownCOM, CoInitializeCor, CoInitializeEE,
    CoUninitializeCor, CoUninitializeEE, CorExitProcess, CorMarkThreadInThreadPool,
    GetAssemblyMDImport, GetHashFromBlob, GetHashFromFile, GetHashFromFileW, GetHashFromHandle,
    LoadStringRC, LoadStringRCEx, MetaDataGetDispenser, ReOpenMetaDataWithMemory,
    ReOpenMetaDataWithMemoryEx, StrongNameErrorInfo, StrongNameFreeBuffer, StrongNameHashSize,
    StrongNameTokenFromAssembly, StrongNameTokenFromAssemblyEx, StrongNameTokenFromPublicKey,
};
// @exports GetAssemblyMDImport MetaDataGetDispenser ReOpenMetaDataWithMemory ReOpenMetaDataWithMemoryEx
// @exports CoInitializeCor CoInitializeEE CoUninitializeCor CoUninitializeEE CorMarkThreadInThreadPool
// @exports CoEEShutDownCOM CorExitProcess LoadStringRC LoadStringRCEx _CorDllMain _CorExeMain _CorExeMain2
// @exports GetHashFromBlob GetHashFromFile GetHashFromFileW GetHashFromHandle
// @exports StrongNameErrorInfo StrongNameFreeBuffer StrongNameHashSize
// @exports StrongNameTokenFromAssembly StrongNameTokenFromAssemblyEx StrongNameTokenFromPublicKey

pub use super::mscoree::{GetHashFromAssemblyFile, GetHashFromAssemblyFileW};
// @exports GetHashFromAssemblyFile GetHashFromAssemblyFileW

pub use super::mscoree::{
    StrongNameCompareAssemblies, StrongNameGetBlob, StrongNameGetBlobFromImage,
    StrongNameSignatureSize, StrongNameSignatureVerification, StrongNameSignatureVerificationEx,
    StrongNameSignatureVerificationFromImage,
};
// @exports StrongNameCompareAssemblies StrongNameGetBlob StrongNameGetBlobFromImage
// @exports StrongNameSignatureSize StrongNameSignatureVerification
// @exports StrongNameSignatureVerificationEx StrongNameSignatureVerificationFromImage

pub use super::mscoree::ClrCreateManagedInstance;
// @exports ClrCreateManagedInstance

pub use super::mscoree::identity::GetAssemblyIdentityFromFile;
// @exports GetAssemblyIdentityFromFile

pub use super::fusion::{
    CompareAssemblyIdentity, CreateAssemblyCache, CreateAssemblyEnum, CreateAssemblyNameObject,
    CreateInstallReferenceEnum, GetCachePath,
};
// @exports CompareAssemblyIdentity CreateAssemblyCache CreateAssemblyEnum CreateAssemblyNameObject
// @exports CreateInstallReferenceEnum GetCachePath

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_implementation_shares_exact_providers_only() {
        for (provider, names) in [
            (
                "mscoree.dll",
                &[
                    "CoEEShutDownCOM",
                    "CoInitializeCor",
                    "CoInitializeEE",
                    "CorExitProcess",
                    "GetAssemblyMDImport",
                    "MetaDataGetDispenser",
                    "ReOpenMetaDataWithMemory",
                    "LoadStringRC",
                    "LoadStringRCEx",
                    "GetHashFromBlob",
                    "GetHashFromFileW",
                    "StrongNameTokenFromAssembly",
                    "StrongNameTokenFromPublicKey",
                    "StrongNameFreeBuffer",
                    "_CorDllMain",
                    "_CorExeMain",
                    "_CorExeMain2",
                ][..],
            ),
            (
                "fusion.dll",
                &[
                    "CreateAssemblyCache",
                    "CreateAssemblyNameObject",
                    "CompareAssemblyIdentity",
                    "GetCachePath",
                ][..],
            ),
        ] {
            for &name in names {
                let implementation = crate::lookup(provider, name).unwrap();
                assert_eq!(
                    crate::lookup("mscorwks.dll", name),
                    Some(implementation),
                    "{name}"
                );
            }
        }
        assert!(crate::lookup("mscorwks.dll", "CLRCreateInstance").is_none());
        assert!(crate::lookup_ordinal("mscorwks.dll", 22).is_none());
    }
}
