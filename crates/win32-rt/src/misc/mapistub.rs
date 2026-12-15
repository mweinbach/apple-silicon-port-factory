// Ported from Wine 11.23 dlls/mapistub/ (LGPL-2.1-or-later)
//! `mapistub.dll`: MAPI stub DLL forwarding all exports and ordinals to
//! `mapi32.dll`.

use crate::com::{write_null_out, Guid};
use crate::misc::mapi32;
use crate::types::{HRESULT, LPVOID, S_OK};

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#8", ptr: crate::Ptr(mapi32::omi196::ordinal8 as *const ()) },
    crate::Export { name: "LAUNCHWIZARD", ptr: crate::Ptr(mapi32::omi196::launch_wizard as *const ()) },
    crate::Export { name: "LaunchWizard@20", ptr: crate::Ptr(mapi32::omi196::launch_wizard as *const ()) },
    crate::Export { name: "InstallFilterHook@4", ptr: crate::Ptr(mapi32::omi196::install_filter_hook as *const ()) },
    crate::Export { name: "PRProviderInit", ptr: crate::Ptr(mapi32::omi196::PRProviderInit as *const ()) },
    crate::Export { name: "HrGetOmiProvidersFlags", ptr: crate::Ptr(mapi32::omi196::HrGetOmiProvidersFlags as *const ()) },
    crate::Export { name: "HrGetOmiProvidersFlags@8", ptr: crate::Ptr(mapi32::omi196::HrGetOmiProvidersFlags as *const ()) },
    crate::Export { name: "HrSetOmiProvidersFlagsInvalid", ptr: crate::Ptr(mapi32::omi196::HrSetOmiProvidersFlagsInvalid as *const ()) },
    crate::Export { name: "HrSetOmiProvidersFlagsInvalid@4", ptr: crate::Ptr(mapi32::omi196::HrSetOmiProvidersFlagsInvalid as *const ()) },
    crate::Export { name: "BMAPISendMail", ptr: crate::Ptr(mapi32::mapi132::send339::BMAPISendMail as *const ()) },
    crate::Export { name: "BMAPIAddress", ptr: mapi32::mapi132::address351::ADDRESS_ENTRY },
    crate::Export { name: "BMAPIGetAddress", ptr: crate::Ptr(mapi32::mapi132::address351::BMAPIGetAddress as *const ()) },
    crate::Export { name: "BMAPISaveMail", ptr: crate::Ptr(mapi32::mapi132::BMAPISaveMail as *const ()) },
    crate::Export { name: "BMAPIReadMail", ptr: crate::Ptr(mapi32::mapi132::BMAPIReadMail as *const ()) },
    crate::Export { name: "BMAPIGetReadMail", ptr: crate::Ptr(mapi32::mapi132::BMAPIGetReadMail as *const ()) },
    crate::Export { name: "BMAPIDetails", ptr: crate::Ptr(mapi32::details270::BMAPIDetails as *const ()) },
    crate::Export { name: "BMAPIFindNext", ptr: crate::Ptr(mapi32::mapi132::BMAPIFindNext as *const ()) },
    crate::Export { name: "BMAPIResolveName", ptr: crate::Ptr(mapi32::mapi132::BMAPIResolveName as *const ()) },
    crate::Export { name: "FtDivFtBogus@20", ptr: crate::Ptr(mapi32::unk98::FtDivFtBogus as *const ()) },
    crate::Export { name: "UNKOBJ_ScAllocate@12", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_ScAllocate as *const ()) },
    crate::Export { name: "UNKOBJ_ScAllocateMore@16", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_ScAllocateMore as *const ()) },
    crate::Export { name: "UNKOBJ_Free@8", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_Free as *const ()) },
    crate::Export { name: "UNKOBJ_FreeRows@8", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_FreeRows as *const ()) },
    crate::Export { name: "UNKOBJ_ScCOAllocate@12", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_ScCOAllocate as *const ()) },
    crate::Export { name: "UNKOBJ_ScCOReallocate@12", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_ScCOReallocate as *const ()) },
    crate::Export { name: "UNKOBJ_COFree@8", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_COFree as *const ()) },
    crate::Export { name: "UNKOBJ_ScSzFromIdsAlloc@20", ptr: crate::Ptr(mapi32::unk98::UNKOBJ_ScSzFromIdsAlloc as *const ()) },
    crate::Export { name: "EncodeID@12", ptr: crate::Ptr(mapi32::unk98::EncodeID as *const ()) },
    crate::Export { name: "FDecodeID@12", ptr: crate::Ptr(mapi32::unk98::FDecodeID as *const ()) },
    crate::Export { name: "CchOfEncoding@4", ptr: crate::Ptr(mapi32::unk98::CchOfEncoding as *const ()) },
    crate::Export { name: "FixMAPI", ptr: crate::Ptr(mapi32::legacy65::FixMAPI as *const ()) },
    crate::Export { name: "FixMAPI@0", ptr: crate::Ptr(mapi32::legacy65::FixMAPI as *const ()) },
    crate::Export { name: "__ValidateParameters@8", ptr: crate::Ptr(mapi32::mail54::__ValidateParameters as *const ()) },
    crate::Export { name: "__CPPValidateParameters@8", ptr: crate::Ptr(mapi32::mail54::__CPPValidateParameters as *const ()) },
    crate::Export { name: "HrValidateParameters@8", ptr: crate::Ptr(mapi32::mail54::HrValidateParameters as *const ()) },
    crate::Export { name: "RTFSync@12", ptr: crate::Ptr(mapi32::RTFSync as *const ()) },
    crate::Export { name: "RTFSync", ptr: crate::Ptr(mapi32::RTFSync as *const ()) },
    crate::Export { name: "CreateTable@36", ptr: crate::Ptr(mapi32::CreateTable as *const ()) },
    crate::Export { name: "BuildDisplayTable@40", ptr: crate::Ptr(mapi32::BuildDisplayTable as *const ()) },
    crate::Export { name: "HrSzFromEntryID@12", ptr: crate::Ptr(mapi32::HrSzFromEntryID as *const ()) },
    crate::Export { name: "HrEntryIDFromSz@12", ptr: crate::Ptr(mapi32::HrEntryIDFromSz as *const ()) },
    crate::Export { name: "HrComposeEID@28", ptr: crate::Ptr(mapi32::HrComposeEID as *const ()) },
    crate::Export { name: "HrDecomposeEID@28", ptr: crate::Ptr(mapi32::HrDecomposeEID as *const ()) },
    crate::Export { name: "HrComposeMsgID@24", ptr: crate::Ptr(mapi32::HrComposeMsgID as *const ()) },
    crate::Export { name: "HrDecomposeMsgID@24", ptr: crate::Ptr(mapi32::HrDecomposeMsgID as *const ()) },
    crate::Export { name: "HrValidateIPMSubtree@20", ptr: crate::Ptr(mapi32::HrValidateIPMSubtree as *const ()) },
    crate::Export { name: "ScUNCFromLocalPath@12", ptr: crate::Ptr(mapi32::ScUNCFromLocalPath as *const ()) },
    crate::Export { name: "ScLocalPathFromUNC@12", ptr: crate::Ptr(mapi32::ScLocalPathFromUNC as *const ()) },
    crate::Export { name: "OpenIMsgSession@12", ptr: crate::Ptr(mapi32::OpenIMsgSession as *const ()) },
    crate::Export { name: "CloseIMsgSession@4", ptr: crate::Ptr(mapi32::CloseIMsgSession as *const ()) },
    crate::Export { name: "OpenIMsgOnIStg@44", ptr: mapi32::MESSAGE_ENTRY },
    crate::Export { name: "SetAttribIMsgOnIStg@16", ptr: crate::Ptr(mapi32::SetAttribIMsgOnIStg as *const ()) },
    crate::Export { name: "GetAttribIMsgOnIStg@12", ptr: crate::Ptr(mapi32::GetAttribIMsgOnIStg as *const ()) },
    crate::Export { name: "MapStorageSCode@4", ptr: crate::Ptr(mapi32::MapStorageSCode as *const ()) },
    crate::Export { name: "OpenTnefStream@28", ptr: crate::Ptr(mapi32::OpenTnefStream as *const ()) },
    crate::Export { name: "OpenTnefStream", ptr: crate::Ptr(mapi32::OpenTnefStream as *const ()) },
    crate::Export { name: "OpenTnefStreamEx@32", ptr: crate::Ptr(mapi32::OpenTnefStreamEx as *const ()) },
    crate::Export { name: "OpenTnefStreamEx", ptr: crate::Ptr(mapi32::OpenTnefStreamEx as *const ()) },
    crate::Export { name: "GetTnefStreamCodepage@12", ptr: crate::Ptr(mapi32::GetTnefStreamCodepage as *const ()) },
    crate::Export { name: "GetTnefStreamCodepage", ptr: crate::Ptr(mapi32::GetTnefStreamCodepage as *const ()) },
    crate::Export { name: "cmc_act_on", ptr: crate::Ptr(mapi32::cmc_act_on as *const ()) },
    crate::Export { name: "cmc_free", ptr: crate::Ptr(mapi32::cmc_free as *const ()) },
    crate::Export { name: "cmc_list", ptr: crate::Ptr(mapi32::cmc_list as *const ()) },
    crate::Export { name: "cmc_logoff", ptr: crate::Ptr(mapi32::cmc_logoff as *const ()) },
    crate::Export { name: "cmc_logon", ptr: crate::Ptr(mapi32::cmc_logon as *const ()) },
    crate::Export { name: "cmc_look_up", ptr: crate::Ptr(mapi32::cmc_look_up as *const ()) },
    crate::Export { name: "cmc_read", ptr: crate::Ptr(mapi32::cmc_read as *const ()) },
    crate::Export { name: "cmc_send", ptr: crate::Ptr(mapi32::cmc_send as *const ()) },
    crate::Export { name: "cmc_send_documents", ptr: crate::Ptr(mapi32::cmc_send_documents as *const ()) },
    crate::Export { name: "MAPILogonEx", ptr: crate::Ptr(mapi32::MAPILogonEx as *const ()) },
    crate::Export { name: "MAPILogonEx@20", ptr: crate::Ptr(mapi32::MAPILogonEx as *const ()) },
    crate::Export {
        name: "MAPIAllocateBuffer",
        ptr: crate::Ptr(mapi32::MAPIAllocateBuffer as *const ()),
    },
    crate::Export {
        name: "MAPIAllocateBuffer@8",
        ptr: crate::Ptr(mapi32::MAPIAllocateBuffer as *const ()),
    },
    crate::Export {
        name: "MAPIAllocateMore",
        ptr: crate::Ptr(mapi32::MAPIAllocateMore as *const ()),
    },
    crate::Export {
        name: "MAPIAllocateMore@12",
        ptr: crate::Ptr(mapi32::MAPIAllocateMore as *const ()),
    },
    crate::Export { name: "MAPIFreeBuffer", ptr: crate::Ptr(mapi32::MAPIFreeBuffer as *const ()) },
    crate::Export {
        name: "MAPIFreeBuffer@4",
        ptr: crate::Ptr(mapi32::MAPIFreeBuffer as *const ()),
    },
    crate::Export {
        name: "MAPIAdminProfiles",
        ptr: crate::Ptr(mapi32::MAPIAdminProfiles as *const ()),
    },
    crate::Export {
        name: "MAPIAdminProfiles@8",
        ptr: crate::Ptr(mapi32::MAPIAdminProfiles as *const ()),
    },
    crate::Export { name: "MAPIInitialize", ptr: crate::Ptr(mapi32::MAPIInitialize as *const ()) },
    crate::Export {
        name: "MAPIInitialize@4",
        ptr: crate::Ptr(mapi32::MAPIInitialize as *const ()),
    },
    crate::Export {
        name: "MAPIUninitialize",
        ptr: crate::Ptr(mapi32::MAPIUninitialize as *const ()),
    },
    crate::Export {
        name: "MAPIUninitialize@0",
        ptr: crate::Ptr(mapi32::MAPIUninitialize as *const ()),
    },
    crate::Export {
        name: "MAPIOpenFormMgr",
        ptr: crate::Ptr(mapi32::MAPIOpenFormMgr as *const ()),
    },
    crate::Export {
        name: "MAPIOpenFormMgr@8",
        ptr: crate::Ptr(mapi32::MAPIOpenFormMgr as *const ()),
    },
    crate::Export {
        name: "MAPIOpenLocalFormContainer",
        ptr: crate::Ptr(mapi32::MAPIOpenLocalFormContainer as *const ()),
    },
    crate::Export {
        name: "MAPIOpenLocalFormContainer@4",
        ptr: crate::Ptr(mapi32::MAPIOpenLocalFormContainer as *const ()),
    },
    crate::Export { name: "ScInitMapiUtil", ptr: crate::Ptr(mapi32::ScInitMapiUtil as *const ()) },
    crate::Export {
        name: "ScInitMapiUtil@4",
        ptr: crate::Ptr(mapi32::ScInitMapiUtil as *const ()),
    },
    crate::Export { name: "DeinitMapiUtil", ptr: crate::Ptr(mapi32::DeinitMapiUtil as *const ()) },
    crate::Export {
        name: "DeinitMapiUtil@0",
        ptr: crate::Ptr(mapi32::DeinitMapiUtil as *const ()),
    },
    crate::Export { name: "ScGenerateMuid", ptr: crate::Ptr(mapi32::ScGenerateMuid as *const ()) },
    crate::Export {
        name: "ScGenerateMuid@4",
        ptr: crate::Ptr(mapi32::ScGenerateMuid as *const ()),
    },
    crate::Export { name: "HrAllocAdviseSink@12", ptr: crate::Ptr(mapi32::HrAllocAdviseSink as *const ()) },
    crate::Export { name: "WrapProgress", ptr: crate::Ptr(mapi32::WrapProgress as *const ()) },
    crate::Export { name: "WrapProgress@20", ptr: crate::Ptr(mapi32::WrapProgress as *const ()) },
    crate::Export {
        name: "HrThisThreadAdviseSink",
        ptr: crate::Ptr(mapi32::HrThisThreadAdviseSink as *const ()),
    },
    crate::Export {
        name: "HrThisThreadAdviseSink@8",
        ptr: crate::Ptr(mapi32::HrThisThreadAdviseSink as *const ()),
    },
    crate::Export {
        name: "ScBinFromHexBounded",
        ptr: crate::Ptr(mapi32::ScBinFromHexBounded as *const ()),
    },
    crate::Export {
        name: "ScBinFromHexBounded@12",
        ptr: crate::Ptr(mapi32::ScBinFromHexBounded as *const ()),
    },
    crate::Export { name: "FBinFromHex", ptr: crate::Ptr(mapi32::FBinFromHex as *const ()) },
    crate::Export { name: "FBinFromHex@8", ptr: crate::Ptr(mapi32::FBinFromHex as *const ()) },
    crate::Export { name: "HexFromBin", ptr: crate::Ptr(mapi32::HexFromBin as *const ()) },
    crate::Export { name: "HexFromBin@12", ptr: crate::Ptr(mapi32::HexFromBin as *const ()) },
    crate::Export { name: "SwapPlong", ptr: crate::Ptr(mapi32::SwapPlong as *const ()) },
    crate::Export { name: "SwapPlong@8", ptr: crate::Ptr(mapi32::SwapPlong as *const ()) },
    crate::Export { name: "SwapPword", ptr: crate::Ptr(mapi32::SwapPword as *const ()) },
    crate::Export { name: "SwapPword@8", ptr: crate::Ptr(mapi32::SwapPword as *const ()) },
    crate::Export { name: "MAPIInitIdle@4", ptr: crate::Ptr(mapi32::MAPIInitIdle as *const ()) },
    crate::Export { name: "MAPIDeinitIdle@0", ptr: crate::Ptr(mapi32::MAPIDeinitIdle as *const ()) },
    crate::Export { name: "FtgRegisterIdleRoutine@20", ptr: crate::Ptr(mapi32::FtgRegisterIdleRoutine as *const ()) },
    crate::Export { name: "EnableIdleRoutine@8", ptr: crate::Ptr(mapi32::EnableIdleRoutine as *const ()) },
    crate::Export { name: "DeregisterIdleRoutine@4", ptr: crate::Ptr(mapi32::DeregisterIdleRoutine as *const ()) },
    crate::Export { name: "ChangeIdleRoutine@28", ptr: crate::Ptr(mapi32::ChangeIdleRoutine as *const ()) },
    crate::Export {
        name: "MAPIGetDefaultMalloc",
        ptr: crate::Ptr(mapi32::MAPIGetDefaultMalloc as *const ()),
    },
    crate::Export {
        name: "MAPIGetDefaultMalloc@0",
        ptr: crate::Ptr(mapi32::MAPIGetDefaultMalloc as *const ()),
    },
    crate::Export { name: "CreateIProp", ptr: crate::Ptr(mapi32::CreateIProp as *const ()) },
    crate::Export { name: "CreateIProp@24", ptr: crate::Ptr(mapi32::CreateIProp as *const ()) },
    crate::Export { name: "MNLS_lstrlenW", ptr: crate::Ptr(mapi32::MNLS_lstrlenW as *const ()) },
    crate::Export { name: "MNLS_lstrlenW@4", ptr: crate::Ptr(mapi32::MNLS_lstrlenW as *const ()) },
    crate::Export { name: "MNLS_lstrcmpW", ptr: crate::Ptr(mapi32::MNLS_lstrcmpW as *const ()) },
    crate::Export { name: "MNLS_lstrcmpW@8", ptr: crate::Ptr(mapi32::MNLS_lstrcmpW as *const ()) },
    crate::Export { name: "MNLS_lstrcpyW", ptr: crate::Ptr(mapi32::MNLS_lstrcpyW as *const ()) },
    crate::Export { name: "MNLS_lstrcpyW@8", ptr: crate::Ptr(mapi32::MNLS_lstrcpyW as *const ()) },
    crate::Export {
        name: "MNLS_CompareStringW",
        ptr: crate::Ptr(mapi32::MNLS_CompareStringW as *const ()),
    },
    crate::Export {
        name: "MNLS_CompareStringW@24",
        ptr: crate::Ptr(mapi32::MNLS_CompareStringW as *const ()),
    },
    crate::Export {
        name: "MNLS_MultiByteToWideChar",
        ptr: crate::Ptr(mapi32::MNLS_MultiByteToWideChar as *const ()),
    },
    crate::Export {
        name: "MNLS_MultiByteToWideChar@24",
        ptr: crate::Ptr(mapi32::MNLS_MultiByteToWideChar as *const ()),
    },
    crate::Export {
        name: "MNLS_WideCharToMultiByte",
        ptr: crate::Ptr(mapi32::MNLS_WideCharToMultiByte as *const ()),
    },
    crate::Export {
        name: "MNLS_WideCharToMultiByte@32",
        ptr: crate::Ptr(mapi32::MNLS_WideCharToMultiByte as *const ()),
    },
    crate::Export {
        name: "MNLS_IsBadStringPtrW",
        ptr: crate::Ptr(mapi32::MNLS_IsBadStringPtrW as *const ()),
    },
    crate::Export {
        name: "MNLS_IsBadStringPtrW@8",
        ptr: crate::Ptr(mapi32::MNLS_IsBadStringPtrW as *const ()),
    },
    crate::Export { name: "FEqualNames", ptr: crate::Ptr(mapi32::FEqualNames as *const ()) },
    crate::Export { name: "FEqualNames@8", ptr: crate::Ptr(mapi32::FEqualNames as *const ()) },
    crate::Export { name: "WrapStoreEntryID@24", ptr: crate::Ptr(mapi32::WrapStoreEntryID as *const ()) },
    crate::Export {
        name: "IsBadBoundedStringPtr",
        ptr: crate::Ptr(mapi32::IsBadBoundedStringPtr as *const ()),
    },
    crate::Export {
        name: "IsBadBoundedStringPtr@8",
        ptr: crate::Ptr(mapi32::IsBadBoundedStringPtr as *const ()),
    },
    crate::Export { name: "HrQueryAllRows", ptr: crate::Ptr(mapi32::HrQueryAllRows as *const ()) },
    crate::Export {
        name: "HrQueryAllRows@24",
        ptr: crate::Ptr(mapi32::HrQueryAllRows as *const ()),
    },
    crate::Export { name: "PropCopyMore", ptr: crate::Ptr(mapi32::PropCopyMore as *const ()) },
    crate::Export { name: "PropCopyMore@16", ptr: crate::Ptr(mapi32::PropCopyMore as *const ()) },
    crate::Export { name: "UlPropSize", ptr: crate::Ptr(mapi32::UlPropSize as *const ()) },
    crate::Export { name: "UlPropSize@4", ptr: crate::Ptr(mapi32::UlPropSize as *const ()) },
    crate::Export {
        name: "FPropContainsProp",
        ptr: crate::Ptr(mapi32::FPropContainsProp as *const ()),
    },
    crate::Export {
        name: "FPropContainsProp@12",
        ptr: crate::Ptr(mapi32::FPropContainsProp as *const ()),
    },
    crate::Export {
        name: "FPropCompareProp",
        ptr: crate::Ptr(mapi32::FPropCompareProp as *const ()),
    },
    crate::Export {
        name: "FPropCompareProp@12",
        ptr: crate::Ptr(mapi32::FPropCompareProp as *const ()),
    },
    crate::Export {
        name: "LPropCompareProp",
        ptr: crate::Ptr(mapi32::LPropCompareProp as *const ()),
    },
    crate::Export {
        name: "LPropCompareProp@8",
        ptr: crate::Ptr(mapi32::LPropCompareProp as *const ()),
    },
    crate::Export { name: "HrAddColumns@16", ptr: crate::Ptr(mapi32::HrAddColumns as *const ()) },
    crate::Export { name: "HrAddColumnsEx@20", ptr: crate::Ptr(mapi32::HrAddColumnsEx as *const ()) },
    crate::Export { name: "FtAddFt", ptr: crate::Ptr(mapi32::FtAddFt as *const ()) },
    crate::Export { name: "FtAddFt@16", ptr: crate::Ptr(mapi32::FtAddFt as *const ()) },
    crate::Export { name: "FtAdcFt", ptr: crate::Ptr(mapi32::FtAdcFt as *const ()) },
    crate::Export { name: "FtAdcFt@20", ptr: crate::Ptr(mapi32::FtAdcFt as *const ()) },
    crate::Export { name: "FtSubFt", ptr: crate::Ptr(mapi32::FtSubFt as *const ()) },
    crate::Export { name: "FtSubFt@16", ptr: crate::Ptr(mapi32::FtSubFt as *const ()) },
    crate::Export { name: "FtMulDw", ptr: crate::Ptr(mapi32::FtMulDw as *const ()) },
    crate::Export { name: "FtMulDw@12", ptr: crate::Ptr(mapi32::FtMulDw as *const ()) },
    crate::Export { name: "FtMulDwDw", ptr: crate::Ptr(mapi32::FtMulDwDw as *const ()) },
    crate::Export { name: "FtMulDwDw@8", ptr: crate::Ptr(mapi32::FtMulDwDw as *const ()) },
    crate::Export { name: "FtNegFt", ptr: crate::Ptr(mapi32::FtNegFt as *const ()) },
    crate::Export { name: "FtNegFt@8", ptr: crate::Ptr(mapi32::FtNegFt as *const ()) },
    crate::Export { name: "UlAddRef", ptr: crate::Ptr(mapi32::UlAddRef as *const ()) },
    crate::Export { name: "UlAddRef@4", ptr: crate::Ptr(mapi32::UlAddRef as *const ()) },
    crate::Export { name: "UlRelease", ptr: crate::Ptr(mapi32::UlRelease as *const ()) },
    crate::Export { name: "UlRelease@4", ptr: crate::Ptr(mapi32::UlRelease as *const ()) },
    crate::Export { name: "SzFindCh", ptr: crate::Ptr(mapi32::SzFindCh as *const ()) },
    crate::Export { name: "SzFindCh@8", ptr: crate::Ptr(mapi32::SzFindCh as *const ()) },
    crate::Export { name: "SzFindLastCh", ptr: crate::Ptr(mapi32::SzFindLastCh as *const ()) },
    crate::Export { name: "SzFindLastCh@8", ptr: crate::Ptr(mapi32::SzFindLastCh as *const ()) },
    crate::Export { name: "SzFindSz", ptr: crate::Ptr(mapi32::SzFindSz as *const ()) },
    crate::Export { name: "SzFindSz@8", ptr: crate::Ptr(mapi32::SzFindSz as *const ()) },
    crate::Export { name: "UFromSz", ptr: crate::Ptr(mapi32::UFromSz as *const ()) },
    crate::Export { name: "UFromSz@4", ptr: crate::Ptr(mapi32::UFromSz as *const ()) },
    crate::Export { name: "HrGetOneProp", ptr: crate::Ptr(mapi32::HrGetOneProp as *const ()) },
    crate::Export { name: "HrGetOneProp@12", ptr: crate::Ptr(mapi32::HrGetOneProp as *const ()) },
    crate::Export { name: "HrSetOneProp", ptr: crate::Ptr(mapi32::HrSetOneProp as *const ()) },
    crate::Export { name: "HrSetOneProp@8", ptr: crate::Ptr(mapi32::HrSetOneProp as *const ()) },
    crate::Export { name: "FPropExists", ptr: crate::Ptr(mapi32::FPropExists as *const ()) },
    crate::Export { name: "FPropExists@8", ptr: crate::Ptr(mapi32::FPropExists as *const ()) },
    crate::Export { name: "PpropFindProp", ptr: crate::Ptr(mapi32::PpropFindProp as *const ()) },
    crate::Export {
        name: "PpropFindProp@12",
        ptr: crate::Ptr(mapi32::PpropFindProp as *const ()),
    },
    crate::Export { name: "FreePadrlist", ptr: crate::Ptr(mapi32::FreePadrlist as *const ()) },
    crate::Export { name: "FreePadrlist@4", ptr: crate::Ptr(mapi32::FreePadrlist as *const ()) },
    crate::Export { name: "FreeProws", ptr: crate::Ptr(mapi32::FreeProws as *const ()) },
    crate::Export { name: "FreeProws@4", ptr: crate::Ptr(mapi32::FreeProws as *const ()) },
    crate::Export {
        name: "OpenStreamOnFile",
        ptr: crate::Ptr(mapi32::OpenStreamOnFile as *const ()),
    },
    crate::Export {
        name: "OpenStreamOnFile@24",
        ptr: crate::Ptr(mapi32::OpenStreamOnFile as *const ()),
    },
    crate::Export { name: "UlFromSzHex", ptr: crate::Ptr(mapi32::UlFromSzHex as *const ()) },
    crate::Export { name: "UlFromSzHex@4", ptr: crate::Ptr(mapi32::UlFromSzHex as *const ()) },
    crate::Export { name: "ScCountNotifications@12", ptr: crate::Ptr(mapi32::ScCountNotifications as *const ()) },
    crate::Export { name: "ScCopyNotifications@16", ptr: crate::Ptr(mapi32::ScCopyNotifications as *const ()) },
    crate::Export { name: "ScRelocNotifications@20", ptr: crate::Ptr(mapi32::ScRelocNotifications as *const ()) },
    crate::Export { name: "ScCountProps", ptr: crate::Ptr(mapi32::ScCountProps as *const ()) },
    crate::Export { name: "ScCountProps@12", ptr: crate::Ptr(mapi32::ScCountProps as *const ()) },
    crate::Export { name: "ScCopyProps", ptr: crate::Ptr(mapi32::ScCopyProps as *const ()) },
    crate::Export { name: "ScCopyProps@16", ptr: crate::Ptr(mapi32::ScCopyProps as *const ()) },
    crate::Export { name: "ScRelocProps", ptr: crate::Ptr(mapi32::ScRelocProps as *const ()) },
    crate::Export { name: "ScRelocProps@20", ptr: crate::Ptr(mapi32::ScRelocProps as *const ()) },
    crate::Export { name: "LpValFindProp", ptr: crate::Ptr(mapi32::LpValFindProp as *const ()) },
    crate::Export {
        name: "LpValFindProp@12",
        ptr: crate::Ptr(mapi32::LpValFindProp as *const ()),
    },
    crate::Export { name: "ScDupPropset", ptr: crate::Ptr(mapi32::ScDupPropset as *const ()) },
    crate::Export { name: "ScDupPropset@16", ptr: crate::Ptr(mapi32::ScDupPropset as *const ()) },
    crate::Export { name: "FBadRglpszA", ptr: crate::Ptr(mapi32::FBadRglpszA as *const ()) },
    crate::Export { name: "FBadRglpszA@8", ptr: crate::Ptr(mapi32::FBadRglpszA as *const ()) },
    crate::Export { name: "FBadRglpszW", ptr: crate::Ptr(mapi32::FBadRglpszW as *const ()) },
    crate::Export { name: "FBadRglpszW@8", ptr: crate::Ptr(mapi32::FBadRglpszW as *const ()) },
    crate::Export { name: "FBadRowSet", ptr: crate::Ptr(mapi32::FBadRowSet as *const ()) },
    crate::Export { name: "FBadRowSet@4", ptr: crate::Ptr(mapi32::FBadRowSet as *const ()) },
    crate::Export { name: "FBadRglpNameID@8", ptr: crate::Ptr(mapi32::FBadRglpNameID as *const ()) },
    crate::Export { name: "FBadPropTag", ptr: crate::Ptr(mapi32::FBadPropTag as *const ()) },
    crate::Export { name: "FBadPropTag@4", ptr: crate::Ptr(mapi32::FBadPropTag as *const ()) },
    crate::Export { name: "FBadRow", ptr: crate::Ptr(mapi32::FBadRow as *const ()) },
    crate::Export { name: "FBadRow@4", ptr: crate::Ptr(mapi32::FBadRow as *const ()) },
    crate::Export { name: "FBadProp", ptr: crate::Ptr(mapi32::FBadProp as *const ()) },
    crate::Export { name: "FBadProp@4", ptr: crate::Ptr(mapi32::FBadProp as *const ()) },
    crate::Export { name: "FBadColumnSet", ptr: crate::Ptr(mapi32::FBadColumnSet as *const ()) },
    crate::Export { name: "FBadColumnSet@4", ptr: crate::Ptr(mapi32::FBadColumnSet as *const ()) },
    crate::Export {
        name: "WrapCompressedRTFStream",
        ptr: crate::Ptr(mapi32::WrapCompressedRTFStream as *const ()),
    },
    crate::Export {
        name: "WrapCompressedRTFStream@12",
        ptr: crate::Ptr(mapi32::WrapCompressedRTFStream as *const ()),
    },
    crate::Export { name: "FBadSortOrderSet@4", ptr: crate::Ptr(mapi32::FBadSortOrderSet as *const ()) },
    crate::Export { name: "FBadEntryList", ptr: crate::Ptr(mapi32::FBadEntryList as *const ()) },
    crate::Export { name: "FBadEntryList@4", ptr: crate::Ptr(mapi32::FBadEntryList as *const ()) },
    crate::Export { name: "FBadRestriction@4", ptr: crate::Ptr(mapi32::FBadRestriction as *const ()) },
    crate::Export { name: "HrIStorageFromStream@16", ptr: crate::Ptr(mapi32::HrIStorageFromStream as *const ()) },
    crate::Export { name: "ScMAPIXFromCMC", ptr: crate::Ptr(mapi32::ScMAPIXFromCMC as *const ()) },
    crate::Export { name: "ScMAPIXFromSMAPI", ptr: crate::Ptr(mapi32::ScMAPIXFromSMAPI as *const ()) },
    crate::Export { name: "CbOfEncoded", ptr: crate::Ptr(mapi32::CbOfEncoded as *const ()) },
    crate::Export { name: "CbOfEncoded@4", ptr: crate::Ptr(mapi32::CbOfEncoded as *const ()) },
    crate::Export {
        name: "MAPISendDocuments",
        ptr: crate::Ptr(mapi32::MAPISendDocuments as *const ()),
    },
    crate::Export { name: "MAPILogon", ptr: crate::Ptr(mapi32::MAPILogon as *const ()) },
    crate::Export { name: "MAPILogoff", ptr: crate::Ptr(mapi32::MAPILogoff as *const ()) },
    crate::Export { name: "MAPISendMail", ptr: crate::Ptr(mapi32::MAPISendMail as *const ()) },
    crate::Export { name: "MAPISaveMail", ptr: crate::Ptr(mapi32::MAPISaveMail as *const ()) },
    crate::Export { name: "MAPIReadMail", ptr: crate::Ptr(mapi32::MAPIReadMail as *const ()) },
    crate::Export { name: "MAPIFindNext", ptr: crate::Ptr(mapi32::MAPIFindNext as *const ()) },
    crate::Export { name: "MAPIDeleteMail", ptr: crate::Ptr(mapi32::MAPIDeleteMail as *const ()) },
    crate::Export { name: "MAPIAddress", ptr: crate::Ptr(mapi32::MAPIAddress as *const ()) },
    crate::Export { name: "MAPIDetails", ptr: crate::Ptr(mapi32::MAPIDetails as *const ()) },
    crate::Export {
        name: "MAPIResolveName",
        ptr: crate::Ptr(mapi32::MAPIResolveName as *const ()),
    },
    crate::Export {
        name: "cmc_query_configuration",
        ptr: crate::Ptr(mapi32::cmc_query_configuration as *const ()),
    },
    crate::Export {
        name: "HrDispatchNotifications@4",
        ptr: crate::Ptr(mapi32::HrDispatchNotifications as *const ()),
    },
    crate::Export { name: "ScCreateConversationIndex@16", ptr: crate::Ptr(mapi32::ScCreateConversationIndex as *const ()) },
    crate::Export {
        name: "FGetComponentPath",
        ptr: crate::Ptr(mapi32::FGetComponentPath as *const ()),
    },
    crate::Export {
        name: "FGetComponentPath@20",
        ptr: crate::Ptr(mapi32::FGetComponentPath as *const ()),
    },
    crate::Export { name: "MAPISendMailW", ptr: crate::Ptr(mapi32::MAPISendMailW as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = mapi32::ORDINALS;

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_mapistub_table() {
        for sym in [
            "MAPIAllocateBuffer",
            "MAPIAllocateMore",
            "MAPIFreeBuffer",
            "MAPIInitialize",
            "MAPILogon",
            "MAPISendMail",
            "MAPISendMailW",
            "HexFromBin@12",
            "FBinFromHex@8",
            "PropCopyMore@16",
            "BuildDisplayTable@40",
            "HrSzFromEntryID@12",
            "HrEntryIDFromSz@12",
            "HrDecomposeEID@28",
            "HrComposeMsgID@24",
            "HrDecomposeMsgID@24",
            "HrValidateIPMSubtree@20",
            "MAPIOpenFormMgr",
            "MAPIOpenFormMgr@8",
            "MAPIOpenLocalFormContainer",
            "MAPIOpenLocalFormContainer@4",
            "ScMAPIXFromCMC",
            "ScMAPIXFromSMAPI",
            "DllGetClassObject",
            "DllCanUnloadNow",
        ] {
            assert!(
                crate::lookup("mapistub.dll", sym).is_some(),
                "missing mapistub.dll!{sym}"
            );
        }
        assert_eq!(
            crate::lookup("mapistub.dll", "MAPIAllocateBuffer"),
            crate::lookup("mapi32.dll", "MAPIAllocateBuffer")
        );
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out: LPVOID = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(std::ptr::null(), std::ptr::null(), &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
        }
    }
}
