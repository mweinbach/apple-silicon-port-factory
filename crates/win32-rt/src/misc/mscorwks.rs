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
    StrongNameGetPublicKey, StrongNameKeyDelete, StrongNameKeyGen, StrongNameKeyGenEx,
    StrongNameKeyInstall, StrongNameSignatureGeneration, StrongNameSignatureGenerationEx,
    StrongNameSignatureSize, StrongNameSignatureVerification, StrongNameSignatureVerificationEx,
    StrongNameSignatureVerificationFromImage,
};
// @exports StrongNameCompareAssemblies StrongNameGetBlob StrongNameGetBlobFromImage
// @exports StrongNameGetPublicKey StrongNameKeyDelete StrongNameKeyGen StrongNameKeyGenEx
// @exports StrongNameKeyInstall StrongNameSignatureGeneration StrongNameSignatureGenerationEx
// @exports StrongNameSignatureSize StrongNameSignatureVerification
// @exports StrongNameSignatureVerificationEx StrongNameSignatureVerificationFromImage

mod axl608;
// @exports CertCreateAuthenticodeLicense
pub use axl608::CertCreateAuthenticodeLicense;

pub use super::mscoree::axl::{
    CertFreeAuthenticodeSignerInfo, CertFreeAuthenticodeTimestamperInfo,
    _AxlPublicKeyBlobToPublicKeyToken, _AxlRSAKeyValueToPublicKeyToken,
};
// @exports CertFreeAuthenticodeSignerInfo CertFreeAuthenticodeTimestamperInfo
// @exports _AxlPublicKeyBlobToPublicKeyToken _AxlRSAKeyValueToPublicKeyToken

pub use super::mscoree::ClrCreateManagedInstance;
// @exports ClrCreateManagedInstance

pub use super::mscoree::identity::GetAssemblyIdentityFromFile;
// @exports GetAssemblyIdentityFromFile

pub use super::mscoree::clr_identity::GetCLRIdentityManager;
// @exports GetCLRIdentityManager

pub use super::mscoree::isolation::{GetAppIdAuthority, GetIdentityAuthority};
// @exports GetAppIdAuthority GetIdentityAuthority

pub use super::mscoree::fusion_ctx::CreateApplicationContext;
// @exports CreateApplicationContext

pub use super::mscoree::legacy_clr::{
    CopyPDBs, DllGetClassObjectInternal, GetHistoryFileDirectory, PostErrorVA, PreBindAssembly,
    PreBindAssemblyEx,
};
// @exports CopyPDBs DllGetClassObjectInternal GetHistoryFileDirectory PostErrorVA PreBindAssembly PreBindAssemblyEx

pub use super::fusion::{
    ClearDownloadCache, CompareAssemblyIdentity, CreateAssemblyCache, CreateAssemblyEnum,
    CreateAssemblyNameObject, CreateInstallReferenceEnum, GetCachePath, InitializeFusion,
    NukeDownloadedCache,
};
// @exports ClearDownloadCache CompareAssemblyIdentity CreateAssemblyCache CreateAssemblyEnum
// @exports CreateAssemblyNameObject CreateInstallReferenceEnum GetCachePath InitializeFusion
// @exports NukeDownloadedCache

pub use super::mscoree::contexts369::workstation_get_private_contexts_perf_counters as GetPrivateContextsPerfCounters;
// @exports GetPrivateContextsPerfCounters
mod clr53;
// @exports EEDllRegisterServer EEDllUnregisterServer
pub use super::mscoree::regasm372::{
    workstation_ee_dll_register_server as EEDllRegisterServer,
    workstation_ee_dll_unregister_server as EEDllUnregisterServer,
};
mod store372;
// @exports GetUserStoreInternal
pub use store372::GetUserStoreInternal;
mod dfshim381;
// @exports GetUserStore GetUserStateManager
pub use dfshim381::{GetUserStateManager, GetUserStore};
mod state381;
// @exports GetUserStateManagerInternal
pub use state381::GetUserStateManagerInternal;
mod functions343;
// @exports GetCLRFunction GetAddrOfContractShutoffFlag
pub use functions343::{GetAddrOfContractShutoffFlag, GetCLRFunction};
mod engine558;
pub(crate) use engine558::abandon_mutexes;
// @exports IEE
pub use engine558::IEE;
mod shadow562;
// @exports DeleteShadowCache
pub use shadow562::DeleteShadowCache;
mod zap573;
// @exports LegacyNGenCreateZapper LegacyNGenFreeZapper LegacyNGenTryEnumerateFusionCache
pub use zap573::{LegacyNGenCreateZapper, LegacyNGenFreeZapper, LegacyNGenTryEnumerateFusionCache};
mod worker593;
// @exports NGenCreateNGenWorker
pub use worker593::NGenCreateNGenWorker;
mod perm86;
// @exports GetPermissionRequests TranslateSecurityAttributes _AxlGetIssuerPublicKeyHash
pub use perm86::{GetPermissionRequests, TranslateSecurityAttributes, _AxlGetIssuerPublicKeyHash};
pub use clr53::*;
// @exports CreateActContext CreateActContextInternal CreateCMSFromXml CreateCMSFromXmlInternal ParseManifest ParseManifestInternal
// @exports CreateHistoryReader LookupHistoryAssembly GetMetaDataInternalInterface GetMetaDataInternalInterfaceFromPublic GetMetaDataPublicInterfaceFromInternal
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
                    "StrongNameKeyGen",
                    "StrongNameKeyGenEx",
                    "StrongNameKeyInstall",
                    "StrongNameKeyDelete",
                    "StrongNameGetPublicKey",
                    "StrongNameSignatureGeneration",
                    "StrongNameSignatureGenerationEx",
                    "_CorDllMain",
                    "_CorExeMain",
                    "_CorExeMain2",
                ][..],
            ),
            (
                "fusion.dll",
                &[
                    "ClearDownloadCache",
                    "CreateAssemblyCache",
                    "CreateAssemblyNameObject",
                    "CompareAssemblyIdentity",
                    "GetCachePath",
                    "InitializeFusion",
                    "NukeDownloadedCache",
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
        for mscorwks_only in [
            "_AxlPublicKeyBlobToPublicKeyToken",
            "_AxlRSAKeyValueToPublicKeyToken",
            "CertFreeAuthenticodeSignerInfo",
            "CertFreeAuthenticodeTimestamperInfo",
            "GetCLRIdentityManager",
            "GetIdentityAuthority",
            "GetAppIdAuthority",
            "CreateApplicationContext",
            "IEE",
            "DeleteShadowCache",
        ] {
            assert!(
                crate::lookup("mscorwks.dll", mscorwks_only).is_some(),
                "{mscorwks_only}"
            );
            assert!(
                crate::lookup("mscoree.dll", mscorwks_only).is_none(),
                "{mscorwks_only}"
            );
        }
        for mscoree_perf in ["OpenCtrs", "CollectCtrs", "CloseCtrs"] {
            assert!(crate::lookup("mscoree.dll", mscoree_perf).is_some(), "{mscoree_perf}");
            assert!(crate::lookup("mscorwks.dll", mscoree_perf).is_none(), "{mscoree_perf}");
        }
        assert!(crate::lookup("mscorwks.dll", "CLRCreateInstance").is_none());
        assert!(crate::lookup_ordinal("mscorwks.dll", 22).is_none());
    }
}
