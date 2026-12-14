//! ole32.dll: COM runtime, HGLOBAL-backed `IStream`, `IMarshal` free-threaded
//! marshaler, `IClassFactory`, `PropVariantClear`, `ReleaseStgMedium`, and
//! per-HWND `IDropTarget` registration.

use super::{guid_string, new_guid};
use crate::types::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

// Wine 12 dlls/ole32/ole32.spec forwards these calls to the COMBASE
// implementation that owns the apartment and agile-reference state.
// @exports CoGetApartmentType CoGetObjectContext RoGetAgileReference
// @exports CoGetActivationState CoGetCallState CoGetCallerTID CoInitializeWOW
// @exports CoIsHandlerConnected CoIsOle1Class OleInitializeWOW
pub use super::combase::{
    CoGetActivationState, CoGetApartmentType, CoGetCallState, CoGetCallerTID, CoGetObjectContext,
    CoInitializeWOW, CoIsHandlerConnected, CoIsOle1Class, RoGetAgileReference,
};
pub use super::combase::runtime::{CoQueryAuthenticationServices, OleInitializeWOW};
// @exports CoQueryAuthenticationServices
use super::combase::activation::{self, Source as ActivationSource};
pub use super::combase::activation::{
    CoRegisterActivationFilter, CoRegisterChannelHook, CoRegisterSurrogate, CoRegisterSurrogateEx,
    DllDebugObjectRPCHook,
};
// @exports CoRegisterActivationFilter CoRegisterChannelHook CoRegisterSurrogate
// @exports CoRegisterSurrogateEx DllDebugObjectRPCHook

pub use super::combase::instance::{
    OleCreateEx, OleCreateFromData, OleCreateFromDataEx, OleCreateFromFile, OleCreateFromFileEx,
};
// @exports OleCreateEx OleCreateFromData OleCreateFromDataEx OleCreateFromFile OleCreateFromFileEx

pub(in crate::misc) mod advisory;
pub use advisory::{
    CreateDataAdviseHolder, CreateOleAdviseHolder, OleDraw, OleDuplicateData, OleQueryCreateFromData,
    OleQueryLinkFromData,
};
// @exports CreateDataAdviseHolder CreateOleAdviseHolder OleDraw OleDuplicateData
// @exports OleQueryCreateFromData OleQueryLinkFromData

pub(in crate::misc) mod ole_storage;
pub use ole_storage::{
    GetDocumentBitStg, OleConvertIStorageToOLESTREAM, OleConvertIStorageToOLESTREAMEx,
    OleConvertOLESTREAMToIStorage, OleConvertOLESTREAMToIStorageEx, OleCreate, OleLoad,
    OpenOrCreateStream, ReadFmtUserTypeStg, ReadOleStg, ReadStringStream, SetConvertStg,
    SetDocumentBitStg, WriteFmtUserTypeStg, WriteOleStg, WriteStringStream,
};
// @exports GetDocumentBitStg OleConvertIStorageToOLESTREAM OleConvertIStorageToOLESTREAMEx
// @exports OleConvertOLESTREAMToIStorage OleConvertOLESTREAMToIStorageEx OleCreate OleLoad
// @exports OpenOrCreateStream ReadFmtUserTypeStg ReadOleStg ReadStringStream SetConvertStg
// @exports SetDocumentBitStg WriteFmtUserTypeStg WriteOleStg WriteStringStream

pub(in crate::misc) mod registry;
pub use registry::{
    GetClassFile, OleDoAutoConvert, OleGetAutoConvert, OleRegEnumFormatEtc, OleRegEnumVerbs,
    OleRegGetMiscStatus, OleRegGetUserType, OleSetAutoConvert,
};
// @exports GetClassFile OleDoAutoConvert OleGetAutoConvert OleRegEnumFormatEtc OleRegEnumVerbs
// @exports OleRegGetMiscStatus OleRegGetUserType OleSetAutoConvert

mod retail50;
pub(super) mod ole98;
pub use ole98::{DllGetClassObjectWOW, EnableHookObject, GetHookInterface};
// @exports DllGetClassObjectWOW EnableHookObject GetHookInterface
pub use retail50::{
    UtConvertDvtd16toDvtd32, UtConvertDvtd32toDvtd16, UtGetDvtd16Info, UtGetDvtd32Info,
};
// @exports UtConvertDvtd16toDvtd32 UtConvertDvtd32toDvtd16 UtGetDvtd16Info UtGetDvtd32Info

mod menu;
pub use menu::{
    IsAccelerator, OleCreateMenuDescriptor, OleDestroyMenuDescriptor, OleSetMenuDescriptor,
    OleTranslateAccelerator,
};
// @exports IsAccelerator OleCreateMenuDescriptor OleDestroyMenuDescriptor OleSetMenuDescriptor
// @exports OleTranslateAccelerator

pub(super) mod libraries;
pub use libraries::{
    CoFreeAllLibraries, CoFreeLibrary, CoFreeUnusedLibraries, CoFreeUnusedLibrariesEx, CoLoadLibrary,
};
// @exports CoFreeAllLibraries CoFreeLibrary CoFreeUnusedLibraries CoFreeUnusedLibrariesEx CoLoadLibrary

pub(super) mod builtin;
pub use builtin::Ole32DllGetClassObject;
// @exports Ole32DllGetClassObject

mod data_cache;
pub use data_cache::{
    CreateDataCache, OleCreateStaticFromData,
};
// @exports CreateDataCache OleCreateStaticFromData

mod default_handler;
pub use default_handler::{
    OleCreateDefaultHandler, OleCreateEmbeddingHelper,
};
// @exports OleCreateDefaultHandler OleCreateEmbeddingHelper

mod icons;
pub use icons::{
    OleGetIconOfClass, OleGetIconOfFile, OleMetafilePictFromIconAndLabel,
};
// @exports OleGetIconOfClass OleGetIconOfFile OleMetafilePictFromIconAndLabel

mod property;
pub use property::{
    StgConvertPropertyToVariant, StgConvertVariantToProperty,
};
// @exports StgConvertPropertyToVariant StgConvertVariantToProperty

mod fill;
pub(super) use fill::HrIStorageFromStream;
pub use fill::{
    StgGetIFillLockBytesOnFile, StgGetIFillLockBytesOnILockBytes,
    StgOpenAsyncDocfileOnIFillLockBytes,
};
// @exports StgGetIFillLockBytesOnFile StgGetIFillLockBytesOnILockBytes StgOpenAsyncDocfileOnIFillLockBytes

mod linked;
pub use linked::{
    OleCreateLink, OleCreateLinkEx, OleCreateLinkFromData, OleCreateLinkFromDataEx,
    OleCreateLinkToFile, OleCreateLinkToFileEx,
};
// @exports OleCreateLink OleCreateLinkEx OleCreateLinkFromData OleCreateLinkFromDataEx
// @exports OleCreateLinkToFile OleCreateLinkToFileEx

mod foreground;
pub use foreground::CoAllowSetForegroundWindow;
// @exports CoAllowSetForegroundWindow

pub(in crate::misc) mod clipboard;
pub(crate) use clipboard::clipboard_metafile;
pub use clipboard::{OleFlushClipboard, OleGetClipboard, OleIsCurrentClipboard, OleSetClipboard};
// @exports OleFlushClipboard OleGetClipboard OleIsCurrentClipboard OleSetClipboard

mod dragdrop;
pub use dragdrop::DoDragDrop;
// @exports DoDragDrop

pub(super) mod moniker;
pub use moniker::{
    BindMoniker, CoGetObject, CreateAntiMoniker, CreateBindCtx, CreateClassMoniker, CreateFileMoniker,
    CreateGenericComposite, CreateItemMoniker, CreateObjrefMoniker, CreatePointerMoniker, DestroyRunningObjectTable,
    GetRunningObjectTable, IsValidIid, IsValidInterface, IsValidPtrIn, IsValidPtrOut,
    MkParseDisplayName, MonikerCommonPrefixWith, MonikerRelativePathTo,
};
// @exports BindMoniker CoGetObject CreateAntiMoniker CreateBindCtx CreateClassMoniker
// @exports CreateFileMoniker CreateGenericComposite CreateItemMoniker CreateObjrefMoniker CreatePointerMoniker
// @exports DestroyRunningObjectTable GetRunningObjectTable IsValidIid IsValidInterface IsValidPtrIn
// @exports IsValidPtrOut MkParseDisplayName MonikerCommonPrefixWith MonikerRelativePathTo

pub(crate) mod marshal;
pub use marshal::{
    HENHMETAFILE_UserFree, HENHMETAFILE_UserMarshal, HENHMETAFILE_UserSize, HENHMETAFILE_UserUnmarshal,
    HMETAFILEPICT_UserFree, HMETAFILEPICT_UserMarshal, HMETAFILEPICT_UserSize,
    HMETAFILEPICT_UserUnmarshal, HMETAFILE_UserFree, HMETAFILE_UserMarshal, HMETAFILE_UserSize,
    HMETAFILE_UserUnmarshal, SNB_UserFree, SNB_UserMarshal, SNB_UserSize, SNB_UserUnmarshal,
    STGMEDIUM_UserFree, STGMEDIUM_UserMarshal, STGMEDIUM_UserSize, STGMEDIUM_UserUnmarshal,
};
// @exports HENHMETAFILE_UserFree HENHMETAFILE_UserMarshal HENHMETAFILE_UserSize HENHMETAFILE_UserUnmarshal
// @exports HMETAFILEPICT_UserFree HMETAFILEPICT_UserMarshal HMETAFILEPICT_UserSize
// @exports HMETAFILEPICT_UserUnmarshal HMETAFILE_UserFree HMETAFILE_UserMarshal HMETAFILE_UserSize
// @exports HMETAFILE_UserUnmarshal SNB_UserFree SNB_UserMarshal SNB_UserSize SNB_UserUnmarshal
// @exports STGMEDIUM_UserFree STGMEDIUM_UserMarshal STGMEDIUM_UserSize STGMEDIUM_UserUnmarshal

// Public aliases from Wine 12.0-rc2 dlls/ole32/ole32.spec. Keep the same
// callable entries, class registries, storage state and allocators across DLLs.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "CoDisconnectObject", ptr: crate::Ptr(super::combase::CoDisconnectObject as *const ()) },
    crate::Export { name: "CoGetInterfaceAndReleaseStream", ptr: crate::Ptr(super::combase::CoGetInterfaceAndReleaseStream as *const ()) },
    crate::Export { name: "CoGetMarshalSizeMax", ptr: crate::Ptr(super::combase::CoGetMarshalSizeMax as *const ()) },
    crate::Export { name: "CoGetStandardMarshal", ptr: crate::Ptr(super::combase::CoGetStandardMarshal as *const ()) },
    crate::Export { name: "CoMarshalInterThreadInterfaceInStream", ptr: crate::Ptr(super::combase::CoMarshalInterThreadInterfaceInStream as *const ()) },
    crate::Export { name: "CoMarshalInterface", ptr: crate::Ptr(super::combase::CoMarshalInterface as *const ()) },
    crate::Export { name: "CoReleaseMarshalData", ptr: crate::Ptr(super::combase::CoReleaseMarshalData as *const ()) },
    crate::Export { name: "CoUnmarshalInterface", ptr: crate::Ptr(super::combase::CoUnmarshalInterface as *const ()) },
    crate::Export { name: "WdtpInterfacePointer_UserFree", ptr: crate::Ptr(super::combase::WdtpInterfacePointer_UserFree as *const ()) },
    crate::Export { name: "WdtpInterfacePointer_UserMarshal", ptr: crate::Ptr(super::combase::WdtpInterfacePointer_UserMarshal as *const ()) },
    crate::Export { name: "WdtpInterfacePointer_UserSize", ptr: crate::Ptr(super::combase::WdtpInterfacePointer_UserSize as *const ()) },
    crate::Export { name: "WdtpInterfacePointer_UserUnmarshal", ptr: crate::Ptr(super::combase::WdtpInterfacePointer_UserUnmarshal as *const ()) },
    crate::Export { name: "CoRegisterMessageFilter", ptr: crate::Ptr(super::combase::CoRegisterMessageFilter as *const ()) },
    crate::Export { name: "CoWaitForMultipleHandles", ptr: crate::Ptr(super::combase::CoWaitForMultipleHandles as *const ()) },
    crate::Export { name: "CoGetInstanceFromFile", ptr: crate::Ptr(super::combase::CoGetInstanceFromFile as *const ()) },
    crate::Export { name: "CoGetInstanceFromIStorage", ptr: crate::Ptr(super::combase::CoGetInstanceFromIStorage as *const ()) },
    crate::Export { name: "CoRegisterInitializeSpy", ptr: crate::Ptr(super::combase::CoRegisterInitializeSpy as *const ()) },
    crate::Export { name: "CoResumeClassObjects", ptr: crate::Ptr(super::combase::CoResumeClassObjects as *const ()) },
    crate::Export { name: "CoRevokeInitializeSpy", ptr: crate::Ptr(super::combase::CoRevokeInitializeSpy as *const ()) },
    crate::Export { name: "CoSuspendClassObjects", ptr: crate::Ptr(super::combase::CoSuspendClassObjects as *const ()) },
    crate::Export { name: "CoRegisterMallocSpy", ptr: crate::Ptr(super::combase::CoRegisterMallocSpy as *const ()) },
    crate::Export { name: "CoRevokeMallocSpy", ptr: crate::Ptr(super::combase::CoRevokeMallocSpy as *const ()) },
    crate::Export { name: "CoQueryProxyBlanket", ptr: crate::Ptr(super::combase::CoQueryProxyBlanket as *const ()) },
    crate::Export { name: "CoImpersonateClient", ptr: crate::Ptr(super::combase::CoImpersonateClient as *const ()) },
    crate::Export { name: "CoQueryClientBlanket", ptr: crate::Ptr(super::combase::CoQueryClientBlanket as *const ()) },
    crate::Export { name: "CoRevertToSelf", ptr: crate::Ptr(super::combase::CoRevertToSelf as *const ()) },
    crate::Export { name: "CoCopyProxy", ptr: crate::Ptr(super::combase::CoCopyProxy as *const ()) },
    crate::Export { name: "CoGetPSClsid", ptr: crate::Ptr(super::combase::CoGetPSClsid as *const ()) },
    crate::Export { name: "CoGetTreatAsClass", ptr: crate::Ptr(super::combase::CoGetTreatAsClass as *const ()) },
    crate::Export { name: "CoRegisterPSClsid", ptr: crate::Ptr(super::combase::CoRegisterPSClsid as *const ()) },
    crate::Export { name: "CoTreatAsClass", ptr: crate::Ptr(super::combase::CoTreatAsClass as *const ()) },
    crate::Export { name: "CLIPFORMAT_UserFree", ptr: crate::Ptr(super::combase::CLIPFORMAT_UserFree as *const ()) },
    crate::Export { name: "CLIPFORMAT_UserMarshal", ptr: crate::Ptr(super::combase::CLIPFORMAT_UserMarshal as *const ()) },
    crate::Export { name: "CLIPFORMAT_UserSize", ptr: crate::Ptr(super::combase::CLIPFORMAT_UserSize as *const ()) },
    crate::Export { name: "CLIPFORMAT_UserUnmarshal", ptr: crate::Ptr(super::combase::CLIPFORMAT_UserUnmarshal as *const ()) },
    crate::Export { name: "HACCEL_UserFree", ptr: crate::Ptr(super::combase::HACCEL_UserFree as *const ()) },
    crate::Export { name: "HACCEL_UserMarshal", ptr: crate::Ptr(super::combase::HACCEL_UserMarshal as *const ()) },
    crate::Export { name: "HACCEL_UserSize", ptr: crate::Ptr(super::combase::HACCEL_UserSize as *const ()) },
    crate::Export { name: "HACCEL_UserUnmarshal", ptr: crate::Ptr(super::combase::HACCEL_UserUnmarshal as *const ()) },
    crate::Export { name: "HBITMAP_UserFree", ptr: crate::Ptr(super::combase::HBITMAP_UserFree as *const ()) },
    crate::Export { name: "HBITMAP_UserMarshal", ptr: crate::Ptr(super::combase::HBITMAP_UserMarshal as *const ()) },
    crate::Export { name: "HBITMAP_UserSize", ptr: crate::Ptr(super::combase::HBITMAP_UserSize as *const ()) },
    crate::Export { name: "HBITMAP_UserUnmarshal", ptr: crate::Ptr(super::combase::HBITMAP_UserUnmarshal as *const ()) },
    crate::Export { name: "HBRUSH_UserFree", ptr: crate::Ptr(super::combase::HBRUSH_UserFree as *const ()) },
    crate::Export { name: "HBRUSH_UserMarshal", ptr: crate::Ptr(super::combase::HBRUSH_UserMarshal as *const ()) },
    crate::Export { name: "HBRUSH_UserSize", ptr: crate::Ptr(super::combase::HBRUSH_UserSize as *const ()) },
    crate::Export { name: "HBRUSH_UserUnmarshal", ptr: crate::Ptr(super::combase::HBRUSH_UserUnmarshal as *const ()) },
    crate::Export { name: "HDC_UserFree", ptr: crate::Ptr(super::combase::HDC_UserFree as *const ()) },
    crate::Export { name: "HDC_UserMarshal", ptr: crate::Ptr(super::combase::HDC_UserMarshal as *const ()) },
    crate::Export { name: "HDC_UserSize", ptr: crate::Ptr(super::combase::HDC_UserSize as *const ()) },
    crate::Export { name: "HDC_UserUnmarshal", ptr: crate::Ptr(super::combase::HDC_UserUnmarshal as *const ()) },
    crate::Export { name: "HGLOBAL_UserFree", ptr: crate::Ptr(super::combase::HGLOBAL_UserFree as *const ()) },
    crate::Export { name: "HGLOBAL_UserMarshal", ptr: crate::Ptr(super::combase::HGLOBAL_UserMarshal as *const ()) },
    crate::Export { name: "HGLOBAL_UserSize", ptr: crate::Ptr(super::combase::HGLOBAL_UserSize as *const ()) },
    crate::Export { name: "HGLOBAL_UserUnmarshal", ptr: crate::Ptr(super::combase::HGLOBAL_UserUnmarshal as *const ()) },
    crate::Export { name: "HICON_UserFree", ptr: crate::Ptr(super::combase::HICON_UserFree as *const ()) },
    crate::Export { name: "HICON_UserMarshal", ptr: crate::Ptr(super::combase::HICON_UserMarshal as *const ()) },
    crate::Export { name: "HICON_UserSize", ptr: crate::Ptr(super::combase::HICON_UserSize as *const ()) },
    crate::Export { name: "HICON_UserUnmarshal", ptr: crate::Ptr(super::combase::HICON_UserUnmarshal as *const ()) },
    crate::Export { name: "HMENU_UserFree", ptr: crate::Ptr(super::combase::HMENU_UserFree as *const ()) },
    crate::Export { name: "HMENU_UserMarshal", ptr: crate::Ptr(super::combase::HMENU_UserMarshal as *const ()) },
    crate::Export { name: "HMENU_UserSize", ptr: crate::Ptr(super::combase::HMENU_UserSize as *const ()) },
    crate::Export { name: "HMENU_UserUnmarshal", ptr: crate::Ptr(super::combase::HMENU_UserUnmarshal as *const ()) },
    crate::Export { name: "HPALETTE_UserFree", ptr: crate::Ptr(super::combase::HPALETTE_UserFree as *const ()) },
    crate::Export { name: "HPALETTE_UserMarshal", ptr: crate::Ptr(super::combase::HPALETTE_UserMarshal as *const ()) },
    crate::Export { name: "HPALETTE_UserSize", ptr: crate::Ptr(super::combase::HPALETTE_UserSize as *const ()) },
    crate::Export { name: "HPALETTE_UserUnmarshal", ptr: crate::Ptr(super::combase::HPALETTE_UserUnmarshal as *const ()) },
    crate::Export { name: "HWND_UserFree", ptr: crate::Ptr(super::combase::HWND_UserFree as *const ()) },
    crate::Export { name: "HWND_UserMarshal", ptr: crate::Ptr(super::combase::HWND_UserMarshal as *const ()) },
    crate::Export { name: "HWND_UserSize", ptr: crate::Ptr(super::combase::HWND_UserSize as *const ()) },
    crate::Export { name: "HWND_UserUnmarshal", ptr: crate::Ptr(super::combase::HWND_UserUnmarshal as *const ()) },
    crate::Export { name: "CoAddRefServerProcess", ptr: crate::Ptr(super::combase::CoAddRefServerProcess as *const ()) },
    crate::Export { name: "CoDecrementMTAUsage", ptr: crate::Ptr(super::combase::CoDecrementMTAUsage as *const ()) },
    crate::Export { name: "CoDisableCallCancellation", ptr: crate::Ptr(super::combase::CoDisableCallCancellation as *const ()) },
    crate::Export { name: "CoDosDateTimeToFileTime", ptr: crate::Ptr(crate::kernel32::time::DosDateTimeToFileTime as *const ()) },
    crate::Export { name: "CoEnableCallCancellation", ptr: crate::Ptr(super::combase::CoEnableCallCancellation as *const ()) },
    crate::Export { name: "CoFileTimeNow", ptr: crate::Ptr(super::combase::CoFileTimeNow as *const ()) },
    crate::Export { name: "CoFileTimeToDosDateTime", ptr: crate::Ptr(crate::kernel32::time::FileTimeToDosDateTime as *const ()) },
    crate::Export { name: "CoGetCallContext", ptr: crate::Ptr(super::combase::CoGetCallContext as *const ()) },
    crate::Export { name: "CoGetContextToken", ptr: crate::Ptr(super::combase::CoGetContextToken as *const ()) },
    crate::Export { name: "CoGetDefaultContext", ptr: crate::Ptr(super::combase::CoGetDefaultContext as *const ()) },
    crate::Export { name: "CoGetCurrentLogicalThreadId", ptr: crate::Ptr(super::combase::CoGetCurrentLogicalThreadId as *const ()) },
    crate::Export { name: "CoGetCurrentProcess", ptr: crate::Ptr(super::combase::CoGetCurrentProcess as *const ()) },
    crate::Export { name: "CoIncrementMTAUsage", ptr: crate::Ptr(super::combase::CoIncrementMTAUsage as *const ()) },
    crate::Export { name: "CoMarshalHresult", ptr: crate::Ptr(super::combase::CoMarshalHresult as *const ()) },
    crate::Export { name: "CoReleaseServerProcess", ptr: crate::Ptr(super::combase::CoReleaseServerProcess as *const ()) },
    crate::Export { name: "CoSwitchCallContext", ptr: crate::Ptr(super::combase::CoSwitchCallContext as *const ()) },
    crate::Export { name: "CoUnmarshalHresult", ptr: crate::Ptr(super::combase::CoUnmarshalHresult as *const ()) },
    crate::Export { name: "CreateErrorInfo", ptr: crate::Ptr(super::combase::CreateErrorInfo as *const ()) },
    crate::Export { name: "CreateILockBytesOnHGlobal", ptr: crate::Ptr(super::coml2::CreateILockBytesOnHGlobal as *const ()) },
    crate::Export { name: "FmtIdToPropStgName", ptr: crate::Ptr(super::coml2::FmtIdToPropStgName as *const ()) },
    crate::Export { name: "GetConvertStg", ptr: crate::Ptr(super::coml2::GetConvertStg as *const ()) },
    crate::Export { name: "GetErrorInfo", ptr: crate::Ptr(super::combase::GetErrorInfo as *const ()) },
    crate::Export { name: "GetHGlobalFromILockBytes", ptr: crate::Ptr(super::coml2::GetHGlobalFromILockBytes as *const ()) },
    crate::Export { name: "ProgIDFromCLSID", ptr: crate::Ptr(super::combase::ProgIDFromCLSID as *const ()) },
    crate::Export { name: "PropStgNameToFmtId", ptr: crate::Ptr(super::coml2::PropStgNameToFmtId as *const ()) },
    crate::Export { name: "PropSysAllocString", ptr: crate::Ptr(super::oleaut32::SysAllocString as *const ()) },
    crate::Export { name: "PropSysFreeString", ptr: crate::Ptr(super::oleaut32::SysFreeString as *const ()) },
    crate::Export { name: "ReadClassStg", ptr: crate::Ptr(super::coml2::ReadClassStg as *const ()) },
    crate::Export { name: "ReadClassStm", ptr: crate::Ptr(super::coml2::ReadClassStm as *const ()) },
    crate::Export { name: "SetErrorInfo", ptr: crate::Ptr(super::combase::SetErrorInfo as *const ()) },
    crate::Export { name: "StgCreateDocfile", ptr: crate::Ptr(super::coml2::StgCreateDocfile as *const ()) },
    crate::Export { name: "StgCreateDocfileOnILockBytes", ptr: crate::Ptr(super::coml2::StgCreateDocfileOnILockBytes as *const ()) },
    crate::Export { name: "StgCreatePropSetStg", ptr: crate::Ptr(super::coml2::StgCreatePropSetStg as *const ()) },
    crate::Export { name: "StgCreatePropStg", ptr: crate::Ptr(super::coml2::StgCreatePropStg as *const ()) },
    crate::Export { name: "StgCreateStorageEx", ptr: crate::Ptr(super::coml2::StgCreateStorageEx as *const ()) },
    crate::Export { name: "StgIsStorageFile", ptr: crate::Ptr(super::coml2::StgIsStorageFile as *const ()) },
    crate::Export { name: "StgIsStorageILockBytes", ptr: crate::Ptr(super::coml2::StgIsStorageILockBytes as *const ()) },
    crate::Export { name: "StgOpenPropStg", ptr: crate::Ptr(super::coml2::StgOpenPropStg as *const ()) },
    crate::Export { name: "StgOpenStorage", ptr: crate::Ptr(super::coml2::StgOpenStorage as *const ()) },
    crate::Export { name: "StgOpenStorageEx", ptr: crate::Ptr(super::coml2::StgOpenStorageEx as *const ()) },
    crate::Export { name: "StgOpenStorageOnILockBytes", ptr: crate::Ptr(super::coml2::StgOpenStorageOnILockBytes as *const ()) },
    crate::Export { name: "StgSetTimes", ptr: crate::Ptr(super::coml2::StgSetTimes as *const ()) },
    crate::Export { name: "WriteClassStg", ptr: crate::Ptr(super::coml2::WriteClassStg as *const ()) },
    crate::Export { name: "WriteClassStm", ptr: crate::Ptr(super::coml2::WriteClassStm as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
#[allow(dead_code)]
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CO_E_CLASSSTRING: HRESULT = 0x8004_01F3u32 as i32;
const CO_E_IIDSTRING: HRESULT = 0x8004_01F4u32 as i32;
const CO_S_NOTALLINTERFACES: HRESULT = 0x0008_0012;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as i32;
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as i32;
const STG_E_SEEKERROR: HRESULT = 0x8003_0019u32 as i32;
const STG_E_INVALIDPARAMETER: HRESULT = 0x8003_0057u32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00FFu32 as i32;
const HKEY_CLASSES_ROOT_RAW: usize = 0x8000_0000;
const DRAGDROP_E_NOTREGISTERED: HRESULT = 0x8004_0100u32 as i32;
const DRAGDROP_E_ALREADYREGISTERED: HRESULT = 0x8004_0101u32 as i32;
const DRAGDROP_E_INVALIDHWND: HRESULT = 0x8004_0102u32 as i32;

const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;

const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;
const STREAM_SEEK_END: u32 = 2;

const STGTY_STREAM: u32 = 2;
const STGM_READWRITE: u32 = 0x0000_0002;
const STATFLAG_DEFAULT: u32 = 0;
const STATFLAG_NONAME: u32 = 1;

const TYMED_NULL: u32 = 0;
const TYMED_HGLOBAL: u32 = 1;
const TYMED_FILE: u32 = 2;
const TYMED_ISTREAM: u32 = 4;
const TYMED_ISTORAGE: u32 = 8;
const TYMED_GDI: u32 = 16;
const TYMED_MFPICT: u32 = 32;
const TYMED_ENHMF: u32 = 64;


const IID_IUNKNOWN_BYTES: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_ICLASSFACTORY_BYTES: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IMALLOC_BYTES: [u8; 16] = [
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IMARSHAL_BYTES: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_ISTREAM_BYTES: [u8; 16] = [
    0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_ISEQUENTIALSTREAM_BYTES: [u8; 16] = [
    0x30, 0x3A, 0x73, 0x0C, 0x1C, 0x2A, 0xCE, 0x11, 0xAD, 0xE5, 0x00, 0xAA, 0x00, 0x44, 0x77, 0x3D,
];
const IID_IAGILEOBJECT_BYTES: [u8; 16] = [
    0x94, 0x2B, 0xEA, 0x94, 0xCC, 0xE9, 0xE0, 0x49, 0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90,
];
const CLSID_INPROCFREEMARSHALER_BYTES: [u8; 16] = [
    0x3A, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const CLSID_MMDEVICEENUMERATOR_BYTES: [u8; 16] = [
    0x95, 0x03, 0xDE, 0xBC, 0x2F, 0xE5, 0x7C, 0x46, 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ComApartment {
    Sta,
    Mta,
}

#[derive(Clone, Copy, Default)]
struct ComThreadState {
    com_refs: u32,
    ole_refs: u32,
    apartment: Option<ComApartment>,
}

thread_local! {
    static COM_INIT: Cell<ComThreadState> = const { Cell::new(ComThreadState { com_refs: 0, ole_refs: 0, apartment: None }) };
}

pub(super) fn thread_snapshot() -> (u32, u32, u32, usize) {
    let state = COM_INIT.get();
    let flags = match state.apartment {
        Some(ComApartment::Sta) => 0x80,
        Some(ComApartment::Mta) => 0x100,
        None => 0,
    };
    let object = OLE_THREAD_OBJECT.get().unwrap_or(std::ptr::null_mut());
    (state.com_refs, state.ole_refs, flags, object as usize)
}

fn register_vtable_ptrs(ptrs: &[usize]) {
    for &addr in ptrs {
        if addr != 0 {
            crate::register_native_va(addr as u64, addr);
        }
    }
}

/// Invoke `IUnknown::QueryInterface` (slot 0) on any COM object (guest or native).
unsafe fn com_call_qi(obj: *mut c_void, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(0));
    if method == 0 {
        return E_NOINTERFACE;
    }
    crate::call_guest8(method, obj as u64, riid as u64, ppv as u64, 0, 0, 0, 0, 0) as HRESULT
}

/// Invoke `IUnknown::AddRef` (slot 1) on any COM object (guest or native).
unsafe fn com_call_add_ref(obj: *mut c_void) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return 0;
    }
    let method = std::ptr::read_unaligned(vtbl.add(1));
    if method == 0 {
        return 0;
    }
    crate::call_guest8(method, obj as u64, 0, 0, 0, 0, 0, 0, 0) as u32
}

/// Invoke `IUnknown::Release` (slot 2) on any COM object (guest or native).
unsafe fn com_call_release(obj: *mut c_void) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return 0;
    }
    let method = std::ptr::read_unaligned(vtbl.add(2));
    if method == 0 {
        return 0;
    }
    crate::call_guest8(method, obj as u64, 0, 0, 0, 0, 0, 0, 0) as u32
}

/// Invoke `ISequentialStream::Read` (slot 3) on any `IStream*` (guest or native).
unsafe fn com_stream_read(pstm: *mut c_void, pv: *mut c_void, cb: u32, pcb_read: *mut u32) -> HRESULT {
    let vtbl = std::ptr::read_unaligned(pstm as *const *const usize);
    if vtbl.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(3));
    if method == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8(method, pstm as u64, pv as u64, cb as u64, pcb_read as u64, 0, 0, 0, 0) as HRESULT
}

/// Invoke `ISequentialStream::Write` (slot 4) on any `IStream*` (guest or native).
unsafe fn com_stream_write(pstm: *mut c_void, pv: *const c_void, cb: u32, pcb_written: *mut u32) -> HRESULT {
    let vtbl = std::ptr::read_unaligned(pstm as *const *const usize);
    if vtbl.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(4));
    if method == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8(method, pstm as u64, pv as u64, cb as u64, pcb_written as u64, 0, 0, 0, 0) as HRESULT
}

unsafe fn read_guid_bytes(p: *const u8) -> Option<[u8; 16]> {
    if p.is_null() {
        return None;
    }
    let mut b = [0u8; 16];
    std::ptr::copy_nonoverlapping(p, b.as_mut_ptr(), 16);
    Some(b)
}

pub unsafe extern "win64" fn CoCreateGuid(g: *mut u8) -> HRESULT {
    if g.is_null() {
        return E_INVALIDARG;
    }
    let v = new_guid();
    std::ptr::copy_nonoverlapping(v.as_ptr(), g, 16);
    S_OK
}

fn com_init_apartment(want: ComApartment) -> HRESULT {
    COM_INIT.with(|c| {
        let mut st = c.get();
        if st.com_refs == 0 {
            super::combase::set_proxy_apartment(Some(want == ComApartment::Mta));
            st.com_refs = 1;
            st.apartment = Some(want);
            c.set(st);
            S_OK
        } else if st.apartment == Some(want) {
            st.com_refs = st.com_refs.saturating_add(1);
            c.set(st);
            S_FALSE
        } else {
            RPC_E_CHANGED_MODE
        }
    })
}

fn com_uninit() {
    let reached_zero = COM_INIT.with(|c| {
        let mut st = c.get();
        if st.com_refs == 0 {
            false
        } else {
            st.com_refs -= 1;
            if st.com_refs == 0 {
                st.apartment = None;
                st.ole_refs = 0;
                c.set(st);
                true
            } else {
                c.set(st);
                false
            }
        }
    });
    if reached_zero {
        super::combase::cancel::clear_thread();
        super::combase::set_proxy_apartment(None);
        crate::misc::oleaut32::clear_thread_error_info();
        ole98::apartment_stopped();
    }
}

pub unsafe extern "win64" fn CoInitialize(r: *mut c_void) -> HRESULT {
    CoInitializeEx(r, COINIT_APARTMENTTHREADED)
}

pub unsafe extern "win64" fn CoInitializeEx(r: *mut c_void, model: u32) -> HRESULT {
    if !r.is_null() {
        return E_INVALIDARG;
    }
    if thread_state_closing() {
        return E_UNEXPECTED;
    }
    super::combase::lifecycle::notify(3, model, COM_INIT.get().com_refs, S_OK);
    let want = if (model & COINIT_APARTMENTTHREADED) != 0 {
        ComApartment::Sta
    } else {
        ComApartment::Mta
    };
    let hr = com_init_apartment(want);
    if hr == S_OK {
        ole98::apartment_started();
    }
    super::combase::ole_tls::refresh();
    super::combase::lifecycle::notify(4, model, COM_INIT.get().com_refs, hr)
}

pub unsafe extern "win64" fn CoUninitialize() {
    super::combase::lifecycle::notify(5, 0, COM_INIT.get().com_refs, S_OK);
    com_uninit();
    super::combase::ole_tls::refresh();
    super::combase::lifecycle::notify(6, 0, COM_INIT.get().com_refs, S_OK);
}

pub(crate) fn ole_initialized() -> bool {
    COM_INIT.with(|c| c.get().ole_refs != 0)
}

pub unsafe extern "win64" fn OleInitialize(r: *mut c_void) -> HRESULT {
    if !r.is_null() {
        return E_INVALIDARG;
    }
    let hr = CoInitializeEx(r, COINIT_APARTMENTTHREADED);
    if hr < 0 {
        return hr;
    }
    COM_INIT.with(|c| {
        let mut st = c.get();
        let prev_ole = st.ole_refs;
        st.ole_refs = prev_ole.saturating_add(1);
        c.set(st);
        super::combase::ole_tls::refresh();
        if prev_ole == 0 {
            S_OK
        } else {
            S_FALSE
        }
    })
}

pub unsafe extern "win64" fn OleUninitialize() {
    let should_uninit = COM_INIT.with(|c| {
        let mut st = c.get();
        if st.ole_refs == 0 {
            false
        } else {
            st.ole_refs -= 1;
            c.set(st);
            true
        }
    });
    if should_uninit {
        if !ole_initialized() {
            clipboard::uninitialize();
            menu::uninitialize();
        }
        CoUninitialize();
    }
}

/// Dynamic COM class factory registered by middleware or game targets.
pub type ComClassFactory =
    unsafe fn(clsid: *const u8, iid: *const u8, outer: *mut c_void, out: *mut *mut c_void) -> Option<HRESULT>;

static EXTRA_COM_FACTORIES: std::sync::RwLock<Vec<ComClassFactory>> = std::sync::RwLock::new(Vec::new());

/// Register an additional in-process COM class factory checked by [`CoCreateInstance`].
pub fn register_com_factory(factory: ComClassFactory) {
    EXTRA_COM_FACTORIES.write().unwrap().push(factory);
}

struct RegisteredClassObject {
    cookie: u32,
    clsid: [u8; 16],
    punk: Arc<crate::com::ComPtr>,
    cls_context: u32,
    suspended: bool,
}

static NEXT_CLASS_REG_COOKIE: AtomicU32 = AtomicU32::new(1);
static REGISTERED_CLASS_OBJECTS: LazyLock<Mutex<Vec<RegisteredClassObject>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static INPROC_SERVER_DLLS: LazyLock<Mutex<HashMap<[u8; 16], String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Associate a COM CLSID with an in-process server DLL exporting `DllGetClassObject`.
#[allow(dead_code)]
pub fn register_inproc_server_dll(clsid: crate::com::Guid, dll_name: impl Into<String>) {
    INPROC_SERVER_DLLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(clsid.to_bytes(), dll_name.into());
}

#[allow(dead_code)]
pub fn unregister_inproc_server_dll(clsid: crate::com::Guid) {
    INPROC_SERVER_DLLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&clsid.to_bytes());
}

pub(super) fn find_registered_class_object(clsid: &[u8; 16], ctx: u32) -> Option<Arc<crate::com::ComPtr>> {
    let regs = REGISTERED_CLASS_OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    regs.iter()
        .rev()
        .find(|e| !e.suspended && e.clsid == *clsid
            && (ctx == 0 || e.cls_context == 0 || (e.cls_context & ctx) != 0))
        .map(|e| Arc::clone(&e.punk))
}

// Wine 12.0-rc2 dlls/ole32/tests/marshal.c, test_server, and
// include/objbase.h. A MULTIPLEUSE local server is also available
// directly in-process once its suspended registration is resumed.
const CLSCTX_LOCAL_SERVER: u32 = 4;
const REGCLS_MULTIPLEUSE: u32 = 1;
const REGCLS_SUSPENDED: u32 = 4;

pub(super) fn suspend_class_objects(suspend: bool) {
    let mut classes = REGISTERED_CLASS_OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    for class in classes.iter_mut() {
        if !suspend || class.cls_context & CLSCTX_LOCAL_SERVER != 0 {
            class.suspended = suspend;
        }
    }
    super::combase::comwin110::on_class_objects_suspended(suspend);
}

unsafe fn try_builtin_dll_get_class_object(
    rclsid: *const u8,
    riid: *const u8,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if rclsid.is_null() || riid.is_null() || out.is_null() {
        return None;
    }
    type ByteServer = unsafe extern "win64" fn(*const u8, *const u8, *mut *mut c_void) -> HRESULT;
    const BYTE_SERVERS: &[ByteServer] = &[
        super::shell32::DllGetClassObject,
        super::propsys::DllGetClassObject,
        super::urlmon::DllGetClassObject,
        super::quartz::DllGetClassObject,
        super::devenum::DllGetClassObject,
        super::qcap::DllGetClassObject,
        super::qedit::DllGetClassObject,
        super::qasf::DllGetClassObject,
        super::qdvd::DllGetClassObject,
        super::amstream::DllGetClassObject,
    ];
    for &get_co in BYTE_SERVERS {
        let hr = get_co(rclsid, riid, out);
        if hr != CLASS_E_CLASSNOTAVAILABLE {
            return Some(hr);
        }
    }

    let clsid_g = crate::com::read_guid_from_bytes(rclsid)?;
    let iid_g = crate::com::read_guid_from_bytes(riid)?;
    type GuidServer = unsafe extern "win64" fn(
        *const crate::com::Guid,
        *const crate::com::Guid,
        *mut *mut c_void,
    ) -> HRESULT;
    const GUID_SERVERS: &[GuidServer] = &[
        super::oleacc::DllGetClassObject,
        super::uiautomationcore::DllGetClassObject,
        super::ddraw::DllGetClassObject,
        super::ddrawex::DllGetClassObject,
        super::d3drm::DllGetClassObject,
        super::d3dxof::DllGetClassObject,
        super::dxdiagn::DllGetClassObject,
        super::dinput::DllGetClassObject,
        super::directmanipulation::DllGetClassObject,
        super::mfmediaengine::DllGetClassObject,
        super::mfasfsrcsnk::DllGetClassObject,
        super::mfmp4srcsnk::DllGetClassObject,
        super::mfsrcsnk::DllGetClassObject,
        super::msauddecmft::DllGetClassObject,
        super::msmpeg2vdec::DllGetClassObject,
        super::wmvdecod::DllGetClassObject,
        super::dsdmo::DllGetClassObject,
        super::resampledmo::DllGetClassObject,
        super::xactengine3_7::DllGetClassObject,
        super::sapi::DllGetClassObject,
        super::dmusic::DllGetClassObject,
        super::dmsynth::DllGetClassObject,
        super::dmime::DllGetClassObject,
        super::dmloader::DllGetClassObject,
        super::dmband::DllGetClassObject,
        super::dmcompos::DllGetClassObject,
        super::dmscript::DllGetClassObject,
        super::dmstyle::DllGetClassObject,
        super::dswave::DllGetClassObject,
        super::dplayx::DllGetClassObject,
        super::dpnet::DllGetClassObject,
        super::dpnhpast::DllGetClassObject,
        super::dpnhupnp::DllGetClassObject,
        super::dpvoice::DllGetClassObject,
        super::mp3dmod::DllGetClassObject,
        super::wmadmod::DllGetClassObject,
        super::colorcnv::DllGetClassObject,
        super::vidreszr::DllGetClassObject,
        super::activeds::DllGetClassObject,
        super::adsldp::DllGetClassObject,
        super::dsquery::DllGetClassObject,
        super::dsuiext::DllGetClassObject,
        super::gameux::DllGetClassObject,
        super::wpc::DllGetClassObject,
        super::msi::DllGetClassObject,
        super::msado15::DllGetClassObject,
        super::msdaps::DllGetClassObject,
        super::msdasql::DllGetClassObject,
        super::wbemprox::DllGetClassObject,
        super::wmiutils::DllGetClassObject,
        super::wbemdisp::DllGetClassObject,
        super::msxml3::DllGetClassObject,
        super::mlang::DllGetClassObject,
        super::hnetcfg::DllGetClassObject,
        super::netprofm::DllGetClassObject,
        super::netcfgx::DllGetClassObject,
        super::atl::DllGetClassObject,
        super::inseng::DllGetClassObject,
        super::wuapi::DllGetClassObject,
        super::qmgr::DllGetClassObject,
        super::qmgrprxy::DllGetClassObject,
        super::comcat::DllGetClassObject,
        super::uianimation::DllGetClassObject,
        super::uiribbon::DllGetClassObject,
        super::inetcomm::DllGetClassObject,
        super::mshtml::DllGetClassObject,
        super::ieframe::DllGetClassObject,
        super::ieproxy::DllGetClassObject,
        super::jscript::DllGetClassObject,
        super::vbscript::DllGetClassObject,
        super::chakra::DllGetClassObject,
        super::dispex::DllGetClassObject,
        super::scrrun::DllGetClassObject,
        super::scrobj::DllGetClassObject,
        super::wmp::DllGetClassObject,
        super::wmphoto::DllGetClassObject,
        super::photometadatahandler::DllGetClassObject,
        super::explorerframe::DllGetClassObject,
        super::browseui::DllGetClassObject,
        super::thumbcache::DllGetClassObject,
        super::hlink::DllGetClassObject,
        super::inkobj::DllGetClassObject,
        super::rtscom::DllGetClassObject,
        super::diasymreader::DllGetClassObject,
        super::taskschd::DllGetClassObject,
        super::mstask::DllGetClassObject,
        super::msctfp::DllGetClassObject,
        super::msimtf::DllGetClassObject,
        super::tiptsf::DllGetClassObject,
        super::objsel::DllGetClassObject,
        super::mmcndmgr::DllGetClassObject,
        super::msident::DllGetClassObject,
        super::infosoft::DllGetClassObject,
        super::sti::DllGetClassObject,
        super::wiaservc::DllGetClassObject,
        super::pstorec::DllGetClassObject,
        super::dx8vb::DllGetClassObject,
        super::l3codecx_ax::DllGetClassObject,
        super::ksproxy_ax::DllGetClassObject,
        super::mfh264enc::DllGetClassObject,
        super::mfwmaaec::DllGetClassObject,
        super::msvdsp::DllGetClassObject,
        super::msvproc::DllGetClassObject,
        super::msttsengine::DllGetClassObject,
        super::comsvcs::DllGetClassObject,
        super::olepro32::DllGetClassObject,
        super::oledb32::DllGetClassObject,
        super::opcservices::DllGetClassObject,
        super::packager::DllGetClassObject,
        super::itss::DllGetClassObject,
        super::actxprxy::DllGetClassObject,
        super::ia2comproxy::DllGetClassObject,
        super::shdocvw::DllGetClassObject,
    ];
    for &get_co in GUID_SERVERS {
        let hr = get_co(&clsid_g, &iid_g, out);
        if hr != CLASS_E_CLASSNOTAVAILABLE {
            return Some(hr);
        }
    }
    None
}

unsafe fn try_inproc_dll_get_class_object(
    clsid: &[u8; 16],
    ctx: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if ctx != 0 && (ctx & CLSCTX_INPROC_SERVER) == 0 {
        return None;
    }
    let dll_name = INPROC_SERVER_DLLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(clsid)
        .cloned()?;
    libraries::get_class_object(&dll_name, clsid, riid, out)
}

pub unsafe extern "win64" fn CoRegisterClassObject(
    rclsid: *const u8,
    p_unk: *mut c_void,
    dw_cls_context: u32,
    flags: u32,
    lpdw_register: *mut u32,
) -> HRESULT {
    if lpdw_register.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(lpdw_register, 0);
    let Some(clsid) = read_guid_bytes(rclsid) else {
        return E_INVALIDARG;
    };
    if p_unk.is_null() {
        return E_INVALIDARG;
    }
    // Retain via AddRef strictly OUTSIDE any mutex.
    let Some(retained) = crate::com::ComPtr::retain(p_unk) else {
        return E_INVALIDARG;
    };
    let cookie = NEXT_CLASS_REG_COOKIE.fetch_add(1, Ordering::Relaxed);
    let punk = Arc::new(retained);
    let cls_context = if dw_cls_context & CLSCTX_LOCAL_SERVER != 0 && flags & REGCLS_MULTIPLEUSE != 0 {
        dw_cls_context | CLSCTX_INPROC_SERVER
    } else {
        dw_cls_context
    };
    // Publish both indices before a concurrent suspension or revoke can see
    // the cookie. The DDE index shares the retained reference without AddRef.
    let mut classes = REGISTERED_CLASS_OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    classes.push(RegisteredClassObject {
        cookie, clsid, punk: Arc::clone(&punk), cls_context, suspended: flags & REGCLS_SUSPENDED != 0,
    });
    super::combase::comwin110::on_class_object_registered(cookie, clsid, punk, cls_context, flags);
    drop(classes);
    std::ptr::write_unaligned(lpdw_register, cookie);
    S_OK
}

pub unsafe extern "win64" fn CoRevokeClassObject(dw_register: u32) -> HRESULT {
    if dw_register == 0 {
        return E_INVALIDARG;
    }
    let removed = {
        let mut regs = REGISTERED_CLASS_OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
        regs.iter()
            .position(|e| e.cookie == dw_register)
            .map(|i| regs.remove(i))
    };
    // Drop Arc<ComPtr> (potentially calling guest Release) strictly OUTSIDE mutex.
    match removed {
        Some(entry) => {
            super::combase::comwin110::on_class_object_revoked(dw_register);
            drop(entry);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn CoCreateInstance(
    clsid: *const u8,
    outer: *mut c_void,
    ctx: u32,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(original) = crate::com::read_guid_from_bytes(clsid) else {
        return E_INVALIDARG;
    };
    let class = match activation::resolve(ActivationSource::Unspecified, original) {
        Ok(class) => class,
        Err(hr) => return hr,
    };
    create_resolved(class.to_bytes().as_ptr(), outer, ctx, iid, out)
}

// Class factories and source-aware OLE loaders have already consulted
// IActivationFilter. Do not filter their replacement CLSID a second time.
pub(super) unsafe fn create_resolved(
    clsid: *const u8,
    outer: *mut c_void,
    ctx: u32,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    // CoCreateInstanceEx routes through this function. Apply one level of
    // TreatAs before factory lookup, except for CLSCTX_APPCONTAINER.
    let mut redirected = crate::com::Guid::default();
    let clsid = if ctx & 0x0040_0000 == 0 && !clsid.is_null()
        && super::combase::CoGetTreatAsClass(clsid.cast(), &mut redirected) == S_OK
    {
        std::ptr::addr_of!(redirected).cast::<u8>()
    } else {
        clsid
    };
    // 1. Registered in-proc class objects (CoRegisterClassObject) take precedence.
    if let Some(clsid_bytes) = read_guid_bytes(clsid) {
        let registered = match activation::registered_factory(&clsid_bytes, ctx, true) {
            Ok(value) => value,
            Err(hr) => return hr,
        };
        if let Some(reg_punk) = registered {
            let mut cf_ptr: *mut c_void = std::ptr::null_mut();
            let qhr = com_call_qi(reg_punk.as_ptr(), IID_ICLASSFACTORY_BYTES.as_ptr(), &mut cf_ptr);
            if qhr < 0 || cf_ptr.is_null() {
                return if qhr < 0 { qhr } else { E_NOINTERFACE };
            }
            let hr = crate::com::com_invoke_hresult(
                cf_ptr,
                &crate::com::IID_IClassFactory,
                3, // IClassFactory::CreateInstance
                &[outer as u64, iid as u64, out as u64],
            );
            com_call_release(cf_ptr);
            return hr;
        }
    }
    // 2. Dynamic class factories registered by game targets / plugins.
    if let Ok(factories) = EXTRA_COM_FACTORIES.read().map(|f| f.clone()) {
        for factory in factories.iter().rev() {
            if let Some(hr) = factory(clsid, iid, outer, out) {
                return hr;
            }
        }
    }
    // 3. Built-in Rust in-process COM classes.
    if let Some(hr) = super::dinput8::create_instance(clsid, iid, outer, out) {
        return hr;
    }
    if let Some(hr) = super::msctf::create_instance(clsid, iid, outer, out) {
        return hr;
    }
    if let (Some(c), Some(i)) = (
        crate::com::read_guid_from_bytes(clsid),
        crate::com::read_guid_from_bytes(iid),
    ) {
        if let Some(hr) = builtin::create_instance(c, i, outer, out) {
            return hr;
        }
        if let Some(hr) = super::combase::ctx171::create_instance(c, i, outer, out) {
            return hr;
        }
        if let Some(hr) = moniker::create_instance(c, i, outer, out) {
            return hr;
        }
        if let Some(hr) = linked::create_instance(c, i, outer, out) {
            return hr;
        }
        if let Some(hr) = super::shell32::create_instance(&c, &i, outer, out) {
            return hr;
        }
        if let Some(hr) = super::windowscodecs::create_instance(&c, &i, outer, out) {
            return hr;
        }
        if let Some(hr) = super::xapofx1_5::create_instance(&c, &i, outer, out) {
            return hr;
        }
        if c == super::wintypes::CLSID_CorMetaDataDispenser
            || c == super::wintypes::CLSID_CorMetaDataDispenserRuntime
        {
            if !outer.is_null() {
                return CLASS_E_NOAGGREGATION;
            }
            return super::wintypes::MetaDataGetDispenser(clsid, iid, out);
        }
        if c == super::comctl32_v6::CLSID_ImageList {
            return super::comctl32_v6::ImageList_CoCreateInstance(&c, outer, &i, out);
        }
        if c == CLSID_WIC_COLOR_TRANSFORM {
            if !outer.is_null() {
                return CLASS_E_NOAGGREGATION;
            }
            let mut ct: *mut c_void = std::ptr::null_mut();
            let hr = super::windowscodecsext::WICCreateColorTransform_Proxy(&mut ct);
            if hr < 0 || ct.is_null() {
                return if hr < 0 { hr } else { E_FAIL };
            }
            let qhr = com_call_qi(ct, iid, out);
            com_call_release(ct);
            return qhr;
        }
    }
    // 3b. Built-in in-process COM server DLLs exposing DllGetClassObject.
    {
        let mut cf_ptr: *mut c_void = std::ptr::null_mut();
        if let Some(ghr) = try_builtin_dll_get_class_object(
            clsid,
            IID_ICLASSFACTORY_BYTES.as_ptr(),
            &mut cf_ptr,
        ) {
            if ghr < 0 || cf_ptr.is_null() {
                return if ghr < 0 { ghr } else { CLASS_E_CLASSNOTAVAILABLE };
            }
            let hr = crate::com::com_invoke_hresult(
                cf_ptr,
                &crate::com::IID_IClassFactory,
                3,
                &[outer as u64, iid as u64, out as u64],
            );
            com_call_release(cf_ptr);
            return hr;
        }
    }
    if let Some(clsid_bytes) = read_guid_bytes(clsid) {
        if clsid_bytes == CLSID_INPROCFREEMARSHALER_BYTES {
            let mut ftm_unk: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateFreeThreadedMarshaler(outer, &mut ftm_unk);
            if hr != S_OK {
                return hr;
            }
            if let Some(iid_bytes) = read_guid_bytes(iid) {
                if iid_bytes == IID_IUNKNOWN_BYTES {
                    std::ptr::write_unaligned(out, ftm_unk);
                    return S_OK;
                }
                let qhr = com_call_qi(ftm_unk, iid, out);
                com_call_release(ftm_unk);
                return qhr;
            }
            com_call_release(ftm_unk);
            return E_INVALIDARG;
        }
    }
    if let (Some(c), Some(i)) = (
        crate::audio::com::GUID::read(clsid as *const crate::audio::com::GUID),
        crate::audio::com::GUID::read(iid as *const crate::audio::com::GUID),
    ) {
        let known = c == crate::audio::com::CLSID_MMDeviceEnumerator;
        if known && !outer.is_null() {
            return crate::audio::com::CLASS_E_NOAGGREGATION;
        }
        if let Some(hr) = crate::audio::create_instance(&c, &i, out) {
            return hr;
        }
    }
    // 4. Registered in-proc server DLL exporting DllGetClassObject.
    if let Some(clsid_bytes) = read_guid_bytes(clsid) {
        let mut cf_ptr: *mut c_void = std::ptr::null_mut();
        if let Some(ghr) = try_inproc_dll_get_class_object(
            &clsid_bytes,
            ctx,
            IID_ICLASSFACTORY_BYTES.as_ptr(),
            &mut cf_ptr,
        ) {
            if ghr < 0 || cf_ptr.is_null() {
                return if ghr < 0 { ghr } else { CLASS_E_CLASSNOTAVAILABLE };
            }
            let hr = crate::com::com_invoke_hresult(
                cf_ptr,
                &crate::com::IID_IClassFactory,
                3,
                &[outer as u64, iid as u64, out as u64],
            );
            com_call_release(cf_ptr);
            return hr;
        }
    }
    let clsid_g = read_guid_bytes(clsid).map(crate::com::Guid::from_bytes);
    let iid_g = read_guid_bytes(iid).map(crate::com::Guid::from_bytes);
    crate::com::warn_unknown_clsid_once("CoCreateInstance", clsid_g.as_ref(), iid_g.as_ref());
    REGDB_E_CLASSNOTREG
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`CoCreateInstanceEx`, LGPL-2.1-or-later).
/// `MULTI_QI` layout (24 bytes on x86-64): `{ pIID: *const u8 @+0, pItf: *mut c_void @+8, hr: HRESULT @+16 }`.
pub unsafe extern "win64" fn CoCreateInstanceEx(
    clsid: *const u8,
    outer: *mut c_void,
    ctx: u32,
    _server_info: *mut c_void,
    count: u32,
    results: *mut u8,
) -> HRESULT {
    if count == 0 || results.is_null() {
        return E_INVALIDARG;
    }
    let n = count as usize;
    // Initialize every MULTI_QI entry and validate IID pointers before creating the instance.
    for i in 0..n {
        let entry = results.add(i * 24);
        let piid = std::ptr::read_unaligned(entry as *const *const u8);
        std::ptr::write_unaligned(entry.add(8) as *mut *mut c_void, std::ptr::null_mut());
        std::ptr::write_unaligned(entry.add(16) as *mut HRESULT, E_NOINTERFACE);
        if piid.is_null() {
            return E_INVALIDARG;
        }
    }

    let mut punk: *mut c_void = std::ptr::null_mut();
    let hr_create = CoCreateInstance(clsid, outer, ctx, IID_IUNKNOWN_BYTES.as_ptr(), &mut punk);
    if hr_create < 0 || punk.is_null() {
        let err_hr = if hr_create < 0 { hr_create } else { E_NOINTERFACE };
        for i in 0..n {
            std::ptr::write_unaligned(results.add(i * 24 + 16) as *mut HRESULT, err_hr);
        }
        return err_hr;
    }

    let mut succeeded = 0usize;
    for i in 0..n {
        let entry = results.add(i * 24);
        let piid = std::ptr::read_unaligned(entry as *const *const u8);
        let mut iface: *mut c_void = std::ptr::null_mut();
        let qhr = com_call_qi(punk, piid, &mut iface);
        std::ptr::write_unaligned(entry.add(8) as *mut *mut c_void, iface);
        std::ptr::write_unaligned(entry.add(16) as *mut HRESULT, qhr);
        if qhr >= 0 {
            succeeded += 1;
        }
    }
    com_call_release(punk);

    if succeeded == n {
        S_OK
    } else if succeeded > 0 {
        CO_S_NOTALLINTERFACES
    } else {
        E_NOINTERFACE
    }
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`CoCreateInstanceFromApp`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn CoCreateInstanceFromApp(
    clsid: *const u8,
    outer: *mut c_void,
    ctx: u32,
    reserved: *mut c_void,
    count: u32,
    results: *mut u8,
) -> HRESULT {
    CoCreateInstanceEx(clsid, outer, ctx, reserved, count, results)
}

pub unsafe extern "win64" fn CoSetProxyBlanket(
    proxy: *mut c_void,
    authn_service: u32,
    authz_service: u32,
    principal: *mut u16,
    authn_level: u32,
    imp_level: u32,
    identity: *mut c_void,
    capabilities: u32,
) -> HRESULT {
    super::combase::CoSetProxyBlanket(
        proxy, authn_service, authz_service, principal, authn_level,
        imp_level, identity, capabilities,
    )
}

pub unsafe extern "win64" fn CoLockObjectExternal(
    p_unk: *mut c_void,
    f_lock: BOOL,
    _f_last_unlock_releases: BOOL,
) -> HRESULT {
    if p_unk.is_null() {
        return E_INVALIDARG;
    }
    if f_lock != 0 {
        com_call_add_ref(p_unk);
    } else {
        com_call_release(p_unk);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Free-Threaded Marshaler (`CoCreateFreeThreadedMarshaler` / `IMarshal`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct IMarshalVtbl {
    query_interface: unsafe extern "win64" fn(*mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
    release: unsafe extern "win64" fn(*mut c_void) -> u32,
    get_unmarshal_class: unsafe extern "win64" fn(
        *mut c_void,
        *const u8,
        *mut c_void,
        u32,
        *mut c_void,
        u32,
        *mut u8,
    ) -> HRESULT,
    get_marshal_size_max: unsafe extern "win64" fn(
        *mut c_void,
        *const u8,
        *mut c_void,
        u32,
        *mut c_void,
        u32,
        *mut u32,
    ) -> HRESULT,
    marshal_interface: unsafe extern "win64" fn(
        *mut c_void,
        *mut c_void,
        *const u8,
        *mut c_void,
        u32,
        *mut c_void,
        u32,
    ) -> HRESULT,
    unmarshal_interface: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const u8, *mut *mut c_void) -> HRESULT,
    release_marshal_data: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT,
    disconnect_object: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT,
}

/// In-process Free-Threaded Marshaler supporting COM aggregation (`punkOuter`).
/// Offset 0 is the non-delegating `IUnknown` (also exposing `IMarshal` methods
/// when unaggregated), and offset 8 is the delegating `IMarshal` sub-interface.
#[repr(C)]
struct FtmObj {
    unk_vtbl: *const IMarshalVtbl,
    marshal_vtbl: *const IMarshalVtbl,
    refs: AtomicU32,
    outer: *mut c_void,
}

unsafe fn ftm_from_marshal(iface: *mut c_void) -> *mut FtmObj {
    (iface as *mut u8).sub(std::mem::size_of::<*const IMarshalVtbl>()) as *mut FtmObj
}

unsafe extern "win64" fn ftm_unk_qi(this: *mut c_void, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(iid) = read_guid_bytes(riid) else {
        return E_INVALIDARG;
    };
    let obj = &*(this as *const FtmObj);
    if iid == IID_IUNKNOWN_BYTES {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this);
        S_OK
    } else if iid == IID_IMARSHAL_BYTES || iid == IID_IAGILEOBJECT_BYTES {
        if !obj.outer.is_null() {
            com_call_add_ref(obj.outer);
            let m_ptr = (this as *mut u8).add(std::mem::size_of::<*const IMarshalVtbl>()) as *mut c_void;
            std::ptr::write_unaligned(ppv, m_ptr);
        } else {
            obj.refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this);
        }
        S_OK
    } else {
        crate::com::warn_qi_failed_once("FreeThreadedMarshaler", &crate::com::Guid::from_bytes(iid));
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ftm_unk_add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const FtmObj);
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ftm_unk_release(this: *mut c_void) -> u32 {
    let ptr = this as *mut FtmObj;
    let remaining = (&*ptr).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(ptr));
    }
    remaining
}

unsafe extern "win64" fn ftm_marshal_qi(this: *mut c_void, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
    let obj = &*ftm_from_marshal(this);
    if !obj.outer.is_null() {
        return com_call_qi(obj.outer, riid, ppv);
    }
    ftm_unk_qi(ftm_from_marshal(this) as *mut c_void, riid, ppv)
}

unsafe extern "win64" fn ftm_marshal_add_ref(this: *mut c_void) -> u32 {
    let obj = &*ftm_from_marshal(this);
    if !obj.outer.is_null() {
        return com_call_add_ref(obj.outer);
    }
    ftm_unk_add_ref(ftm_from_marshal(this) as *mut c_void)
}

unsafe extern "win64" fn ftm_marshal_release(this: *mut c_void) -> u32 {
    let obj = &*ftm_from_marshal(this);
    if !obj.outer.is_null() {
        return com_call_release(obj.outer);
    }
    ftm_unk_release(ftm_from_marshal(this) as *mut c_void)
}

// Share the process-local ownership registry with CoMarshalInterface.
// The wire token is opaque and never dispatched as a pointer.
unsafe extern "win64" fn ftm_get_unmarshal_class(
    _this: *mut c_void,
    _riid: *const u8,
    _pv: *mut c_void,
    dw_dest_context: u32,
    pv_dest_context: *mut c_void,
    mshlflags: u32,
    p_cid: *mut u8,
) -> HRESULT {
    super::combase::interface::ftm_class(dw_dest_context, pv_dest_context, mshlflags, p_cid)
}

unsafe extern "win64" fn ftm_get_marshal_size_max(
    _this: *mut c_void,
    _riid: *const u8,
    _pv: *mut c_void,
    dw_dest_context: u32,
    pv_dest_context: *mut c_void,
    mshlflags: u32,
    p_size: *mut u32,
) -> HRESULT {
    super::combase::interface::ftm_size(dw_dest_context, pv_dest_context, mshlflags, p_size)
}

unsafe extern "win64" fn ftm_marshal_interface(
    _this: *mut c_void,
    p_stm: *mut c_void,
    riid: *const u8,
    pv: *mut c_void,
    dw_dest_context: u32,
    pv_dest_context: *mut c_void,
    mshlflags: u32,
) -> HRESULT {
    super::combase::interface::ftm_marshal(p_stm, riid, pv, dw_dest_context, pv_dest_context, mshlflags)
}

unsafe extern "win64" fn ftm_unmarshal_interface(
    _this: *mut c_void,
    p_stm: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    super::combase::interface::ftm_unmarshal(p_stm, riid, ppv)
}

unsafe extern "win64" fn ftm_release_marshal_data(_this: *mut c_void, p_stm: *mut c_void) -> HRESULT {
    super::combase::interface::ftm_release(p_stm)
}

unsafe extern "win64" fn ftm_disconnect_object(_this: *mut c_void, _dw_reserved: u32) -> HRESULT {
    S_OK
}

static FTM_UNK_VTBL: IMarshalVtbl = IMarshalVtbl {
    query_interface: ftm_unk_qi,
    add_ref: ftm_unk_add_ref,
    release: ftm_unk_release,
    get_unmarshal_class: ftm_get_unmarshal_class,
    get_marshal_size_max: ftm_get_marshal_size_max,
    marshal_interface: ftm_marshal_interface,
    unmarshal_interface: ftm_unmarshal_interface,
    release_marshal_data: ftm_release_marshal_data,
    disconnect_object: ftm_disconnect_object,
};

static FTM_MARSHAL_VTBL: IMarshalVtbl = IMarshalVtbl {
    query_interface: ftm_marshal_qi,
    add_ref: ftm_marshal_add_ref,
    release: ftm_marshal_release,
    get_unmarshal_class: ftm_get_unmarshal_class,
    get_marshal_size_max: ftm_get_marshal_size_max,
    marshal_interface: ftm_marshal_interface,
    unmarshal_interface: ftm_unmarshal_interface,
    release_marshal_data: ftm_release_marshal_data,
    disconnect_object: ftm_disconnect_object,
};

fn register_ftm_vtables() {
    unsafe {
        crate::com::register_host_vtable(
            crate::com::IID_IMarshal,
            (&FTM_MARSHAL_VTBL as *const IMarshalVtbl) as *const usize,
            9,
        );
    }
    register_vtable_ptrs(&[
        ftm_unk_qi as *const () as usize,
        ftm_unk_add_ref as *const () as usize,
        ftm_unk_release as *const () as usize,
    ]);
}

pub unsafe extern "win64" fn CoCreateFreeThreadedMarshaler(
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    register_ftm_vtables();
    let obj = Box::into_raw(Box::new(FtmObj {
        unk_vtbl: &FTM_UNK_VTBL,
        marshal_vtbl: &FTM_MARSHAL_VTBL,
        refs: AtomicU32::new(1),
        outer,
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CoInitializeSecurity(
    _sec_desc: *mut c_void,
    _auth_svc: i32,
    _as_auth_svc: *mut c_void,
    _reserved1: *mut c_void,
    _authn_level: u32,
    _imp_level: u32,
    _auth_list: *mut c_void,
    _capabilities: u32,
    _reserved3: *mut c_void,
) -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// `IClassFactory` and `CoGetClassObject`
// ---------------------------------------------------------------------------

#[repr(C)]
struct IClassFactoryVtbl {
    query_interface: unsafe extern "win64" fn(*mut ClassFactoryObj, *const u8, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ClassFactoryObj) -> u32,
    release: unsafe extern "win64" fn(*mut ClassFactoryObj) -> u32,
    create_instance: unsafe extern "win64" fn(
        *mut ClassFactoryObj,
        *mut c_void,
        *const u8,
        *mut *mut c_void,
    ) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut ClassFactoryObj, BOOL) -> HRESULT,
}

#[repr(C)]
struct ClassFactoryObj {
    vtbl: *const IClassFactoryVtbl,
    refs: AtomicU32,
    clsid: [u8; 16],
    ctx: u32,
}

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe extern "win64" fn cf_qi(
    this: *mut ClassFactoryObj,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(iid) = read_guid_bytes(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUNKNOWN_BYTES || iid == IID_ICLASSFACTORY_BYTES {
        (&*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        crate::com::warn_qi_failed_once("IClassFactory", &crate::com::Guid::from_bytes(iid));
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cf_add_ref(this: *mut ClassFactoryObj) -> u32 {
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cf_release(this: *mut ClassFactoryObj) -> u32 {
    let remaining = (&*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ClassFactoryObj,
    outer: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = &*this;
    let clsid = crate::com::Guid::from_bytes(obj.clsid);
    if builtin::known_class(clsid) {
        return builtin::factory_create(clsid, riid.cast(), outer, ppv);
    }
    if super::combase::ctx171::known_class(clsid) {
        return super::combase::ctx171::factory_create(clsid, riid.cast(), outer, ppv);
    }
    create_resolved(obj.clsid.as_ptr(), outer, obj.ctx, riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ClassFactoryObj, f_lock: BOOL) -> HRESULT {
    lock_server(f_lock)
}

pub(super) fn lock_server(f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

static CLASS_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: cf_qi,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

fn register_class_factory_vtable() {
    unsafe {
        crate::com::register_host_vtable(
            crate::com::IID_IClassFactory,
            (&CLASS_FACTORY_VTBL as *const IClassFactoryVtbl) as *const usize,
            5,
        );
    }
}

const CLSID_WIC_COLOR_TRANSFORM: crate::com::Guid =
    crate::com::guid("b4c57941-59e1-4c94-a12c-8477092f322a");

unsafe fn is_registered_com_class(clsid: &[u8; 16]) -> bool {
    if *clsid == CLSID_MMDEVICEENUMERATOR_BYTES
        || builtin::known_class(crate::com::Guid::from_bytes(*clsid))
        || super::combase::ctx171::known_class(crate::com::Guid::from_bytes(*clsid))
        || moniker::known_class(crate::com::Guid::from_bytes(*clsid))
        || linked::known_class(crate::com::Guid::from_bytes(*clsid))
        || *clsid == super::dinput8::CLSID_DIRECTINPUT8
        || *clsid == CLSID_INPROCFREEMARSHALER_BYTES
    {
        return true;
    }
    {
        let probe_iid = [0u8; 16];
        let mut tmp: *mut c_void = std::ptr::null_mut();
        if let Some(hr) = super::msctf::create_instance(
            clsid.as_ptr(),
            probe_iid.as_ptr(),
            std::ptr::null_mut(),
            &mut tmp,
        ) {
            if hr >= 0 && !tmp.is_null() {
                com_call_release(tmp);
            }
            return true;
        }
    }
    let clsid_g = crate::com::Guid::from_bytes(*clsid);
    if clsid_g == crate::com::CLSID_ShellItem
        || super::shell32::is_shell_link_class(&clsid_g)
        || super::windowscodecs::is_wic_clsid(&clsid_g)
        || super::xapofx1_5::is_xapofx_com_clsid(&clsid_g)
        || clsid_g == super::wintypes::CLSID_CorMetaDataDispenser
        || clsid_g == super::wintypes::CLSID_CorMetaDataDispenserRuntime
        || clsid_g == super::comctl32_v6::CLSID_ImageList
        || clsid_g == CLSID_WIC_COLOR_TRANSFORM
    {
        return true;
    }
    if let Ok(factories) = EXTRA_COM_FACTORIES.read().map(|f| f.clone()) {
        let probe_iid = [0u8; 16];
        for factory in factories.iter().rev() {
            let mut tmp: *mut c_void = std::ptr::null_mut();
            if let Some(hr) = factory(clsid.as_ptr(), probe_iid.as_ptr(), std::ptr::null_mut(), &mut tmp) {
                if hr >= 0 && !tmp.is_null() {
                    com_call_release(tmp);
                }
                return true;
            }
        }
    }
    false
}

unsafe fn native_class_factory(
    clsid: [u8; 16],
    iid: [u8; 16],
    ctx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if iid != IID_ICLASSFACTORY_BYTES && iid != IID_IUNKNOWN_BYTES {
        return E_NOINTERFACE;
    }
    register_class_factory_vtable();
    let factory = Box::into_raw(Box::new(ClassFactoryObj {
        vtbl: &CLASS_FACTORY_VTBL,
        refs: AtomicU32::new(1),
        clsid,
        ctx,
    }));
    out.write_unaligned(factory.cast());
    S_OK
}

pub unsafe extern "win64" fn CoGetClassObject(
    rclsid: *const u8,
    ctx: u32,
    _server_info: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let (Some(clsid), Some(iid)) = (read_guid_bytes(rclsid), read_guid_bytes(riid)) else {
        return E_INVALIDARG;
    };
    let class = match activation::resolve(ActivationSource::Unspecified, crate::com::Guid::from_bytes(clsid)) {
        Ok(class) => class,
        Err(hr) => return hr,
    };
    get_resolved_class_object(class.to_bytes(), ctx, _server_info.is_null(), iid, out)
}

unsafe fn get_resolved_class_object(
    clsid: [u8; 16],
    ctx: u32,
    local: bool,
    iid: [u8; 16],
    out: *mut *mut c_void,
) -> HRESULT {
    let rclsid = clsid.as_ptr();
    let riid = iid.as_ptr();
    let registered = match activation::registered_factory(&clsid, ctx, local) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if let Some(reg_punk) = registered {
        return com_call_qi(reg_punk.as_ptr(), riid, out);
    }
    // 2. Built-in Rust in-process COM classes.
    if is_registered_com_class(&clsid) {
        return native_class_factory(clsid, iid, ctx, out);
    }
    // 2b. Built-in in-process COM server DLLs exposing DllGetClassObject.
    if let Some(hr) = try_builtin_dll_get_class_object(rclsid, riid, out) {
        return hr;
    }
    // 3. Registered in-proc server DLL exporting DllGetClassObject.
    if let Some(hr) = try_inproc_dll_get_class_object(&clsid, ctx, riid, out) {
        return hr;
    }
    let clsid_g = crate::com::Guid::from_bytes(clsid);
    let iid_g = crate::com::Guid::from_bytes(iid);
    crate::com::warn_unknown_clsid_once("CoGetClassObject", Some(&clsid_g), Some(&iid_g));
    REGDB_E_CLASSNOTREG
}

pub unsafe extern "win64" fn CoTaskMemAlloc(n: usize) -> *mut c_void {
    super::combase::malloc::alloc(n)
}

pub unsafe extern "win64" fn CoTaskMemRealloc(p: *mut c_void, n: usize) -> *mut c_void {
    super::combase::malloc::realloc(p, n)
}

pub unsafe extern "win64" fn CoTaskMemFree(p: *mut c_void) {
    super::combase::malloc::free(p)
}

pub unsafe extern "win64" fn StringFromGUID2(g: *const u8, buf: *mut u16, cch: i32) -> i32 {
    if g.is_null() || buf.is_null() || cch <= 0 {
        return 0;
    }
    let s = guid_string(g);
    if (cch as usize) < s.len() + 1 {
        return 0;
    }
    crate::strings::write_wide_trunc(&s, buf, cch as usize);
    (s.len() + 1) as i32
}

pub unsafe extern "win64" fn StringFromCLSID(rclsid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    if lplpsz.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(lplpsz, std::ptr::null_mut());
    if rclsid.is_null() {
        return E_INVALIDARG;
    }
    let s = guid_string(rclsid);
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let mem = CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, mem as *mut u8, units.len() * 2);
    std::ptr::write_unaligned(lplpsz, mem);
    S_OK
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`StringFromIID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn StringFromIID(riid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    StringFromCLSID(riid, lplpsz)
}

// ---------------------------------------------------------------------------
// 14-slot Win64 COM `IStream` backed by `GlobalAlloc` / `GlobalReAlloc` / `GlobalFree`
// ---------------------------------------------------------------------------

#[repr(C)]
struct STATSTG {
    pwcs_name: LPWSTR,
    ty: u32,
    _pad0: u32,
    cb_size: u64,
    mtime: FILETIME,
    ctime: FILETIME,
    atime: FILETIME,
    grf_mode: u32,
    grf_locks_supported: u32,
    clsid: [u8; 16],
    grf_state_bits: u32,
    reserved: u32,
}
const _: () = assert!(std::mem::size_of::<STATSTG>() == 80);

#[repr(C)]
struct IStreamVtbl {
    query_interface: unsafe extern "win64" fn(*mut HGlobalStreamObj, *const u8, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut HGlobalStreamObj) -> u32,
    release: unsafe extern "win64" fn(*mut HGlobalStreamObj) -> u32,
    read: unsafe extern "win64" fn(*mut HGlobalStreamObj, *mut c_void, u32, *mut u32) -> HRESULT,
    write: unsafe extern "win64" fn(*mut HGlobalStreamObj, *const c_void, u32, *mut u32) -> HRESULT,
    seek: unsafe extern "win64" fn(*mut HGlobalStreamObj, i64, u32, *mut u64) -> HRESULT,
    set_size: unsafe extern "win64" fn(*mut HGlobalStreamObj, u64) -> HRESULT,
    copy_to: unsafe extern "win64" fn(*mut HGlobalStreamObj, *mut c_void, u64, *mut u64, *mut u64) -> HRESULT,
    commit: unsafe extern "win64" fn(*mut HGlobalStreamObj, u32) -> HRESULT,
    revert: unsafe extern "win64" fn(*mut HGlobalStreamObj) -> HRESULT,
    lock_region: unsafe extern "win64" fn(*mut HGlobalStreamObj, u64, u64, u32) -> HRESULT,
    unlock_region: unsafe extern "win64" fn(*mut HGlobalStreamObj, u64, u64, u32) -> HRESULT,
    stat: unsafe extern "win64" fn(*mut HGlobalStreamObj, *mut u8, u32) -> HRESULT,
    clone: unsafe extern "win64" fn(*mut HGlobalStreamObj, *mut *mut c_void) -> HRESULT,
}
const _: () = assert!(std::mem::size_of::<IStreamVtbl>() == 14 * std::mem::size_of::<usize>());

struct HGlobalBacking {
    hglobal: usize,
    size: usize,
    capacity: usize,
    delete_on_release: bool,
    ctime: u64,
    mtime: u64,
    atime: u64,
}

impl Drop for HGlobalBacking {
    fn drop(&mut self) {
        if self.delete_on_release && self.hglobal != 0 {
            unsafe {
                crate::kernel32::memory::GlobalFree(self.hglobal as *mut c_void);
            }
            self.hglobal = 0;
        }
    }
}

impl HGlobalBacking {
    unsafe fn resize(&mut self, new_size: usize) -> Result<(), HRESULT> {
        let old_size = self.size;
        if new_size == old_size && self.hglobal != 0 {
            self.mtime = now_filetime();
            return Ok(());
        }
        let alloc_bytes = new_size;
        let new_h = if self.hglobal == 0 {
            crate::kernel32::memory::GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, alloc_bytes)
        } else {
            crate::kernel32::memory::GlobalReAlloc(
                self.hglobal as *mut c_void,
                alloc_bytes,
                GMEM_MOVEABLE | GMEM_ZEROINIT,
            )
        };
        if new_h.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let new_cap = crate::kernel32::memory::GlobalSize(new_h).max(alloc_bytes);
        if new_size > old_size {
            let zero_end = new_size.min(self.capacity);
            if zero_end > old_size {
                let locked = crate::kernel32::memory::GlobalLock(new_h) as *mut u8;
                if !locked.is_null() {
                    std::ptr::write_bytes(locked.add(old_size), 0, zero_end - old_size);
                    crate::kernel32::memory::GlobalUnlock(new_h);
                }
            }
        }
        self.hglobal = new_h as usize;
        self.size = new_size;
        self.capacity = new_cap;
        self.mtime = now_filetime();
        Ok(())
    }
}

#[repr(C)]
struct HGlobalStreamObj {
    vtbl: *const IStreamVtbl,
    refs: AtomicU32,
    pos: AtomicU64,
    backing: Arc<Mutex<HGlobalBacking>>,
}

static LIVE_HGLOBAL_STREAMS: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub(super) fn is_hglobal_stream(obj: *mut c_void, table: *const usize) -> bool {
    table == std::ptr::addr_of!(ISTREAM_VTBL).cast()
        && LIVE_HGLOBAL_STREAMS.lock().unwrap().contains(&(obj as usize))
}

fn register_stream_vtable() {
    unsafe {
        crate::com::register_host_vtable(
            crate::com::IID_IStream,
            (&ISTREAM_VTBL as *const IStreamVtbl) as *const usize,
            14,
        );
    }
}

fn new_hglobal_stream_obj(backing: Arc<Mutex<HGlobalBacking>>, initial_pos: u64) -> *mut HGlobalStreamObj {
    register_stream_vtable();
    let ptr = Box::into_raw(Box::new(HGlobalStreamObj {
        vtbl: &ISTREAM_VTBL,
        refs: AtomicU32::new(1),
        pos: AtomicU64::new(initial_pos),
        backing,
    }));
    LIVE_HGLOBAL_STREAMS.lock().unwrap().insert(ptr as usize);
    ptr
}

unsafe extern "win64" fn stream_qi(
    this: *mut HGlobalStreamObj,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(iid) = read_guid_bytes(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUNKNOWN_BYTES || iid == IID_ISEQUENTIALSTREAM_BYTES || iid == IID_ISTREAM_BYTES {
        (&*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        crate::com::warn_qi_failed_once("IStream", &crate::com::Guid::from_bytes(iid));
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn stream_add_ref(this: *mut HGlobalStreamObj) -> u32 {
    (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn stream_release(this: *mut HGlobalStreamObj) -> u32 {
    let remaining = (&*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        LIVE_HGLOBAL_STREAMS.lock().unwrap().remove(&(this as usize));
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "win64" fn stream_read(
    this: *mut HGlobalStreamObj,
    pv: *mut c_void,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if pv.is_null() && cb > 0 {
        return STG_E_INVALIDPOINTER;
    }
    let obj = &*this;
    let mut backing = obj.backing.lock().unwrap();
    let pos = obj.pos.load(Ordering::Acquire);
    let pos_usize = usize::try_from(pos).unwrap_or(usize::MAX);
    let avail = backing.size.saturating_sub(pos_usize);
    let to_read = (cb as usize).min(avail);
    if to_read > 0 && backing.hglobal != 0 {
        let locked = crate::kernel32::memory::GlobalLock(backing.hglobal as *mut c_void) as *const u8;
        if locked.is_null() {
            return STG_E_READFAULT;
        }
        std::ptr::copy(locked.add(pos_usize), pv as *mut u8, to_read);
        crate::kernel32::memory::GlobalUnlock(backing.hglobal as *mut c_void);
    }
    obj.pos.store(pos.saturating_add(to_read as u64), Ordering::Release);
    backing.atime = now_filetime();
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, to_read as u32);
    }
    if to_read == cb as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn stream_write(
    this: *mut HGlobalStreamObj,
    pv: *const c_void,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if pv.is_null() && cb > 0 {
        return STG_E_INVALIDPOINTER;
    }
    let obj = &*this;
    let mut backing = obj.backing.lock().unwrap();
    let pos = obj.pos.load(Ordering::Acquire);
    let Some(end_u64) = pos.checked_add(cb as u64) else {
        return STG_E_MEDIUMFULL;
    };
    let Ok(pos_usize) = usize::try_from(pos) else {
        return STG_E_MEDIUMFULL;
    };
    let Ok(end_usize) = usize::try_from(end_u64) else {
        return STG_E_MEDIUMFULL;
    };
    if end_usize > backing.size {
        if let Err(hr) = backing.resize(end_usize) {
            return hr;
        }
    }
    if cb > 0 && backing.hglobal != 0 {
        let locked = crate::kernel32::memory::GlobalLock(backing.hglobal as *mut c_void) as *mut u8;
        if locked.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(pv as *const u8, locked.add(pos_usize), cb as usize);
        crate::kernel32::memory::GlobalUnlock(backing.hglobal as *mut c_void);
    }
    obj.pos.store(end_u64, Ordering::Release);
    backing.mtime = now_filetime();
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, cb);
    }
    S_OK
}

/// Based on Wine 11.23 `dlls/combase/hglobalstream.c` (`stream_Seek`, LGPL-2.1-or-later).
unsafe extern "win64" fn stream_seek(
    this: *mut HGlobalStreamObj,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_position: *mut u64,
) -> HRESULT {
    let obj = &*this;
    let cur = obj.pos.load(Ordering::Acquire);
    let base: i128 = match dw_origin {
        STREAM_SEEK_SET => 0,
        STREAM_SEEK_CUR => cur as i128,
        STREAM_SEEK_END => obj.backing.lock().unwrap().size as i128,
        _ => {
            if !plib_new_position.is_null() {
                std::ptr::write_unaligned(plib_new_position, cur);
            }
            return STG_E_SEEKERROR;
        }
    };
    let target = base + (dlib_move as i128);
    if target < 0 || target > i64::MAX as i128 {
        if !plib_new_position.is_null() {
            std::ptr::write_unaligned(plib_new_position, cur);
        }
        return STG_E_SEEKERROR;
    }
    let new_pos = target as u64;
    obj.pos.store(new_pos, Ordering::Release);
    if !plib_new_position.is_null() {
        std::ptr::write_unaligned(plib_new_position, new_pos);
    }
    S_OK
}

unsafe extern "win64" fn stream_set_size(this: *mut HGlobalStreamObj, lib_new_size: u64) -> HRESULT {
    let Ok(ns) = usize::try_from(lib_new_size) else {
        return STG_E_MEDIUMFULL;
    };
    let obj = &*this;
    let mut backing = obj.backing.lock().unwrap();
    match backing.resize(ns) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn stream_copy_to(
    this: *mut HGlobalStreamObj,
    pstm: *mut c_void,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    if pstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if cb == 0 {
        return S_OK;
    }
    let snapshot: Vec<u8> = {
        let obj = &*this;
        let backing = obj.backing.lock().unwrap();
        let pos = obj.pos.load(Ordering::Acquire);
        let pos_usize = usize::try_from(pos).unwrap_or(usize::MAX);
        let avail = backing.size.saturating_sub(pos_usize);
        let to_copy = (cb.min(avail as u64)) as usize;
        let mut buf = vec![0u8; to_copy];
        if to_copy > 0 && backing.hglobal != 0 {
            let locked = crate::kernel32::memory::GlobalLock(backing.hglobal as *mut c_void) as *const u8;
            if locked.is_null() {
                return STG_E_READFAULT;
            }
            std::ptr::copy_nonoverlapping(locked.add(pos_usize), buf.as_mut_ptr(), to_copy);
            crate::kernel32::memory::GlobalUnlock(backing.hglobal as *mut c_void);
        }
        obj.pos.store(pos.saturating_add(to_copy as u64), Ordering::Release);
        buf
    };

    let total_read = snapshot.len() as u64;
    let mut total_written: u64 = 0;
    let mut offset = 0usize;
    let mut final_hr = S_OK;
    while offset < snapshot.len() {
        let chunk = (snapshot.len() - offset).min(u32::MAX as usize) as u32;
        let mut written: u32 = 0;
        let hr = com_stream_write(
            pstm,
            snapshot.as_ptr().add(offset) as *const c_void,
            chunk,
            &mut written,
        );
        total_written = total_written.saturating_add(written as u64);
        offset += chunk as usize;
        if hr < 0 {
            final_hr = hr;
            break;
        }
        if written < chunk {
            break;
        }
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, total_read);
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, total_written);
    }
    final_hr
}

unsafe extern "win64" fn stream_commit(_this: *mut HGlobalStreamObj, _grf_commit_flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stream_revert(_this: *mut HGlobalStreamObj) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stream_lock_region(
    _this: *mut HGlobalStreamObj,
    _lib_offset: u64,
    _cb: u64,
    _dw_lock_type: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn stream_unlock_region(
    _this: *mut HGlobalStreamObj,
    _lib_offset: u64,
    _cb: u64,
    _dw_lock_type: u32,
) -> HRESULT {
    STG_E_INVALIDFUNCTION
}

unsafe extern "win64" fn stream_stat(
    this: *mut HGlobalStreamObj,
    pstatstg: *mut u8,
    grf_stat_flag: u32,
) -> HRESULT {
    if pstatstg.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    if grf_stat_flag != STATFLAG_DEFAULT && grf_stat_flag != STATFLAG_NONAME {
        return STG_E_INVALIDFLAG;
    }
    let obj = &*this;
    let backing = obj.backing.lock().unwrap();
    let st = STATSTG {
        pwcs_name: std::ptr::null_mut(),
        ty: STGTY_STREAM,
        _pad0: 0,
        cb_size: backing.size as u64,
        mtime: FILETIME::from_u64(backing.mtime),
        ctime: FILETIME::from_u64(backing.ctime),
        atime: FILETIME::from_u64(backing.atime),
        grf_mode: STGM_READWRITE,
        grf_locks_supported: 0,
        clsid: [0u8; 16],
        grf_state_bits: 0,
        reserved: 0,
    };
    std::ptr::write_unaligned(pstatstg as *mut STATSTG, st);
    S_OK
}

unsafe extern "win64" fn stream_clone(this: *mut HGlobalStreamObj, ppstm: *mut *mut c_void) -> HRESULT {
    if ppstm.is_null() {
        return STG_E_INVALIDPOINTER;
    }
    std::ptr::write_unaligned(ppstm, std::ptr::null_mut());
    let obj = &*this;
    let cloned = new_hglobal_stream_obj(Arc::clone(&obj.backing), obj.pos.load(Ordering::Acquire));
    std::ptr::write_unaligned(ppstm, cloned as *mut c_void);
    S_OK
}

static ISTREAM_VTBL: IStreamVtbl = IStreamVtbl {
    query_interface: stream_qi,
    add_ref: stream_add_ref,
    release: stream_release,
    read: stream_read,
    write: stream_write,
    seek: stream_seek,
    set_size: stream_set_size,
    copy_to: stream_copy_to,
    commit: stream_commit,
    revert: stream_revert,
    lock_region: stream_lock_region,
    unlock_region: stream_unlock_region,
    stat: stream_stat,
    clone: stream_clone,
};

pub unsafe extern "win64" fn CreateStreamOnHGlobal(
    hglobal: *mut c_void,
    delete_on_release: BOOL,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let (h, size, capacity) = if hglobal.is_null() {
        let alloc = crate::kernel32::memory::GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 0);
        if alloc.is_null() {
            return E_OUTOFMEMORY;
        }
        let cap = crate::kernel32::memory::GlobalSize(alloc);
        (alloc, 0usize, cap)
    } else {
        if !crate::kernel32::memory::is_global_handle(hglobal) {
            return E_INVALIDARG;
        }
        let sz = crate::kernel32::memory::GlobalSize(hglobal);
        (hglobal, sz, sz)
    };
    let now = now_filetime();
    let backing = Arc::new(Mutex::new(HGlobalBacking {
        hglobal: h as usize,
        size,
        capacity,
        delete_on_release: delete_on_release != 0,
        ctime: now,
        mtime: now,
        atime: now,
    }));
    let stm = new_hglobal_stream_obj(backing, 0);
    std::ptr::write_unaligned(out, stm as *mut c_void);
    S_OK
}

/// Copy exactly the bytes supplied by SHCreateMemStream. Reuse the stream's
/// normal write path so movable handles stay locked only during the copy,
/// and allocator padding never becomes part of the stream's logical size.
pub(super) unsafe fn memory_stream(bytes: &[u8]) -> *mut c_void {
    let Ok(size) = u32::try_from(bytes.len()) else {
        return std::ptr::null_mut();
    };
    let mut stream = std::ptr::null_mut();
    if CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stream) < 0 {
        return std::ptr::null_mut();
    }
    let obj = stream.cast::<HGlobalStreamObj>();
    if stream_write(obj, bytes.as_ptr().cast(), size, std::ptr::null_mut()) < 0 {
        stream_release(obj);
        return std::ptr::null_mut();
    }
    (*obj).pos.store(0, Ordering::Release);
    stream
}

pub unsafe extern "win64" fn GetHGlobalFromStream(
    pstm: *mut c_void,
    phglobal: *mut *mut c_void,
) -> HRESULT {
    if pstm.is_null() || phglobal.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(phglobal, std::ptr::null_mut());
    let is_ours = LIVE_HGLOBAL_STREAMS.lock().unwrap().contains(&(pstm as usize));
    if !is_ours {
        return E_INVALIDARG;
    }
    let obj = &*(pstm as *const HGlobalStreamObj);
    let h = obj.backing.lock().unwrap().hglobal as *mut c_void;
    std::ptr::write_unaligned(phglobal, h);
    S_OK
}

// ---------------------------------------------------------------------------
// `PropVariantClear`
// ---------------------------------------------------------------------------

/// Clears a `PROPVARIANT`, freeing BSTRs, releasing COM interfaces, freeing
/// `VT_VECTOR` buffers & inner elements, `SAFEARRAY`s, `CLIPDATA`, strings,
/// CLSIDs, and BLOBs.
pub unsafe extern "win64" fn PropVariantClear(pv: *mut u8) -> HRESULT {
    if pv.is_null() {
        return S_OK;
    }
    let vt = std::ptr::read_unaligned(pv as *const u16);

    const VT_EMPTY: u16 = 0;
    const VT_NULL: u16 = 1;
    const VT_I2: u16 = 2;
    const VT_I4: u16 = 3;
    const VT_R4: u16 = 4;
    const VT_R8: u16 = 5;
    const VT_CY: u16 = 6;
    const VT_DATE: u16 = 7;
    const VT_BSTR: u16 = 8;
    const VT_DISPATCH: u16 = 9;
    const VT_ERROR: u16 = 10;
    const VT_BOOL: u16 = 11;
    const VT_VARIANT: u16 = 12;
    const VT_UNKNOWN: u16 = 13;
    const VT_DECIMAL: u16 = 14;
    const VT_I1: u16 = 16;
    const VT_UI1: u16 = 17;
    const VT_UI2: u16 = 18;
    const VT_UI4: u16 = 19;
    const VT_I8: u16 = 20;
    const VT_UI8: u16 = 21;
    const VT_INT: u16 = 22;
    const VT_UINT: u16 = 23;
    const VT_LPSTR: u16 = 30;
    const VT_LPWSTR: u16 = 31;
    const VT_FILETIME: u16 = 64;
    const VT_BLOB: u16 = 65;
    const VT_STREAM: u16 = 66;
    const VT_STORAGE: u16 = 67;
    const VT_STREAMED_OBJECT: u16 = 68;
    const VT_STORED_OBJECT: u16 = 69;
    const VT_BLOB_OBJECT: u16 = 70;
    const VT_CF: u16 = 71;
    const VT_CLSID: u16 = 72;
    const VT_VERSIONED_STREAM: u16 = 73;
    const VT_BSTR_BLOB: u16 = 0x0FFF;
    const VT_VECTOR: u16 = 0x1000;
    const VT_ARRAY: u16 = 0x2000;
    const VT_BYREF: u16 = 0x4000;

    let mut hr = S_OK;

    if (vt & VT_BYREF) != 0 {
        // By-ref variants do not own their referenced target.
    } else if (vt & VT_VECTOR) != 0 {
        let base = vt & 0x0FFF;
        let c_elems = std::ptr::read_unaligned(pv.add(8) as *const u32) as usize;
        let p_elems = std::ptr::read_unaligned(pv.add(16) as *const *mut u8);
        if !p_elems.is_null() {
            match base {
                VT_BSTR => {
                    for i in 0..c_elems {
                        let bstr = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *mut u16);
                        if !bstr.is_null() {
                            super::oleaut32::SysFreeString(bstr);
                        }
                    }
                }
                VT_LPSTR | VT_LPWSTR => {
                    for i in 0..c_elems {
                        let s = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *mut c_void);
                        if !s.is_null() {
                            CoTaskMemFree(s);
                        }
                    }
                }
                VT_VARIANT => {
                    for i in 0..c_elems {
                        let elem_hr = PropVariantClear(p_elems.add(i * 24));
                        if elem_hr < 0 && hr == S_OK {
                            hr = elem_hr;
                        }
                    }
                }
                VT_CF | VT_BSTR_BLOB => {
                    // BSTRBLOB and CLIPDATA both own a task pointer at +8.
                    for i in 0..c_elems {
                        let clip_data = std::ptr::read_unaligned(p_elems.add(i * 16 + 8) as *const *mut c_void);
                        if !clip_data.is_null() {
                            CoTaskMemFree(clip_data);
                        }
                    }
                }
                VT_UNKNOWN | VT_DISPATCH => {
                    for i in 0..c_elems {
                        let obj = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *mut c_void);
                        if !obj.is_null() {
                            com_call_release(obj);
                        }
                    }
                }
                VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_R4 | VT_R8
                | VT_BOOL | VT_ERROR | VT_CY | VT_DATE | VT_DECIMAL | VT_FILETIME | VT_CLSID
                | VT_INT | VT_UINT => {}
                _ => {
                    hr = STG_E_INVALIDPARAMETER;
                }
            }
            CoTaskMemFree(p_elems as *mut c_void);
        }
    } else if (vt & VT_ARRAY) != 0 {
        let psa = std::ptr::read_unaligned(pv.add(8) as *const *mut u8);
        if !psa.is_null() {
            let sa_hr = super::oleaut32::SafeArrayDestroy(psa);
            if sa_hr < 0 {
                hr = sa_hr;
            }
        }
    } else {
        match vt {
            VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR
            | VT_BOOL | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
            | VT_UINT | VT_FILETIME => {}
            VT_BSTR => {
                let bstr = std::ptr::read_unaligned(pv.add(8) as *const *mut u16);
                if !bstr.is_null() {
                    super::oleaut32::SysFreeString(bstr);
                }
            }
            VT_DISPATCH | VT_UNKNOWN | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT => {
                let obj = std::ptr::read_unaligned(pv.add(8) as *const *mut c_void);
                if !obj.is_null() {
                    com_call_release(obj);
                }
            }
            VT_LPSTR | VT_LPWSTR | VT_CLSID => {
                let p = std::ptr::read_unaligned(pv.add(8) as *const *mut c_void);
                CoTaskMemFree(p);
            }
            // BLOB { ULONG cbSize @+8; BYTE *pBlobData @+16 }
            VT_BLOB | VT_BLOB_OBJECT | VT_BSTR_BLOB => {
                let p = std::ptr::read_unaligned(pv.add(16) as *const *mut c_void);
                CoTaskMemFree(p);
            }
            VT_CF => {
                let clip = std::ptr::read_unaligned(pv.add(8) as *const *mut u8);
                if !clip.is_null() {
                    let clip_data = std::ptr::read_unaligned(clip.add(8) as *const *mut c_void);
                    CoTaskMemFree(clip_data);
                    CoTaskMemFree(clip as *mut c_void);
                }
            }
            VT_VERSIONED_STREAM => {
                let vs = std::ptr::read_unaligned(pv.add(8) as *const *mut u8);
                if !vs.is_null() {
                    let pstm = std::ptr::read_unaligned(vs.add(16) as *const *mut c_void);
                    if !pstm.is_null() {
                        com_call_release(pstm);
                    }
                    CoTaskMemFree(vs as *mut c_void);
                }
            }
            _ => {
                hr = STG_E_INVALIDPARAMETER;
            }
        }
    }

    std::ptr::write_bytes(pv, 0, 24);
    hr
}

unsafe fn copy_cotask_bytes(src: *const u8, len: usize) -> Result<*mut u8, HRESULT> {
    if len != 0 && (src.is_null() || crate::kernel32::memory::inaccessible(src as usize, len, false).is_some()) {
        return Err(STG_E_INVALIDPARAMETER);
    }
    let dst = CoTaskMemAlloc(len) as *mut u8;
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if len > 0 {
        // A task allocator callback may have invalidated the source.
        if crate::kernel32::memory::inaccessible(src as usize, len, false).is_some() {
            CoTaskMemFree(dst.cast());
            return Err(STG_E_INVALIDPARAMETER);
        }
        std::ptr::copy_nonoverlapping(src, dst, len);
    }
    Ok(dst)
}

// Wine 12.0-rc2 include/{propidl,wtypes}.idl and dlls/ole32/stg_prop.c.
// BSTRBLOB stores raw bytes with no BSTR length prefix or trailing NUL.
// CLIPDATA includes the format DWORD in cbSize. Both Win64 layouts are
// 16 bytes and own a separate task allocation for every nonempty payload.
unsafe fn copy_binary_into(dst: *mut u8, src: *const u8, clip: bool) -> HRESULT {
    if crate::kernel32::memory::inaccessible(src as usize, 16, false).is_some() {
        return STG_E_INVALIDPARAMETER;
    }
    let cb_size = std::ptr::read_unaligned(src as *const u32);
    let ul_fmt = if clip { std::ptr::read_unaligned(src.add(4) as *const i32) } else { 0 };
    let src_data = std::ptr::read_unaligned(src.add(8) as *const *const u8);
    let data_len = if !clip || cb_size == 0 {
        cb_size as usize
    } else if cb_size < 4 {
        return STG_E_INVALIDPARAMETER;
    } else {
        (cb_size - 4) as usize
    };
    let dst_data = if data_len == 0 {
        std::ptr::null_mut()
    } else if src_data.is_null() {
        return STG_E_INVALIDPARAMETER;
    } else {
        match copy_cotask_bytes(src_data, data_len) {
            Ok(p) => p,
            Err(hr) => return hr,
        }
    };
    std::ptr::write_unaligned(dst as *mut u32, cb_size);
    std::ptr::write_unaligned(dst.add(4) as *mut i32, ul_fmt);
    std::ptr::write_unaligned(dst.add(8) as *mut *mut u8, dst_data);
    S_OK
}

unsafe fn propvariant_copy_depth(dst: *mut u8, src: *const u8, depth: u8) -> HRESULT {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    if dst as *const u8 == src {
        return S_OK;
    }
    if depth > 8 {
        std::ptr::write_bytes(dst, 0, 24);
        return E_INVALIDARG;
    }

    const VT_EMPTY: u16 = 0;
    const VT_NULL: u16 = 1;
    const VT_I2: u16 = 2;
    const VT_I4: u16 = 3;
    const VT_R4: u16 = 4;
    const VT_R8: u16 = 5;
    const VT_CY: u16 = 6;
    const VT_DATE: u16 = 7;
    const VT_BSTR: u16 = 8;
    const VT_DISPATCH: u16 = 9;
    const VT_ERROR: u16 = 10;
    const VT_BOOL: u16 = 11;
    const VT_VARIANT: u16 = 12;
    const VT_UNKNOWN: u16 = 13;
    const VT_DECIMAL: u16 = 14;
    const VT_I1: u16 = 16;
    const VT_UI1: u16 = 17;
    const VT_UI2: u16 = 18;
    const VT_UI4: u16 = 19;
    const VT_I8: u16 = 20;
    const VT_UI8: u16 = 21;
    const VT_INT: u16 = 22;
    const VT_UINT: u16 = 23;
    const VT_LPSTR: u16 = 30;
    const VT_LPWSTR: u16 = 31;
    const VT_FILETIME: u16 = 64;
    const VT_BLOB: u16 = 65;
    const VT_STREAM: u16 = 66;
    const VT_STORAGE: u16 = 67;
    const VT_STREAMED_OBJECT: u16 = 68;
    const VT_STORED_OBJECT: u16 = 69;
    const VT_BLOB_OBJECT: u16 = 70;
    const VT_CF: u16 = 71;
    const VT_CLSID: u16 = 72;
    const VT_VERSIONED_STREAM: u16 = 73;
    const VT_BSTR_BLOB: u16 = 0x0FFF;
    const VT_VECTOR: u16 = 0x1000;
    const VT_ARRAY: u16 = 0x2000;
    const VT_BYREF: u16 = 0x4000;

    let vt = std::ptr::read_unaligned(src as *const u16);
    let mut tmp = [0u8; 24];
    std::ptr::write_unaligned(tmp.as_mut_ptr() as *mut u16, vt);

    let hr = if (vt & VT_BYREF) != 0 {
        std::ptr::copy_nonoverlapping(src, tmp.as_mut_ptr(), 24);
        S_OK
    } else if (vt & VT_VECTOR) != 0 {
        let base = vt & 0x0FFF;
        let c_elems = std::ptr::read_unaligned(src.add(8) as *const u32) as usize;
        let p_elems = std::ptr::read_unaligned(src.add(16) as *const *const u8);
        std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut u32, c_elems as u32);
        if c_elems == 0 {
            std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, std::ptr::null_mut());
            S_OK
        } else if p_elems.is_null() {
            STG_E_INVALIDPARAMETER
        } else {
            match base {
                VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_R4 | VT_ERROR
                | VT_INT | VT_UINT | VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_DECIMAL
                | VT_FILETIME | VT_CLSID => {
                    let elem_sz: usize = match base {
                        VT_I1 | VT_UI1 => 1,
                        VT_I2 | VT_UI2 | VT_BOOL => 2,
                        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => 4,
                        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME => 8,
                        VT_DECIMAL | VT_CLSID => 16,
                        _ => unreachable!(),
                    };
                    match c_elems.checked_mul(elem_sz) {
                        None => E_OUTOFMEMORY,
                        Some(bytes) => match copy_cotask_bytes(p_elems, bytes) {
                            Ok(p) => {
                                std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, p);
                                S_OK
                            }
                            Err(e) => e,
                        },
                    }
                }
                VT_BSTR => match c_elems.checked_mul(8) {
                    None => E_OUTOFMEMORY,
                    Some(bytes) => {
                        let out_arr = CoTaskMemAlloc(bytes) as *mut u8;
                        if out_arr.is_null() {
                            E_OUTOFMEMORY
                        } else {
                            std::ptr::write_bytes(out_arr, 0, bytes);
                            let mut err_hr = S_OK;
                            for i in 0..c_elems {
                                let s = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *mut u16);
                                if !s.is_null() {
                                    let blen = super::oleaut32::SysStringByteLen(s);
                                    let dup = super::oleaut32::SysAllocStringByteLen(s as *const u8, blen);
                                    if dup.is_null() {
                                        err_hr = E_OUTOFMEMORY;
                                        break;
                                    }
                                    std::ptr::write_unaligned(out_arr.add(i * 8) as *mut *mut u16, dup);
                                }
                            }
                            if err_hr != S_OK {
                                for i in 0..c_elems {
                                    let b = std::ptr::read_unaligned(out_arr.add(i * 8) as *const *mut u16);
                                    if !b.is_null() {
                                        super::oleaut32::SysFreeString(b);
                                    }
                                }
                                CoTaskMemFree(out_arr as *mut c_void);
                            } else {
                                std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, out_arr);
                            }
                            err_hr
                        }
                    }
                },
                VT_LPSTR | VT_LPWSTR => match c_elems.checked_mul(8) {
                    None => E_OUTOFMEMORY,
                    Some(bytes) => {
                        let out_arr = CoTaskMemAlloc(bytes) as *mut u8;
                        if out_arr.is_null() {
                            E_OUTOFMEMORY
                        } else {
                            std::ptr::write_bytes(out_arr, 0, bytes);
                            let mut err_hr = S_OK;
                            for i in 0..c_elems {
                                let s = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *const u8);
                                if !s.is_null() {
                                    let need = if base == VT_LPSTR {
                                        crate::strings::strlen(s).saturating_add(1)
                                    } else {
                                        crate::strings::wcslen(s as *const u16)
                                            .saturating_add(1)
                                            .saturating_mul(2)
                                    };
                                    match copy_cotask_bytes(s, need) {
                                        Ok(dup) => {
                                            std::ptr::write_unaligned(out_arr.add(i * 8) as *mut *mut u8, dup);
                                        }
                                        Err(e) => {
                                            err_hr = e;
                                            break;
                                        }
                                    }
                                }
                            }
                            if err_hr != S_OK {
                                for i in 0..c_elems {
                                    let p = std::ptr::read_unaligned(out_arr.add(i * 8) as *const *mut c_void);
                                    if !p.is_null() {
                                        CoTaskMemFree(p);
                                    }
                                }
                                CoTaskMemFree(out_arr as *mut c_void);
                            } else {
                                std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, out_arr);
                            }
                            err_hr
                        }
                    }
                },
                VT_UNKNOWN | VT_DISPATCH => match c_elems.checked_mul(8) {
                    None => E_OUTOFMEMORY,
                    Some(bytes) => {
                        let out_arr = CoTaskMemAlloc(bytes) as *mut u8;
                        if out_arr.is_null() {
                            E_OUTOFMEMORY
                        } else {
                            for i in 0..c_elems {
                                let obj = std::ptr::read_unaligned(p_elems.add(i * 8) as *const *mut c_void);
                                if !obj.is_null() {
                                    com_call_add_ref(obj);
                                }
                                std::ptr::write_unaligned(out_arr.add(i * 8) as *mut *mut c_void, obj);
                            }
                            std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, out_arr);
                            S_OK
                        }
                    }
                },
                VT_VARIANT => match c_elems.checked_mul(24) {
                    None => E_OUTOFMEMORY,
                    Some(bytes) => {
                        let out_arr = CoTaskMemAlloc(bytes) as *mut u8;
                        if out_arr.is_null() {
                            E_OUTOFMEMORY
                        } else {
                            std::ptr::write_bytes(out_arr, 0, bytes);
                            let mut err_hr = S_OK;
                            let mut built = 0usize;
                            for i in 0..c_elems {
                                let hr_i = propvariant_copy_depth(
                                    out_arr.add(i * 24),
                                    p_elems.add(i * 24),
                                    depth + 1,
                                );
                                if hr_i != S_OK {
                                    err_hr = hr_i;
                                    break;
                                }
                                built += 1;
                            }
                            if err_hr != S_OK {
                                for i in 0..built {
                                    let _ = PropVariantClear(out_arr.add(i * 24));
                                }
                                CoTaskMemFree(out_arr as *mut c_void);
                            } else {
                                std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, out_arr);
                            }
                            err_hr
                        }
                    }
                },
                VT_CF | VT_BSTR_BLOB => match c_elems.checked_mul(16) {
                    None => E_OUTOFMEMORY,
                    Some(bytes) if crate::kernel32::memory::inaccessible(p_elems as usize, bytes, false).is_some() => STG_E_INVALIDPARAMETER,
                    Some(bytes) => {
                        let out_arr = CoTaskMemAlloc(bytes) as *mut u8;
                        if out_arr.is_null() {
                            E_OUTOFMEMORY
                        } else {
                            std::ptr::write_bytes(out_arr, 0, bytes);
                            let mut err_hr = S_OK;
                            let mut built = 0usize;
                            for i in 0..c_elems {
                                let hr_i = copy_binary_into(out_arr.add(i * 16), p_elems.add(i * 16), base == VT_CF);
                                if hr_i != S_OK {
                                    err_hr = hr_i;
                                    break;
                                }
                                built += 1;
                            }
                            if err_hr != S_OK {
                                for i in 0..built {
                                    let p = std::ptr::read_unaligned(out_arr.add(i * 16 + 8) as *const *mut c_void);
                                    if !p.is_null() {
                                        CoTaskMemFree(p);
                                    }
                                }
                                CoTaskMemFree(out_arr as *mut c_void);
                            } else {
                                std::ptr::write_unaligned(tmp.as_mut_ptr().add(16) as *mut *mut u8, out_arr);
                            }
                            err_hr
                        }
                    }
                },
                _ => STG_E_INVALIDPARAMETER,
            }
        }
    } else if (vt & VT_ARRAY) != 0 {
        let psa = std::ptr::read_unaligned(src.add(8) as *const *const u8);
        if psa.is_null() {
            std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, std::ptr::null_mut());
            S_OK
        } else {
            let mut dup: *mut u8 = std::ptr::null_mut();
            let hr = super::oleaut32::SafeArrayCopy(psa, &mut dup);
            if hr == S_OK {
                std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup);
            }
            hr
        }
    } else {
        match vt {
            VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR
            | VT_BOOL | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
            | VT_UINT | VT_FILETIME => {
                std::ptr::copy_nonoverlapping(src, tmp.as_mut_ptr(), 24);
                S_OK
            }
            VT_BSTR => {
                let s = std::ptr::read_unaligned(src.add(8) as *const *mut u16);
                if s.is_null() {
                    S_OK
                } else {
                    let blen = super::oleaut32::SysStringByteLen(s);
                    let dup = super::oleaut32::SysAllocStringByteLen(s as *const u8, blen);
                    if dup.is_null() {
                        E_OUTOFMEMORY
                    } else {
                        std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u16, dup);
                        S_OK
                    }
                }
            }
            VT_DISPATCH | VT_UNKNOWN | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT => {
                let obj = std::ptr::read_unaligned(src.add(8) as *const *mut c_void);
                if !obj.is_null() {
                    com_call_add_ref(obj);
                }
                std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut c_void, obj);
                S_OK
            }
            VT_LPSTR => {
                let s = std::ptr::read_unaligned(src.add(8) as *const *const u8);
                if s.is_null() {
                    S_OK
                } else {
                    let need = crate::strings::strlen(s).saturating_add(1);
                    match copy_cotask_bytes(s, need) {
                        Ok(dup) => {
                            std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup);
                            S_OK
                        }
                        Err(e) => e,
                    }
                }
            }
            VT_LPWSTR => {
                let s = std::ptr::read_unaligned(src.add(8) as *const *const u16);
                if s.is_null() {
                    S_OK
                } else {
                    let need = crate::strings::wcslen(s).saturating_add(1).saturating_mul(2);
                    match copy_cotask_bytes(s as *const u8, need) {
                        Ok(dup) => {
                            std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup);
                            S_OK
                        }
                        Err(e) => e,
                    }
                }
            }
            VT_CLSID => {
                let p = std::ptr::read_unaligned(src.add(8) as *const *const u8);
                if p.is_null() {
                    S_OK
                } else {
                    match copy_cotask_bytes(p, 16) {
                        Ok(dup) => {
                            std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup);
                            S_OK
                        }
                        Err(e) => e,
                    }
                }
            }
            VT_BLOB | VT_BLOB_OBJECT | VT_BSTR_BLOB => {
                copy_binary_into(tmp.as_mut_ptr().add(8), src.add(8), false)
            }
            VT_CF => {
                let clip = std::ptr::read_unaligned(src.add(8) as *const *const u8);
                if clip.is_null() {
                    S_OK
                } else {
                    let dup_clip = CoTaskMemAlloc(16) as *mut u8;
                    if dup_clip.is_null() {
                        E_OUTOFMEMORY
                    } else {
                        std::ptr::write_bytes(dup_clip, 0, 16);
                        let hr = copy_binary_into(dup_clip, clip, true);
                        if hr != S_OK {
                            CoTaskMemFree(dup_clip as *mut c_void);
                            hr
                        } else {
                            std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup_clip);
                            S_OK
                        }
                    }
                }
            }
            VT_VERSIONED_STREAM => {
                let vs = std::ptr::read_unaligned(src.add(8) as *const *const u8);
                if vs.is_null() {
                    S_OK
                } else {
                    let dup_vs = CoTaskMemAlloc(24) as *mut u8;
                    if dup_vs.is_null() {
                        E_OUTOFMEMORY
                    } else {
                        std::ptr::copy_nonoverlapping(vs, dup_vs, 24);
                        let pstm = std::ptr::read_unaligned(vs.add(16) as *const *mut c_void);
                        if !pstm.is_null() {
                            com_call_add_ref(pstm);
                        }
                        std::ptr::write_unaligned(tmp.as_mut_ptr().add(8) as *mut *mut u8, dup_vs);
                        S_OK
                    }
                }
            }
            _ => STG_E_INVALIDPARAMETER,
        }
    };

    if hr == S_OK {
        std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, 24);
    } else {
        std::ptr::write_bytes(dst, 0, 24);
    }
    hr
}

/// Deep-copies a `PROPVARIANT` into an uninitialized destination `PROPVARIANT`.
pub unsafe extern "win64" fn PropVariantCopy(pvar_dest: *mut u8, pvar_src: *const u8) -> HRESULT {
    propvariant_copy_depth(pvar_dest, pvar_src, 0)
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`FreePropVariantArray`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn FreePropVariantArray(c_variants: u32, rgvars: *mut u8) -> HRESULT {
    if rgvars.is_null() {
        return E_INVALIDARG;
    }
    let mut first_err = S_OK;
    for i in 0..c_variants as usize {
        let hr = PropVariantClear(rgvars.add(i * 24));
        if hr < 0 && first_err == S_OK {
            first_err = hr;
        }
    }
    first_err
}

// ---------------------------------------------------------------------------
// Per-HWND `IDropTarget` registration (`RegisterDragDrop` / `RevokeDragDrop`)
// ---------------------------------------------------------------------------

static DRAG_DROP_TARGETS: LazyLock<Mutex<HashMap<usize, Arc<crate::com::ComPtr>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn drag_target(hwnd: HWND) -> Option<Arc<crate::com::ComPtr>> {
    DRAG_DROP_TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(hwnd as usize))
        .cloned()
}

pub unsafe extern "win64" fn RegisterDragDrop(hwnd: HWND, p_drop_target: *mut c_void) -> HRESULT {
    if hwnd.is_null() {
        return DRAGDROP_E_INVALIDHWND;
    }
    if p_drop_target.is_null() {
        return E_INVALIDARG;
    }
    if drag_target(hwnd).is_some() {
        return DRAGDROP_E_ALREADYREGISTERED;
    }
    // Retain before publication and recheck after the guest AddRef callback.
    // The last owner can call Release only after dropping the map lock.
    let Some(retained) = crate::com::ComPtr::retain(p_drop_target) else {
        return E_INVALIDARG;
    };
    let mut map = DRAG_DROP_TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    let std::collections::hash_map::Entry::Vacant(entry) = map.entry(hwnd as usize) else {
        return DRAGDROP_E_ALREADYREGISTERED;
    };
    entry.insert(Arc::new(retained));
    S_OK
}

pub unsafe extern "win64" fn RevokeDragDrop(hwnd: HWND) -> HRESULT {
    if hwnd.is_null() {
        return DRAGDROP_E_INVALIDHWND;
    }
    let removed = DRAG_DROP_TARGETS.lock().unwrap_or_else(|e| e.into_inner()).remove(&(hwnd as usize));
    match removed {
        Some(target) => {
            drop(target);
            S_OK
        }
        None => DRAGDROP_E_NOTREGISTERED,
    }
}

// ---------------------------------------------------------------------------
// `ReleaseStgMedium`
// ---------------------------------------------------------------------------

unsafe fn release_medium_reference(object: *mut c_void) {
    if let Ok(release) = super::combase::interface::method(object, 2) {
        crate::call_guest8(release, object as u64, 0, 0, 0, 0, 0, 0, 0);
    } else {
        log::warn!("ReleaseStgMedium rejected an unreadable IUnknown::Release slot");
    }
}

// Wine 12.0-rc2 dlls/ole32/ole2.c, ReleaseStgMedium. Stream and
// storage pointers have an independent reference even with pUnkForRelease.
// Other media stay with the release owner. A filename buffer is always a
// task allocation, independently of responsibility for deleting the file.
pub unsafe extern "win64" fn ReleaseStgMedium(pmedium: *mut c_void) {
    if pmedium.is_null() || crate::kernel32::memory::inaccessible(pmedium as usize, 24, true).is_some() {
        return;
    }
    let m = pmedium.cast::<u8>();
    let tymed = m.cast::<u32>().read_unaligned();
    let data = m.add(8).cast::<*mut c_void>().read_unaligned();
    let punk = m.add(16).cast::<*mut c_void>().read_unaligned();

    // A Release callback can reenter or destroy the containing object.
    m.cast::<u32>().write_unaligned(TYMED_NULL);
    m.add(8).cast::<usize>().write_unaligned(0);
    m.add(16).cast::<usize>().write_unaligned(0);

    if !data.is_null() {
        match tymed {
            TYMED_HGLOBAL if punk.is_null() => {
                crate::kernel32::memory::GlobalFree(data);
            }
            TYMED_FILE => {
                if punk.is_null() {
                    if let Ok(filename) = registry::checked_filename(data.cast()) {
                        let name = String::from_utf16_lossy(&filename[..filename.len() - 1]);
                        if !crate::path::is_unc_path(&name) {
                            // Use the same mounted-filesystem protections as DeleteFileW.
                            crate::kernel32::file::DeleteFileW(filename.as_ptr());
                        }
                    }
                }
                if super::combase::malloc::owns(data) {
                    CoTaskMemFree(data);
                }
            }
            TYMED_ISTREAM | TYMED_ISTORAGE => {
                release_medium_reference(data);
            }
            TYMED_GDI if punk.is_null() => {
                super::gdi32::DeleteObject(data as usize);
            }
            TYMED_ENHMF if punk.is_null() => {
                super::gdi32::DeleteEnhMetaFile(data as usize);
            }
            TYMED_MFPICT if punk.is_null() => {
                if let Err(error) = marshal::free_metafile_pict(data as usize) {
                    log::warn!("ReleaseStgMedium rejected invalid TYMED_MFPICT ({error:#x})");
                }
            }
            _ => {}
        }
    }
    if !punk.is_null() {
        release_medium_reference(punk);
    }
}

// ---------------------------------------------------------------------------
// WinRT runtime activation (`Ro*`, `Windows*String*`) & real Foundation classes
// ---------------------------------------------------------------------------

const TYPE_E_TYPEMISMATCH: HRESULT = 0x8002_8CA0u32 as i32;

const TRUST_LEVEL_BASE: i32 = 0;

static WINRT_FACTORIES: LazyLock<Mutex<HashMap<String, Arc<crate::com::ComPtr>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register an in-process WinRT activation factory for `class_name` (checked by
/// [`RoGetActivationFactory`] and [`RoActivateInstance`]).
#[allow(dead_code)]
pub fn register_winrt_activation_factory(class_name: impl Into<String>, factory: crate::com::ComPtr) {
    let old = WINRT_FACTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(class_name.into(), Arc::new(factory));
    // Drop any previous factory strictly outside the lock.
    drop(old);
}

#[allow(dead_code)]
pub fn unregister_winrt_activation_factory(class_name: &str) {
    let old = WINRT_FACTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(class_name);
    drop(old);
}

use super::combase::{hstring_to_rust, rust_to_hstring};

pub(super) unsafe fn write_iids(iid_count: *mut u32, iids: *mut *mut crate::com::Guid, list: &[crate::com::Guid]) -> HRESULT {
    if iid_count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(iid_count, 0);
    std::ptr::write_unaligned(iids, std::ptr::null_mut());
    if list.is_empty() {
        return S_OK;
    }
    let byte_len = list.len() * std::mem::size_of::<crate::com::Guid>();
    let mem = CoTaskMemAlloc(byte_len) as *mut crate::com::Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(iid_count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

// --- Windows.Foundation.PropertyValue (`IPropertyValue` + `IPropertyValueStatics`) ---

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinRtPropertyType {
    Empty = 0,
    UInt8 = 1,
    Int16 = 2,
    UInt16 = 3,
    Int32 = 4,
    UInt32 = 5,
    Int64 = 6,
    UInt64 = 7,
    Single = 8,
    Double = 9,
    Char16 = 10,
    Boolean = 11,
    String = 12,
    Inspectable = 13,
    DateTime = 14,
    TimeSpan = 15,
    Guid = 16,
    Point = 17,
    Size = 18,
    Rect = 19,
    UInt8Array = 1025,
    Int16Array = 1026,
    UInt16Array = 1027,
    Int32Array = 1028,
    UInt32Array = 1029,
    Int64Array = 1030,
    UInt64Array = 1031,
    SingleArray = 1032,
    DoubleArray = 1033,
    Char16Array = 1034,
    BooleanArray = 1035,
    StringArray = 1036,
    InspectableArray = 1037,
    DateTimeArray = 1038,
    TimeSpanArray = 1039,
    GuidArray = 1040,
    PointArray = 1041,
    SizeArray = 1042,
    RectArray = 1043,
}

pub(super) enum PropValData {
    Empty,
    UInt8(u8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Single(f32),
    Double(f64),
    Char16(u16),
    Boolean(bool),
    String(String),
    #[allow(dead_code)]
    Inspectable(Option<crate::com::ComPtr>),
    DateTime(i64),
    TimeSpan(i64),
    Guid(crate::com::Guid),
    Point([f32; 2]),
    Size([f32; 2]),
    Rect([f32; 4]),
    UInt8Array(Vec<u8>),
    Int16Array(Vec<i16>),
    UInt16Array(Vec<u16>),
    Int32Array(Vec<i32>),
    UInt32Array(Vec<u32>),
    Int64Array(Vec<i64>),
    UInt64Array(Vec<u64>),
    SingleArray(Vec<f32>),
    DoubleArray(Vec<f64>),
    Char16Array(Vec<u16>),
    BooleanArray(Vec<u8>),
    StringArray(Vec<String>),
    InspectableArray(Vec<Option<crate::com::ComPtr>>),
    GuidArray(Vec<crate::com::Guid>),
    DateTimeArray(Vec<i64>),
    TimeSpanArray(Vec<i64>),
    PointArray(Vec<[f32; 2]>),
    SizeArray(Vec<[f32; 2]>),
    RectArray(Vec<[f32; 4]>),
}

impl PropValData {
    fn prop_type(&self) -> WinRtPropertyType {
        match self {
            Self::Empty => WinRtPropertyType::Empty,
            Self::UInt8(_) => WinRtPropertyType::UInt8,
            Self::Int16(_) => WinRtPropertyType::Int16,
            Self::UInt16(_) => WinRtPropertyType::UInt16,
            Self::Int32(_) => WinRtPropertyType::Int32,
            Self::UInt32(_) => WinRtPropertyType::UInt32,
            Self::Int64(_) => WinRtPropertyType::Int64,
            Self::UInt64(_) => WinRtPropertyType::UInt64,
            Self::Single(_) => WinRtPropertyType::Single,
            Self::Double(_) => WinRtPropertyType::Double,
            Self::Char16(_) => WinRtPropertyType::Char16,
            Self::Boolean(_) => WinRtPropertyType::Boolean,
            Self::String(_) => WinRtPropertyType::String,
            Self::Inspectable(_) => WinRtPropertyType::Inspectable,
            Self::DateTime(_) => WinRtPropertyType::DateTime,
            Self::TimeSpan(_) => WinRtPropertyType::TimeSpan,
            Self::Guid(_) => WinRtPropertyType::Guid,
            Self::Point(_) => WinRtPropertyType::Point,
            Self::Size(_) => WinRtPropertyType::Size,
            Self::Rect(_) => WinRtPropertyType::Rect,
            Self::UInt8Array(_) => WinRtPropertyType::UInt8Array,
            Self::Int16Array(_) => WinRtPropertyType::Int16Array,
            Self::UInt16Array(_) => WinRtPropertyType::UInt16Array,
            Self::Int32Array(_) => WinRtPropertyType::Int32Array,
            Self::UInt32Array(_) => WinRtPropertyType::UInt32Array,
            Self::Int64Array(_) => WinRtPropertyType::Int64Array,
            Self::UInt64Array(_) => WinRtPropertyType::UInt64Array,
            Self::SingleArray(_) => WinRtPropertyType::SingleArray,
            Self::DoubleArray(_) => WinRtPropertyType::DoubleArray,
            Self::Char16Array(_) => WinRtPropertyType::Char16Array,
            Self::BooleanArray(_) => WinRtPropertyType::BooleanArray,
            Self::StringArray(_) => WinRtPropertyType::StringArray,
            Self::InspectableArray(_) => WinRtPropertyType::InspectableArray,
            Self::GuidArray(_) => WinRtPropertyType::GuidArray,
            Self::DateTimeArray(_) => WinRtPropertyType::DateTimeArray,
            Self::TimeSpanArray(_) => WinRtPropertyType::TimeSpanArray,
            Self::PointArray(_) => WinRtPropertyType::PointArray,
            Self::SizeArray(_) => WinRtPropertyType::SizeArray,
            Self::RectArray(_) => WinRtPropertyType::RectArray,
        }
    }

    fn is_numeric_scalar(&self) -> bool {
        matches!(
            self,
            Self::UInt8(_)
                | Self::Int16(_)
                | Self::UInt16(_)
                | Self::Int32(_)
                | Self::UInt32(_)
                | Self::Int64(_)
                | Self::UInt64(_)
                | Self::Single(_)
                | Self::Double(_)
        )
    }
}

type PropValObj = crate::com::ComObj<PropValData>;

unsafe extern "win64" fn pv_qi(
    this: *mut PropValObj,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    crate::com::qi_helper(
        this,
        riid,
        ppv,
        &[crate::com::IID_IInspectable, crate::com::IID_IPropertyValue],
    )
}

unsafe extern "win64" fn pv_get_iids(
    _this: *mut PropValObj,
    iid_count: *mut u32,
    iids: *mut *mut crate::com::Guid,
) -> HRESULT {
    write_iids(iid_count, iids, &[crate::com::IID_IPropertyValue])
}

unsafe extern "win64" fn pv_get_runtime_class_name(
    _this: *mut PropValObj,
    class_name: *mut usize,
) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring("Windows.Foundation.PropertyValue") {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn pv_get_trust_level(_this: *mut PropValObj, trust: *mut i32) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, TRUST_LEVEL_BASE);
    S_OK
}

unsafe extern "win64" fn pv_get_type(this: *mut PropValObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, crate::com::ComObj::inner(this).prop_type() as i32);
    S_OK
}

unsafe extern "win64" fn pv_get_is_numeric(this: *mut PropValObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, crate::com::ComObj::inner(this).is_numeric_scalar() as u8);
    S_OK
}

unsafe extern "win64" fn pv_get_u8(this: *mut PropValObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::UInt8(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_i16(this: *mut PropValObj, out: *mut i16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Int16(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_u16(this: *mut PropValObj, out: *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::UInt16(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_i32(this: *mut PropValObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Int32(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_u32(this: *mut PropValObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::UInt32(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_i64(this: *mut PropValObj, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Int64(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_u64(this: *mut PropValObj, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::UInt64(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_single(this: *mut PropValObj, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Single(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_double(this: *mut PropValObj, out: *mut f64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Double(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_char16(this: *mut PropValObj, out: *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Char16(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_boolean(this: *mut PropValObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Boolean(v) => {
            std::ptr::write_unaligned(out, *v as u8);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_string(this: *mut PropValObj, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    match crate::com::ComObj::inner(this) {
        PropValData::String(s) => match rust_to_hstring(s) {
            Ok(h) => {
                std::ptr::write_unaligned(out, h);
                S_OK
            }
            Err(hr) => hr,
        },
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_guid(this: *mut PropValObj, out: *mut crate::com::Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Guid(g) => {
            std::ptr::write_unaligned(out, *g);
            S_OK
        }
        _ => TYPE_E_TYPEMISMATCH,
    }
}

unsafe extern "win64" fn pv_get_date_time(this: *mut PropValObj, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::DateTime(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(out, 0);
            TYPE_E_TYPEMISMATCH
        }
    }
}

unsafe extern "win64" fn pv_get_time_span(this: *mut PropValObj, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::TimeSpan(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(out, 0);
            TYPE_E_TYPEMISMATCH
        }
    }
}

unsafe extern "win64" fn pv_get_point(this: *mut PropValObj, out: *mut [f32; 2]) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Point(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(out, [0.0; 2]);
            TYPE_E_TYPEMISMATCH
        }
    }
}

unsafe extern "win64" fn pv_get_size(this: *mut PropValObj, out: *mut [f32; 2]) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Size(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(out, [0.0; 2]);
            TYPE_E_TYPEMISMATCH
        }
    }
}

unsafe extern "win64" fn pv_get_rect(this: *mut PropValObj, out: *mut [f32; 4]) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match crate::com::ComObj::inner(this) {
        PropValData::Rect(v) => {
            std::ptr::write_unaligned(out, *v);
            S_OK
        }
        _ => {
            std::ptr::write_unaligned(out, [0.0; 4]);
            TYPE_E_TYPEMISMATCH
        }
    }
}

unsafe fn pv_write_pod_array<T: Copy>(
    items: &[T],
    out_len: *mut u32,
    out_ptr: *mut *mut c_void,
) -> HRESULT {
    if items.is_empty() {
        std::ptr::write_unaligned(out_len, 0);
        std::ptr::write_unaligned(out_ptr, std::ptr::null_mut());
        return S_OK;
    }
    let Some(byte_len) = items.len().checked_mul(std::mem::size_of::<T>()) else {
        return E_OUTOFMEMORY;
    };
    let mem = CoTaskMemAlloc(byte_len) as *mut T;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, item) in items.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *item);
    }
    std::ptr::write_unaligned(out_len, items.len() as u32);
    std::ptr::write_unaligned(out_ptr, mem as *mut c_void);
    S_OK
}

macro_rules! define_pv_pod_array_getter {
    ($fn_name:ident, $variant:ident) => {
        unsafe extern "win64" fn $fn_name(
            this: *mut PropValObj,
            out_len: *mut u32,
            out_ptr: *mut *mut c_void,
        ) -> HRESULT {
            if !out_len.is_null() {
                std::ptr::write_unaligned(out_len, 0);
            }
            if !out_ptr.is_null() {
                std::ptr::write_unaligned(out_ptr, std::ptr::null_mut());
            }
            if out_len.is_null() || out_ptr.is_null() {
                return E_POINTER;
            }
            match crate::com::ComObj::inner(this) {
                PropValData::$variant(items) => pv_write_pod_array(items, out_len, out_ptr),
                _ => TYPE_E_TYPEMISMATCH,
            }
        }
    };
}

define_pv_pod_array_getter!(pv_get_u8_array, UInt8Array);
define_pv_pod_array_getter!(pv_get_i16_array, Int16Array);
define_pv_pod_array_getter!(pv_get_u16_array, UInt16Array);
define_pv_pod_array_getter!(pv_get_i32_array, Int32Array);
define_pv_pod_array_getter!(pv_get_u32_array, UInt32Array);
define_pv_pod_array_getter!(pv_get_i64_array, Int64Array);
define_pv_pod_array_getter!(pv_get_u64_array, UInt64Array);
define_pv_pod_array_getter!(pv_get_single_array, SingleArray);
define_pv_pod_array_getter!(pv_get_double_array, DoubleArray);
define_pv_pod_array_getter!(pv_get_char16_array, Char16Array);
define_pv_pod_array_getter!(pv_get_boolean_array, BooleanArray);
define_pv_pod_array_getter!(pv_get_guid_array, GuidArray);
define_pv_pod_array_getter!(pv_get_date_time_array, DateTimeArray);
define_pv_pod_array_getter!(pv_get_time_span_array, TimeSpanArray);
define_pv_pod_array_getter!(pv_get_point_array, PointArray);
define_pv_pod_array_getter!(pv_get_size_array, SizeArray);
define_pv_pod_array_getter!(pv_get_rect_array, RectArray);

unsafe extern "win64" fn pv_get_string_array(
    this: *mut PropValObj,
    out_len: *mut u32,
    out_ptr: *mut *mut c_void,
) -> HRESULT {
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, 0);
    }
    if !out_ptr.is_null() {
        std::ptr::write_unaligned(out_ptr, std::ptr::null_mut());
    }
    if out_len.is_null() || out_ptr.is_null() {
        return E_POINTER;
    }
    let PropValData::StringArray(items) = crate::com::ComObj::inner(this) else {
        return TYPE_E_TYPEMISMATCH;
    };
    if items.is_empty() {
        return S_OK;
    }
    let Some(byte_len) = items.len().checked_mul(std::mem::size_of::<usize>()) else {
        return E_OUTOFMEMORY;
    };
    let mem = CoTaskMemAlloc(byte_len) as *mut usize;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut created = 0usize;
    for s in items {
        match rust_to_hstring(s) {
            Ok(h) => {
                std::ptr::write_unaligned(mem.add(created), h);
                created += 1;
            }
            Err(hr) => {
                for j in 0..created {
                    let h = std::ptr::read_unaligned(mem.add(j));
                    WindowsDeleteString(h);
                }
                CoTaskMemFree(mem as *mut c_void);
                return hr;
            }
        }
    }
    std::ptr::write_unaligned(out_len, items.len() as u32);
    std::ptr::write_unaligned(out_ptr, mem as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pv_get_inspectable_array(
    this: *mut PropValObj,
    out_len: *mut u32,
    out_ptr: *mut *mut c_void,
) -> HRESULT {
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, 0);
    }
    if !out_ptr.is_null() {
        std::ptr::write_unaligned(out_ptr, std::ptr::null_mut());
    }
    if out_len.is_null() || out_ptr.is_null() {
        return E_POINTER;
    }
    let PropValData::InspectableArray(items) = crate::com::ComObj::inner(this) else {
        return TYPE_E_TYPEMISMATCH;
    };
    if items.is_empty() {
        return S_OK;
    }
    let Some(byte_len) = items.len().checked_mul(std::mem::size_of::<*mut c_void>()) else {
        return E_OUTOFMEMORY;
    };
    let mem = CoTaskMemAlloc(byte_len) as *mut *mut c_void;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, item) in items.iter().enumerate() {
        let ptr = match item {
            Some(cp) => {
                crate::com::com_call_add_ref(cp.as_ptr());
                cp.as_ptr()
            }
            None => std::ptr::null_mut(),
        };
        std::ptr::write_unaligned(mem.add(i), ptr);
    }
    std::ptr::write_unaligned(out_len, items.len() as u32);
    std::ptr::write_unaligned(out_ptr, mem as *mut c_void);
    S_OK
}

fn pv_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 45]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                pv_qi as *const () as usize,
                crate::com::com_add_ref::<PropValData> as *const () as usize,
                crate::com::com_release::<PropValData> as *const () as usize,
                pv_get_iids as *const () as usize,
                pv_get_runtime_class_name as *const () as usize,
                pv_get_trust_level as *const () as usize,
                pv_get_type as *const () as usize,
                pv_get_is_numeric as *const () as usize,
                pv_get_u8 as *const () as usize,
                pv_get_i16 as *const () as usize,
                pv_get_u16 as *const () as usize,
                pv_get_i32 as *const () as usize,
                pv_get_u32 as *const () as usize,
                pv_get_i64 as *const () as usize,
                pv_get_u64 as *const () as usize,
                pv_get_single as *const () as usize,
                pv_get_double as *const () as usize,
                pv_get_char16 as *const () as usize,
                pv_get_boolean as *const () as usize,
                pv_get_string as *const () as usize,
                pv_get_guid as *const () as usize,
                pv_get_date_time as *const () as usize,
                pv_get_time_span as *const () as usize,
                pv_get_point as *const () as usize,
                pv_get_size as *const () as usize,
                pv_get_rect as *const () as usize,
                pv_get_u8_array as *const () as usize,
                pv_get_i16_array as *const () as usize,
                pv_get_u16_array as *const () as usize,
                pv_get_i32_array as *const () as usize,
                pv_get_u32_array as *const () as usize,
                pv_get_i64_array as *const () as usize,
                pv_get_u64_array as *const () as usize,
                pv_get_single_array as *const () as usize,
                pv_get_double_array as *const () as usize,
                pv_get_char16_array as *const () as usize,
                pv_get_boolean_array as *const () as usize,
                pv_get_string_array as *const () as usize,
                pv_get_inspectable_array as *const () as usize,
                pv_get_guid_array as *const () as usize,
                pv_get_date_time_array as *const () as usize,
                pv_get_time_span_array as *const () as usize,
                pv_get_point_array as *const () as usize,
                pv_get_size_array as *const () as usize,
                pv_get_rect_array as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IPropertyValue, ptr, 45) };
    ptr
}

pub(super) fn new_prop_val(data: PropValData) -> *mut c_void {
    crate::com::ComObj::new(pv_vtbl(), data) as *mut c_void
}

/// Dual-interface static factory for `Windows.Foundation.PropertyValue`:
/// offset 0 = `IActivationFactory`, offset 8 = `IPropertyValueStatics`.
#[repr(C)]
struct PropValFactoryObj {
    act_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

unsafe fn pvf_from_statics(iface: *mut c_void) -> *mut PropValFactoryObj {
    (iface as *mut u8).sub(std::mem::size_of::<*const usize>()) as *mut PropValFactoryObj
}

unsafe extern "win64" fn pvf_act_qi(
    this: *mut PropValFactoryObj,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    let Some(iid) = crate::com::read_guid(riid) else {
        return E_POINTER;
    };
    if iid == crate::com::IID_IUnknown
        || iid == crate::com::IID_IInspectable
        || iid == crate::com::IID_IActivationFactory
    {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == crate::com::IID_IPropertyValueStatics {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        let sec = std::ptr::addr_of!((*this).statics_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, sec);
        S_OK
    } else {
        crate::com::warn_qi_failed_once("WinRTActivationFactory", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn pvf_act_add_ref(this: *mut PropValFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pvf_act_release(this: *mut PropValFactoryObj) -> u32 {
    let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if rem == 0 {
        drop(Box::from_raw(this));
    }
    rem
}

unsafe extern "win64" fn pvf_get_iids(
    _this: *mut c_void,
    iid_count: *mut u32,
    iids: *mut *mut crate::com::Guid,
) -> HRESULT {
    write_iids(
        iid_count,
        iids,
        &[crate::com::IID_IActivationFactory, crate::com::IID_IPropertyValueStatics],
    )
}

unsafe extern "win64" fn pvf_get_runtime_class_name(_this: *mut c_void, class_name: *mut usize) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring("Windows.Foundation.PropertyValue") {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn pvf_get_trust_level(_this: *mut c_void, trust: *mut i32) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, TRUST_LEVEL_BASE);
    S_OK
}

unsafe extern "win64" fn pvf_activate_instance(_this: *mut PropValFactoryObj, out: *mut *mut c_void) -> HRESULT {
    crate::com::write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn pvs_qi(
    this: *mut c_void,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    pvf_act_qi(pvf_from_statics(this), riid, ppv)
}

unsafe extern "win64" fn pvs_add_ref(this: *mut c_void) -> u32 {
    pvf_act_add_ref(pvf_from_statics(this))
}

unsafe extern "win64" fn pvs_release(this: *mut c_void) -> u32 {
    pvf_act_release(pvf_from_statics(this))
}

unsafe extern "win64" fn pvs_create_empty(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Empty));
    S_OK
}

unsafe extern "win64" fn pvs_create_u8(_this: *mut c_void, v: u8, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::UInt8(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_i16(_this: *mut c_void, v: i16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Int16(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_u16(_this: *mut c_void, v: u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::UInt16(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_i32(_this: *mut c_void, v: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Int32(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_u32(_this: *mut c_void, v: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::UInt32(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_i64(_this: *mut c_void, v: i64, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Int64(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_u64(_this: *mut c_void, v: u64, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::UInt64(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_single(_this: *mut c_void, v: f32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Single(v)));
    S_OK
}
crate::win64_bridge!(fn pvs_create_single(*mut c_void, f32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn pvs_create_double(_this: *mut c_void, v: f64, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Double(v)));
    S_OK
}
crate::win64_bridge!(fn pvs_create_double(*mut c_void, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn pvs_create_char16(_this: *mut c_void, v: u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Char16(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_boolean(_this: *mut c_void, v: u8, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Boolean(v != 0)));
    S_OK
}

unsafe extern "win64" fn pvs_create_string(_this: *mut c_void, h: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = hstring_to_rust(h);
    std::ptr::write_unaligned(out, new_prop_val(PropValData::String(s)));
    S_OK
}

unsafe extern "win64" fn pvs_create_inspectable(
    _this: *mut c_void,
    val: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let retained = crate::com::ComPtr::retain(val);
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Inspectable(retained)));
    S_OK
}

unsafe extern "win64" fn pvs_create_guid(
    _this: *mut c_void,
    g_ptr: *const crate::com::Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(g) = crate::com::read_guid(g_ptr) else {
        return E_POINTER;
    };
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Guid(g)));
    S_OK
}

fn pvf_act_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 7]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                pvf_act_qi as *const () as usize,
                pvf_act_add_ref as *const () as usize,
                pvf_act_release as *const () as usize,
                pvf_get_iids as *const () as usize,
                pvf_get_runtime_class_name as *const () as usize,
                pvf_get_trust_level as *const () as usize,
                pvf_activate_instance as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IActivationFactory, ptr, 7) };
    ptr
}

unsafe extern "win64" fn pvs_create_date_time(
    _this: *mut c_void,
    v: i64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::DateTime(v)));
    S_OK
}

unsafe extern "win64" fn pvs_create_time_span(
    _this: *mut c_void,
    v: i64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::TimeSpan(v)));
    S_OK
}

/// Win64 passes the 8-byte `Windows.Foundation.Point { f32 x, f32 y }` struct by value in a GPR.
unsafe extern "win64" fn pvs_create_point(
    _this: *mut c_void,
    point_bits: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let x = f32::from_bits(point_bits as u32);
    let y = f32::from_bits((point_bits >> 32) as u32);
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Point([x, y])));
    S_OK
}

/// Win64 passes the 8-byte `Windows.Foundation.Size { f32 w, f32 h }` struct by value in a GPR.
unsafe extern "win64" fn pvs_create_size(
    _this: *mut c_void,
    size_bits: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let w = f32::from_bits(size_bits as u32);
    let h = f32::from_bits((size_bits >> 32) as u32);
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Size([w, h])));
    S_OK
}

/// Win64 passes the 16-byte `Windows.Foundation.Rect` struct indirectly by pointer.
unsafe extern "win64" fn pvs_create_rect(
    _this: *mut c_void,
    rect_ptr: *const [f32; 4],
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    if rect_ptr.is_null() {
        return E_POINTER;
    }
    let rect = std::ptr::read_unaligned(rect_ptr);
    std::ptr::write_unaligned(out, new_prop_val(PropValData::Rect(rect)));
    S_OK
}

unsafe fn pvs_read_pod_array<T: Copy>(len: u32, data: *const c_void) -> Vec<T> {
    let n = len as usize;
    let mut out = Vec::with_capacity(n);
    let src = data as *const T;
    for i in 0..n {
        out.push(std::ptr::read_unaligned(src.add(i)));
    }
    out
}

macro_rules! define_pvs_pod_array_creator {
    ($fn_name:ident, $variant:ident, $elem:ty) => {
        unsafe extern "win64" fn $fn_name(
            _this: *mut c_void,
            len: u32,
            data: *const c_void,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            crate::com::write_null_out(out);
            if len > 0 && data.is_null() {
                return E_POINTER;
            }
            let items = pvs_read_pod_array::<$elem>(len, data);
            std::ptr::write_unaligned(out, new_prop_val(PropValData::$variant(items)));
            S_OK
        }
    };
}

define_pvs_pod_array_creator!(pvs_create_u8_array, UInt8Array, u8);
define_pvs_pod_array_creator!(pvs_create_i16_array, Int16Array, i16);
define_pvs_pod_array_creator!(pvs_create_u16_array, UInt16Array, u16);
define_pvs_pod_array_creator!(pvs_create_i32_array, Int32Array, i32);
define_pvs_pod_array_creator!(pvs_create_u32_array, UInt32Array, u32);
define_pvs_pod_array_creator!(pvs_create_i64_array, Int64Array, i64);
define_pvs_pod_array_creator!(pvs_create_u64_array, UInt64Array, u64);
define_pvs_pod_array_creator!(pvs_create_single_array, SingleArray, f32);
define_pvs_pod_array_creator!(pvs_create_double_array, DoubleArray, f64);
define_pvs_pod_array_creator!(pvs_create_char16_array, Char16Array, u16);
define_pvs_pod_array_creator!(pvs_create_guid_array, GuidArray, crate::com::Guid);
define_pvs_pod_array_creator!(pvs_create_date_time_array, DateTimeArray, i64);
define_pvs_pod_array_creator!(pvs_create_time_span_array, TimeSpanArray, i64);
define_pvs_pod_array_creator!(pvs_create_point_array, PointArray, [f32; 2]);
define_pvs_pod_array_creator!(pvs_create_size_array, SizeArray, [f32; 2]);
define_pvs_pod_array_creator!(pvs_create_rect_array, RectArray, [f32; 4]);

unsafe extern "win64" fn pvs_create_boolean_array(
    _this: *mut c_void,
    len: u32,
    data: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    if len > 0 && data.is_null() {
        return E_POINTER;
    }
    let raw = pvs_read_pod_array::<u8>(len, data);
    let normalized = raw.into_iter().map(|b| u8::from(b != 0)).collect();
    std::ptr::write_unaligned(out, new_prop_val(PropValData::BooleanArray(normalized)));
    S_OK
}

unsafe extern "win64" fn pvs_create_string_array(
    _this: *mut c_void,
    len: u32,
    data: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    if len > 0 && data.is_null() {
        return E_POINTER;
    }
    let n = len as usize;
    let src = data as *const usize;
    let mut items = Vec::with_capacity(n);
    for i in 0..n {
        let h = std::ptr::read_unaligned(src.add(i));
        items.push(hstring_to_rust(h));
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::StringArray(items)));
    S_OK
}

unsafe extern "win64" fn pvs_create_inspectable_array(
    _this: *mut c_void,
    len: u32,
    data: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    if len > 0 && data.is_null() {
        return E_POINTER;
    }
    let n = len as usize;
    let src = data as *const *mut c_void;
    let mut items = Vec::with_capacity(n);
    for i in 0..n {
        let elem = std::ptr::read_unaligned(src.add(i));
        items.push(crate::com::ComPtr::retain(elem));
    }
    std::ptr::write_unaligned(out, new_prop_val(PropValData::InspectableArray(items)));
    S_OK
}

fn pvs_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 45]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                pvs_qi as *const () as usize,
                pvs_add_ref as *const () as usize,
                pvs_release as *const () as usize,
                pvf_get_iids as *const () as usize,
                pvf_get_runtime_class_name as *const () as usize,
                pvf_get_trust_level as *const () as usize,
                pvs_create_empty as *const () as usize,
                pvs_create_u8 as *const () as usize,
                pvs_create_i16 as *const () as usize,
                pvs_create_u16 as *const () as usize,
                pvs_create_i32 as *const () as usize,
                pvs_create_u32 as *const () as usize,
                pvs_create_i64 as *const () as usize,
                pvs_create_u64 as *const () as usize,
                crate::bridge_entry!(pvs_create_single) as *const () as usize,
                crate::bridge_entry!(pvs_create_double) as *const () as usize,
                pvs_create_char16 as *const () as usize,
                pvs_create_boolean as *const () as usize,
                pvs_create_string as *const () as usize,
                pvs_create_inspectable as *const () as usize,
                pvs_create_guid as *const () as usize,
                pvs_create_date_time as *const () as usize,
                pvs_create_time_span as *const () as usize,
                pvs_create_point as *const () as usize,
                pvs_create_size as *const () as usize,
                pvs_create_rect as *const () as usize,
                pvs_create_u8_array as *const () as usize,
                pvs_create_i16_array as *const () as usize,
                pvs_create_u16_array as *const () as usize,
                pvs_create_i32_array as *const () as usize,
                pvs_create_u32_array as *const () as usize,
                pvs_create_i64_array as *const () as usize,
                pvs_create_u64_array as *const () as usize,
                pvs_create_single_array as *const () as usize,
                pvs_create_double_array as *const () as usize,
                pvs_create_char16_array as *const () as usize,
                pvs_create_boolean_array as *const () as usize,
                pvs_create_string_array as *const () as usize,
                pvs_create_inspectable_array as *const () as usize,
                pvs_create_guid_array as *const () as usize,
                pvs_create_date_time_array as *const () as usize,
                pvs_create_time_span_array as *const () as usize,
                pvs_create_point_array as *const () as usize,
                pvs_create_size_array as *const () as usize,
                pvs_create_rect_array as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IPropertyValueStatics, ptr, 45) };
    ptr
}

pub(super) unsafe fn create_property_value_factory(riid: *const crate::com::Guid, out: *mut *mut c_void) -> HRESULT {
    let f = Box::into_raw(Box::new(PropValFactoryObj {
        act_vtbl: pvf_act_vtbl(),
        statics_vtbl: pvs_vtbl(),
        refs: AtomicU32::new(1),
    }));
    let hr = pvf_act_qi(f, riid, out);
    pvf_act_release(f);
    hr
}

// --- Windows.Foundation.Uri (`IUriRuntimeClass` + `IUriRuntimeClassFactory`) ---

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUri {
    raw: String,
    scheme: String,
    user: String,
    password: String,
    host: String,
    port: i32,
    path: String,
    query: String,
    fragment: String,
}

fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut out = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = &input[3..];
            if let Some(slash) = out.rfind('/') {
                out.truncate(slash);
            } else {
                out.clear();
            }
        } else if input == "/.." {
            input = "/";
            if let Some(slash) = out.rfind('/') {
                out.truncate(slash);
            } else {
                out.clear();
            }
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let seg_end = if let Some(after_leading) = input.strip_prefix('/') {
                match after_leading.find('/') {
                    Some(i) => i + 1,
                    None => input.len(),
                }
            } else {
                input.find('/').unwrap_or(input.len())
            };
            out.push_str(&input[..seg_end]);
            input = &input[seg_end..];
        }
    }
    out
}

impl ParsedUri {
    fn parse(raw: &str) -> Result<Self, HRESULT> {
        let trimmed = raw.trim();
        let Some(colon) = trimmed.find(':') else {
            return Err(E_INVALIDARG);
        };
        let scheme = trimmed[..colon].to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
            || !scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return Err(E_INVALIDARG);
        }
        let mut rest = &trimmed[colon + 1..];
        let (rest_no_frag, fragment) = match rest.find('#') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, String::new()),
        };
        let (rest_no_query, query) = match rest_no_frag.find('?') {
            Some(i) => (&rest_no_frag[..i], rest_no_frag[i..].to_string()),
            None => (rest_no_frag, String::new()),
        };
        rest = rest_no_query;

        let default_port = match scheme.as_str() {
            "http" | "ws" => 80,
            "https" | "wss" => 443,
            "ftp" => 21,
            _ => 0,
        };

        let (mut user, mut password, mut host, mut port) = (String::new(), String::new(), String::new(), default_port);
        let path: String;
        if let Some(after_slashes) = rest.strip_prefix("//") {
            let (authority, p) = match after_slashes.find('/') {
                Some(i) => (&after_slashes[..i], &after_slashes[i..]),
                None => (after_slashes, "/"),
            };
            path = p.to_string();
            let hostport = match authority.rfind('@') {
                Some(at) => {
                    let userinfo = &authority[..at];
                    match userinfo.find(':') {
                        Some(c) => {
                            user = userinfo[..c].to_string();
                            password = userinfo[c + 1..].to_string();
                        }
                        None => user = userinfo.to_string(),
                    }
                    &authority[at + 1..]
                }
                None => authority,
            };
            if hostport.starts_with('[') {
                // IPv6 literal
                if let Some(end) = hostport.find(']') {
                    host = hostport[..=end].to_ascii_lowercase();
                    if let Some(pstr) = hostport[end + 1..].strip_prefix(':') {
                        port = pstr.parse::<u16>().map(|v| v as i32).map_err(|_| E_INVALIDARG)?;
                    }
                } else {
                    return Err(E_INVALIDARG);
                }
            } else if let Some(c) = hostport.rfind(':') {
                host = hostport[..c].to_ascii_lowercase();
                let pstr = &hostport[c + 1..];
                if !pstr.is_empty() {
                    port = pstr.parse::<u16>().map(|v| v as i32).map_err(|_| E_INVALIDARG)?;
                }
            } else {
                host = hostport.to_ascii_lowercase();
            }
        } else {
            path = rest.to_string();
        }

        Ok(Self {
            raw: trimmed.to_string(),
            scheme,
            user,
            password,
            host,
            port,
            path,
            query,
            fragment,
        })
    }

    fn absolute_uri(&self) -> String {
        let mut s = format!("{}:", self.scheme);
        if !self.host.is_empty() {
            s.push_str("//");
            if !self.user.is_empty() {
                s.push_str(&self.user);
                if !self.password.is_empty() {
                    s.push(':');
                    s.push_str(&self.password);
                }
                s.push('@');
            }
            s.push_str(&self.host);
            let default_port = match self.scheme.as_str() {
                "http" | "ws" => 80,
                "https" | "wss" => 443,
                "ftp" => 21,
                _ => 0,
            };
            if self.port != 0 && self.port != default_port {
                s.push(':');
                s.push_str(&self.port.to_string());
            }
        }
        s.push_str(&self.path);
        s.push_str(&self.query);
        s.push_str(&self.fragment);
        s
    }

    fn extension(&self) -> String {
        let seg = self.path.rsplit('/').next().unwrap_or("");
        match seg.rfind('.') {
            Some(dot) if dot > 0 => seg[dot..].to_string(),
            _ => String::new(),
        }
    }

    fn combine(&self, rel: &str) -> Result<Self, HRESULT> {
        let rel = rel.trim();
        let (rel_path, rel_suffix) = match rel.find(['?', '#']) {
            Some(i) => (&rel[..i], &rel[i..]),
            None => (rel, ""),
        };
        if rel_path.is_empty() {
            let base_prefix = if rel_suffix.starts_with('?') {
                match self.raw.find(['?', '#']) {
                    Some(i) => &self.raw[..i],
                    None => self.raw.as_str(),
                }
            } else {
                match self.raw.find('#') {
                    Some(i) => &self.raw[..i],
                    None => self.raw.as_str(),
                }
            };
            let combined = format!("{base_prefix}{rel_suffix}");
            return Self::parse(&combined);
        }
        if rel_path.starts_with("//") {
            let combined = format!("{}:{rel}", self.scheme);
            return Self::parse(&combined);
        }
        // RFC 3986 §3.1 / §4.2: a ':' in the first path segment (before any '/', '?', '#')
        // denotes a scheme; delegate to Self::parse so valid schemes succeed and malformed
        // scheme candidates fail honestly with E_INVALIDARG.
        let first_seg = match rel_path.find('/') {
            Some(i) => &rel_path[..i],
            None => rel_path,
        };
        if first_seg.contains(':') {
            return Self::parse(rel);
        }
        let (base_origin, has_authority) = match self.raw.find(':') {
            Some(colon) => {
                let after_colon = &self.raw[colon + 1..];
                if let Some(after_slashes) = after_colon.strip_prefix("//") {
                    let auth_len = after_slashes.find(['/', '?', '#']).unwrap_or(after_slashes.len());
                    (&self.raw[..colon + 3 + auth_len], true)
                } else {
                    (&self.raw[..=colon], false)
                }
            }
            None => (self.raw.as_str(), false),
        };
        let merged_path = if rel_path.starts_with('/') {
            rel_path.to_string()
        } else {
            let base_dir = match self.path.rfind('/') {
                Some(i) => &self.path[..=i],
                None if has_authority => "/",
                None => "",
            };
            format!("{base_dir}{rel_path}")
        };
        let clean_path = remove_dot_segments(&merged_path);
        let combined = format!("{base_origin}{clean_path}{rel_suffix}");
        Self::parse(&combined)
    }
}

type UriObj = crate::com::ComObj<ParsedUri>;

unsafe extern "win64" fn uri_qi(
    this: *mut UriObj,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    crate::com::qi_helper(
        this,
        riid,
        ppv,
        &[crate::com::IID_IInspectable, crate::com::IID_IUriRuntimeClass],
    )
}

unsafe extern "win64" fn uri_get_iids(
    _this: *mut UriObj,
    iid_count: *mut u32,
    iids: *mut *mut crate::com::Guid,
) -> HRESULT {
    write_iids(iid_count, iids, &[crate::com::IID_IUriRuntimeClass])
}

unsafe extern "win64" fn uri_get_runtime_class_name(_this: *mut UriObj, class_name: *mut usize) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring("Windows.Foundation.Uri") {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn uri_get_trust_level(_this: *mut UriObj, trust: *mut i32) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, TRUST_LEVEL_BASE);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn uri_get_absolute(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).absolute_uri(), out)
}
unsafe extern "win64" fn uri_get_display(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).absolute_uri(), out)
}
unsafe extern "win64" fn uri_get_domain(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).host, out)
}
unsafe extern "win64" fn uri_get_extension(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).extension(), out)
}
unsafe extern "win64" fn uri_get_fragment(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).fragment, out)
}
unsafe extern "win64" fn uri_get_host(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).host, out)
}
unsafe extern "win64" fn uri_get_password(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).password, out)
}
unsafe extern "win64" fn uri_get_path(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).path, out)
}
unsafe extern "win64" fn uri_get_query(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).query, out)
}
unsafe extern "win64" fn uri_get_query_parsed(_this: *mut UriObj, out: *mut *mut c_void) -> HRESULT {
    crate::com::write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn uri_get_raw(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).raw, out)
}
unsafe extern "win64" fn uri_get_scheme(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).scheme, out)
}
unsafe extern "win64" fn uri_get_user(this: *mut UriObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&crate::com::ComObj::inner(this).user, out)
}
unsafe extern "win64" fn uri_get_port(this: *mut UriObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, crate::com::ComObj::inner(this).port);
    S_OK
}
unsafe extern "win64" fn uri_get_suspicious(_this: *mut UriObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn uri_equals(this: *mut UriObj, other: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let eq = match crate::com::com_from_iface::<ParsedUri>(other, uri_vtbl()) {
        Some(o) => crate::com::ComObj::inner(this).absolute_uri() == o.inner.absolute_uri(),
        None => false,
    };
    std::ptr::write_unaligned(out, eq as u8);
    S_OK
}
unsafe extern "win64" fn uri_combine(
    this: *mut UriObj,
    rel: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    let rel_s = hstring_to_rust(rel);
    match crate::com::ComObj::inner(this).combine(&rel_s) {
        Ok(u) => {
            std::ptr::write_unaligned(out, crate::com::ComObj::new(uri_vtbl(), u) as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn uri_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 23]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                uri_qi as *const () as usize,
                crate::com::com_add_ref::<ParsedUri> as *const () as usize,
                crate::com::com_release::<ParsedUri> as *const () as usize,
                uri_get_iids as *const () as usize,
                uri_get_runtime_class_name as *const () as usize,
                uri_get_trust_level as *const () as usize,
                uri_get_absolute as *const () as usize,
                uri_get_display as *const () as usize,
                uri_get_domain as *const () as usize,
                uri_get_extension as *const () as usize,
                uri_get_fragment as *const () as usize,
                uri_get_host as *const () as usize,
                uri_get_password as *const () as usize,
                uri_get_path as *const () as usize,
                uri_get_query as *const () as usize,
                uri_get_query_parsed as *const () as usize,
                uri_get_raw as *const () as usize,
                uri_get_scheme as *const () as usize,
                uri_get_user as *const () as usize,
                uri_get_port as *const () as usize,
                uri_get_suspicious as *const () as usize,
                uri_equals as *const () as usize,
                uri_combine as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IUriRuntimeClass, ptr, 23) };
    ptr
}

#[repr(C)]
struct UriFactoryObj {
    act_vtbl: *const usize,
    uri_factory_vtbl: *const usize,
    refs: AtomicU32,
}

unsafe fn urif_from_sec(iface: *mut c_void) -> *mut UriFactoryObj {
    (iface as *mut u8).sub(std::mem::size_of::<*const usize>()) as *mut UriFactoryObj
}

unsafe extern "win64" fn urif_act_qi(
    this: *mut UriFactoryObj,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(ppv);
    let Some(iid) = crate::com::read_guid(riid) else {
        return E_POINTER;
    };
    if iid == crate::com::IID_IUnknown
        || iid == crate::com::IID_IInspectable
        || iid == crate::com::IID_IActivationFactory
    {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == crate::com::IID_IUriRuntimeClassFactory {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        let sec = std::ptr::addr_of!((*this).uri_factory_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, sec);
        S_OK
    } else {
        crate::com::warn_qi_failed_once("WinRTActivationFactory", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn urif_act_add_ref(this: *mut UriFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn urif_act_release(this: *mut UriFactoryObj) -> u32 {
    let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if rem == 0 {
        drop(Box::from_raw(this));
    }
    rem
}

unsafe extern "win64" fn urif_get_iids(
    _this: *mut c_void,
    iid_count: *mut u32,
    iids: *mut *mut crate::com::Guid,
) -> HRESULT {
    write_iids(
        iid_count,
        iids,
        &[crate::com::IID_IActivationFactory, crate::com::IID_IUriRuntimeClassFactory],
    )
}

unsafe extern "win64" fn urif_get_runtime_class_name(_this: *mut c_void, class_name: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Uri", class_name)
}

unsafe extern "win64" fn urif_get_trust_level(_this: *mut c_void, trust: *mut i32) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, TRUST_LEVEL_BASE);
    S_OK
}

unsafe extern "win64" fn urif_activate_instance(_this: *mut UriFactoryObj, out: *mut *mut c_void) -> HRESULT {
    crate::com::write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn urif_sec_qi(
    this: *mut c_void,
    riid: *const crate::com::Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    urif_act_qi(urif_from_sec(this), riid, ppv)
}

unsafe extern "win64" fn urif_sec_add_ref(this: *mut c_void) -> u32 {
    urif_act_add_ref(urif_from_sec(this))
}

unsafe extern "win64" fn urif_sec_release(this: *mut c_void) -> u32 {
    urif_act_release(urif_from_sec(this))
}

unsafe extern "win64" fn urif_create_uri(
    _this: *mut c_void,
    uri_hstr: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    let raw = hstring_to_rust(uri_hstr);
    match ParsedUri::parse(&raw) {
        Ok(u) => {
            std::ptr::write_unaligned(out, crate::com::ComObj::new(uri_vtbl(), u) as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn urif_create_with_relative_uri(
    _this: *mut c_void,
    base_hstr: usize,
    rel_hstr: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    crate::com::write_null_out(out);
    let base_raw = hstring_to_rust(base_hstr);
    let rel_raw = hstring_to_rust(rel_hstr);
    let Ok(base) = ParsedUri::parse(&base_raw) else {
        return E_INVALIDARG;
    };
    match base.combine(&rel_raw) {
        Ok(u) => {
            std::ptr::write_unaligned(out, crate::com::ComObj::new(uri_vtbl(), u) as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn urif_act_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 7]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                urif_act_qi as *const () as usize,
                urif_act_add_ref as *const () as usize,
                urif_act_release as *const () as usize,
                urif_get_iids as *const () as usize,
                urif_get_runtime_class_name as *const () as usize,
                urif_get_trust_level as *const () as usize,
                urif_activate_instance as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IActivationFactory, ptr, 7) };
    ptr
}

fn urif_sec_vtbl() -> *const usize {
    static VT: std::sync::OnceLock<[usize; 8]> = std::sync::OnceLock::new();
    let ptr = VT
        .get_or_init(|| {
            [
                urif_sec_qi as *const () as usize,
                urif_sec_add_ref as *const () as usize,
                urif_sec_release as *const () as usize,
                urif_get_iids as *const () as usize,
                urif_get_runtime_class_name as *const () as usize,
                urif_get_trust_level as *const () as usize,
                urif_create_uri as *const () as usize,
                urif_create_with_relative_uri as *const () as usize,
            ]
        })
        .as_ptr();
    unsafe { crate::com::register_host_vtable(crate::com::IID_IUriRuntimeClassFactory, ptr, 8) };
    ptr
}

pub(super) unsafe fn create_uri_factory(riid: *const crate::com::Guid, out: *mut *mut c_void) -> HRESULT {
    let f = Box::into_raw(Box::new(UriFactoryObj {
        act_vtbl: urif_act_vtbl(),
        uri_factory_vtbl: urif_sec_vtbl(),
        refs: AtomicU32::new(1),
    }));
    let hr = urif_act_qi(f, riid, out);
    urif_act_release(f);
    hr
}

pub unsafe extern "win64" fn RoInitialize(init_type: u32) -> HRESULT {
    super::combase::RoInitialize(init_type)
}

pub unsafe extern "win64" fn RoUninitialize() {
    CoUninitialize()
}

pub unsafe extern "win64" fn RoGetActivationFactory(
    activatable_class_id: usize,
    iid: *const u8,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(factory, std::ptr::null_mut());
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    if class_name.is_empty() {
        return REGDB_E_CLASSNOTREG;
    }

    // 1. Dynamically registered WinRT activation factories (outside lock before QI).
    let custom = WINRT_FACTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&class_name)
        .cloned();
    if let Some(f) = custom {
        return com_call_qi(f.as_ptr(), iid, factory);
    }

    // 2. Real built-in Rust WinRT Foundation, Devices, Media, Networking, Security & Capture classes.
    let Some(iid_g) = crate::com::read_guid_from_bytes(iid) else {
        return E_INVALIDARG;
    };
    type TryGetAf = unsafe fn(&str, *const crate::com::Guid, *mut *mut c_void) -> Option<HRESULT>;
    const BUILTIN_WINRT_PROVIDERS: &[TryGetAf] = &[
        super::wintypes::try_get_activation_factory,
        super::windows_applicationmodel::try_get_activation_factory,
        super::windows_devices_bluetooth::try_get_activation_factory,
        super::windows_devices_enumeration::try_get_activation_factory,
        super::windows_devices_radios::try_get_activation_factory,
        super::windows_devices_usb::try_get_activation_factory,
        super::windows_gaming_input::try_get_activation_factory,
        super::windows_gaming_ui_gamebar::try_get_activation_factory,
        super::windows_globalization::try_get_activation_factory,
        super::windows_graphics::try_get_activation_factory,
        super::windows_media::try_get_activation_factory,
        super::windows_media_devices::try_get_activation_factory,
        super::windows_media_mediacontrol::try_get_activation_factory,
        super::windows_media_playback_backgroundmediaplayer::try_get_activation_factory,
        super::windows_media_playback_mediaplayer::try_get_activation_factory,
        super::windows_media_speech::try_get_activation_factory,
        super::windows_networking_connectivity::try_get_activation_factory,
        super::windows_networking_hostname::try_get_activation_factory,
        super::windows_perception_stub::try_get_activation_factory,
        super::windows_security_authentication_onlineid::try_get_activation_factory,
        super::windows_security_credentials_ui_userconsentverifier::try_get_activation_factory,
        super::windows_storage::try_get_activation_factory,
        super::windows_storage_applicationdata::try_get_activation_factory,
        super::windows_system_profile_systemid::try_get_activation_factory,
        super::windows_system_profile_systemmanufacturers::try_get_activation_factory,
        super::windows_ui::try_get_activation_factory,
        super::dcomp::try_get_activation_factory,
        super::windows_ui_core_textinput::try_get_activation_factory,
        super::windows_ui_xaml::try_get_activation_factory,
        super::windows_web::try_get_activation_factory,
        super::threadpoolwinrt::try_get_activation_factory,
        super::twinapi_appcore::try_get_activation_factory,
    ];
    for &provider in BUILTIN_WINRT_PROVIDERS {
        if let Some(hr) = provider(&class_name, &iid_g, factory) {
            return hr;
        }
    }
    if class_name.starts_with("Windows.Graphics.Capture.") {
        let mut act_factory: *mut c_void = std::ptr::null_mut();
        let hr = super::graphicscapture::DllGetActivationFactory(
            activatable_class_id,
            &mut act_factory,
        );
        if hr != CLASS_E_CLASSNOTAVAILABLE {
            if hr < 0 || act_factory.is_null() {
                return if hr < 0 { hr } else { REGDB_E_CLASSNOTREG };
            }
            let qhr = com_call_qi(act_factory, iid, factory);
            com_call_release(act_factory);
            return qhr;
        }
    }
    if let Some((_, get_af)) = super::combase::registration::dll_server(&class_name) {
        let mut act_factory: *mut c_void = std::ptr::null_mut();
        let hr = get_af(activatable_class_id, &mut act_factory);
        if hr != CLASS_E_CLASSNOTAVAILABLE {
            if hr < 0 || act_factory.is_null() {
                return if hr < 0 { hr } else { REGDB_E_CLASSNOTREG };
            }
            let qhr = com_call_qi(act_factory, iid, factory);
            com_call_release(act_factory);
            return qhr;
        }
    }
    match class_name.as_str() {
        "Windows.Foundation.PropertyValue" => {
            create_property_value_factory(iid as *const crate::com::Guid, factory)
        }
        "Windows.Foundation.Uri" => {
            create_uri_factory(iid as *const crate::com::Guid, factory)
        }
        _ => {
            crate::com::warn_unknown_winrt_class_once("RoGetActivationFactory", &class_name);
            REGDB_E_CLASSNOTREG
        }
    }
}

pub unsafe extern "win64" fn RoActivateInstance(
    activatable_class_id: usize,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(instance, std::ptr::null_mut());
    let mut factory: *mut c_void = std::ptr::null_mut();
    let act_iid = crate::com::IID_IActivationFactory.to_bytes();
    let hr = RoGetActivationFactory(activatable_class_id, act_iid.as_ptr(), &mut factory);
    if hr < 0 || factory.is_null() {
        return if hr < 0 { hr } else { REGDB_E_CLASSNOTREG };
    }
    let ahr = crate::com::com_invoke_hresult(
        factory,
        &crate::com::IID_IActivationFactory,
        6, // IActivationFactory::ActivateInstance
        &[instance as u64],
    );
    com_call_release(factory);
    ahr
}

// WinRT values cross module boundaries. In particular, IPropertyValue
// getters and URI factories return HSTRINGs to callers using combase.
// Keep heap, fast-pass references and duplicate ownership identical.
pub use super::combase::{
    WindowsCreateString, WindowsCreateStringReference, WindowsDeleteString,
    WindowsDuplicateString, WindowsGetStringLen, WindowsGetStringRawBuffer, WindowsIsStringEmpty,
};
// @exports WindowsCreateString WindowsCreateStringReference WindowsDeleteString WindowsDuplicateString
// @exports WindowsGetStringLen WindowsGetStringRawBuffer WindowsIsStringEmpty

pub(super) fn parse_guid_str(s: &str) -> Option<[u8; 16]> {
    let s = s.trim();
    let s = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')).unwrap_or(s);
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let d4_hi = u16::from_str_radix(parts[3], 16).ok()?;
    let d4_lo = u64::from_str_radix(parts[4], 16).ok()?;
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&d1.to_le_bytes());
    g[4..6].copy_from_slice(&d2.to_le_bytes());
    g[6..8].copy_from_slice(&d3.to_le_bytes());
    g[8..10].copy_from_slice(&d4_hi.to_be_bytes());
    let lo_bytes = d4_lo.to_be_bytes();
    g[10..16].copy_from_slice(&lo_bytes[2..8]);
    Some(g)
}

/// Strict braced `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` GUID parser matching
/// Wine 11.23 `dlls/combase/combase.c` (`guid_from_string`, LGPL-2.1-or-later).
fn parse_guid_str_braced(s: &str) -> Option<[u8; 16]> {
    if s.len() != 38 || !s.starts_with('{') || !s.ends_with('}') {
        return None;
    }
    parse_guid_str(&s[1..37])
}

unsafe fn lookup_progid_clsid(progid: &str) -> Option<[u8; 16]> {
    if progid.is_empty() {
        return None;
    }
    let subkey = crate::strings::to_wide_z(&format!("{progid}\\CLSID"));
    let mut hkey: HANDLE = std::ptr::null_mut();
    let status = crate::advapi32::RegOpenKeyExW(
        HKEY_CLASSES_ROOT_RAW as HANDLE,
        subkey.as_ptr(),
        0,
        0x0002_0019, // KEY_READ
        &mut hkey,
    );
    if status != 0 || hkey.is_null() {
        return None;
    }
    let mut ty: u32 = 0;
    let mut buf = [0u8; 256];
    let mut cb: u32 = buf.len() as u32;
    let q = crate::advapi32::RegQueryValueExW(
        hkey,
        std::ptr::null(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    crate::advapi32::RegCloseKey(hkey);
    if q != 0 || (ty != 1 && ty != 2) || cb < 2 {
        return None;
    }
    let u16_count = (cb as usize) / 2;
    let mut units = Vec::with_capacity(u16_count);
    for i in 0..u16_count {
        let u = u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    let val = String::from_utf16_lossy(&units);
    parse_guid_str_braced(val.trim()).or_else(|| parse_guid_str(val.trim()))
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`CLSIDFromProgID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn CLSIDFromProgID(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    if lpclsid.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(lpclsid, 0, 16);
    if lpsz_progid.is_null() {
        return E_INVALIDARG;
    }
    let s = crate::strings::from_wide(lpsz_progid);
    if s.is_empty() {
        return CO_E_CLASSSTRING;
    }
    match lookup_progid_clsid(&s) {
        Some(g) => {
            std::ptr::copy_nonoverlapping(g.as_ptr(), lpclsid, 16);
            S_OK
        }
        None => CO_E_CLASSSTRING,
    }
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`CLSIDFromProgIDEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn CLSIDFromProgIDEx(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    CLSIDFromProgID(lpsz_progid, lpclsid)
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`CLSIDFromString`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn CLSIDFromString(lpsz: LPCWSTR, pclsid: *mut u8) -> HRESULT {
    if pclsid.is_null() {
        return E_INVALIDARG;
    }
    if lpsz.is_null() {
        std::ptr::write_bytes(pclsid, 0, 16);
        return S_OK;
    }
    let s = crate::strings::from_wide(lpsz);
    if let Some(g) = parse_guid_str_braced(&s) {
        std::ptr::copy_nonoverlapping(g.as_ptr(), pclsid, 16);
        return S_OK;
    }
    if let Some(g) = lookup_progid_clsid(&s) {
        std::ptr::copy_nonoverlapping(g.as_ptr(), pclsid, 16);
        return S_OK;
    }
    std::ptr::write_bytes(pclsid, 0, 16);
    CO_E_CLASSSTRING
}

/// Based on Wine 11.23 `dlls/combase/combase.c` (`IIDFromString`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn IIDFromString(lpsz: LPCWSTR, lpiid: *mut u8) -> HRESULT {
    if lpiid.is_null() {
        return E_INVALIDARG;
    }
    if lpsz.is_null() {
        std::ptr::write_bytes(lpiid, 0, 16);
        return S_OK;
    }
    let s = crate::strings::from_wide(lpsz);
    if s.encode_utf16().count() != 38 {
        std::ptr::write_bytes(lpiid, 0, 16);
        return E_INVALIDARG;
    }
    match parse_guid_str_braced(&s) {
        Some(g) => {
            std::ptr::copy_nonoverlapping(g.as_ptr(), lpiid, 16);
            S_OK
        }
        None => {
            std::ptr::write_bytes(lpiid, 0, 16);
            CO_E_IIDSTRING
        }
    }
}

// ---------------------------------------------------------------------------
// Static IMalloc singleton for CoGetMalloc
// ---------------------------------------------------------------------------

#[repr(C)]
struct IMallocVtbl {
    query_interface: unsafe extern "win64" fn(*mut IMallocObj, *const u8, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut IMallocObj) -> u32,
    release: unsafe extern "win64" fn(*mut IMallocObj) -> u32,
    alloc: unsafe extern "win64" fn(*mut IMallocObj, usize) -> *mut c_void,
    realloc: unsafe extern "win64" fn(*mut IMallocObj, *mut c_void, usize) -> *mut c_void,
    free: unsafe extern "win64" fn(*mut IMallocObj, *mut c_void),
    get_size: unsafe extern "win64" fn(*mut IMallocObj, *mut c_void) -> usize,
    did_alloc: unsafe extern "win64" fn(*mut IMallocObj, *mut c_void) -> i32,
    heap_minimize: unsafe extern "win64" fn(*mut IMallocObj),
}

#[repr(C)]
struct IMallocObj {
    vtbl: *const IMallocVtbl,
}

unsafe impl Sync for IMallocObj {}

unsafe extern "win64" fn malloc_qi(
    this: *mut IMallocObj,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(iid) = read_guid_bytes(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUNKNOWN_BYTES || iid == IID_IMALLOC_BYTES {
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        crate::com::warn_qi_failed_once("IMalloc", &crate::com::Guid::from_bytes(iid));
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn malloc_add_ref(_this: *mut IMallocObj) -> u32 {
    1
}

unsafe extern "win64" fn malloc_release(_this: *mut IMallocObj) -> u32 {
    1
}

unsafe extern "win64" fn malloc_alloc(_this: *mut IMallocObj, cb: usize) -> *mut c_void {
    CoTaskMemAlloc(cb)
}

unsafe extern "win64" fn malloc_realloc(
    _this: *mut IMallocObj,
    pv: *mut c_void,
    cb: usize,
) -> *mut c_void {
    CoTaskMemRealloc(pv, cb)
}

unsafe extern "win64" fn malloc_free(_this: *mut IMallocObj, pv: *mut c_void) {
    CoTaskMemFree(pv);
}

unsafe extern "win64" fn malloc_get_size(_this: *mut IMallocObj, pv: *mut c_void) -> usize {
    super::combase::malloc::get_size(pv)
}

unsafe extern "win64" fn malloc_did_alloc(_this: *mut IMallocObj, pv: *mut c_void) -> i32 {
    super::combase::malloc::did_alloc(pv)
}

unsafe extern "win64" fn malloc_heap_minimize(_this: *mut IMallocObj) {
    super::combase::malloc::heap_minimize();
}

static IMALLOC_VTBL: IMallocVtbl = IMallocVtbl {
    query_interface: malloc_qi,
    add_ref: malloc_add_ref,
    release: malloc_release,
    alloc: malloc_alloc,
    realloc: malloc_realloc,
    free: malloc_free,
    get_size: malloc_get_size,
    did_alloc: malloc_did_alloc,
    heap_minimize: malloc_heap_minimize,
};

static IMALLOC_INSTANCE: IMallocObj = IMallocObj { vtbl: &IMALLOC_VTBL };

pub unsafe extern "win64" fn CoGetMalloc(dw_mem_context: u32, pp_malloc: *mut *mut c_void) -> HRESULT {
    if pp_malloc.is_null() {
        return E_INVALIDARG;
    }
    if dw_mem_context != 1 {
        std::ptr::write_unaligned(pp_malloc, std::ptr::null_mut());
        return E_INVALIDARG;
    }
    crate::com::register_host_vtable(
        crate::com::IID_IMalloc,
        (&IMALLOC_VTBL as *const IMallocVtbl) as *const usize,
        9,
    );
    std::ptr::write_unaligned(pp_malloc, (&IMALLOC_INSTANCE as *const IMallocObj) as *mut c_void);
    S_OK
}

// OLE state, runnable and persistence helpers adapted from Wine 12.0-rc2
// dlls/ole32/{compobj.c,ole2.c,storage32.c}, include/ole2ver.h. LGPL-2.1-or-later.
// Copyright 1995 Martin von Loewis, 1998 Justin Bradford, 1999 Francis Beaudet,
// Sylvain St-Germain, Noel Borthwick and Thuy Nguyen, 1999-2000 Abey George,
// 1999-2002 Marcus Meissner, 2004 Mike Hearn, 2005 Juan Lang and Mike McCormack,
// 2005-2006 Robert Shearman, 2011 Adam Martinson.

thread_local! {
    // A null object is a live, empty slot. None closes it to reentrant
    // setters before the last Release enters any guest code.
    static OLE_THREAD_OBJECT: Cell<Option<*mut c_void>> = const {
        Cell::new(Some(std::ptr::null_mut()))
    };
}

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;

pub(super) fn thread_state_closing() -> bool {
    OLE_THREAD_OBJECT.get().is_none()
}

/// Called after FLS callbacks, before DLL_THREAD_DETACH and before waiters
/// can unload guest modules. Never run a guest Release from late TLS Drop.
pub(crate) unsafe fn clear_thread_state() {
    if let Some(old) = OLE_THREAD_OBJECT.replace(None) {
        super::combase::cancel::clear_thread();
        super::combase::CleanupTlsOleState(std::ptr::null_mut());
        super::combase::lifecycle::clear_thread();
        super::combase::interface::uninitialize_thread();
        let state = COM_INIT.replace(ComThreadState::default());
        if state.ole_refs != 0 {
            clipboard::uninitialize();
            menu::uninitialize();
        }
        if state.com_refs != 0 {
            super::combase::set_proxy_apartment(None);
            ole98::apartment_stopped();
        }
        com_call_release(old);
        super::oleaut32::clear_thread_error_info();
        super::combase::SetRestrictedErrorInfo(std::ptr::null_mut());
    }
}

pub unsafe extern "win64" fn CoGetState(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let object = OLE_THREAD_OBJECT.get().unwrap_or(std::ptr::null_mut());
    com_call_add_ref(object);
    out.write_unaligned(object);
    S_OK
}

pub unsafe extern "win64" fn CoSetState(object: *mut c_void) -> HRESULT {
    if thread_state_closing() {
        return if object.is_null() { S_OK } else { E_UNEXPECTED };
    }
    // AddRef first for self-assignment. Publish before releasing the old
    // object because its Release implementation can reenter this thread.
    com_call_add_ref(object);
    let old = OLE_THREAD_OBJECT.replace(Some(object)).unwrap_or(std::ptr::null_mut());
    super::combase::ole_tls::refresh();
    com_call_release(old);
    S_OK
}

pub unsafe extern "win64" fn IsEqualGUID(left: *const u8, right: *const u8) -> BOOL {
    match (read_guid_bytes(left), read_guid_bytes(right)) {
        (Some(left), Some(right)) => (left == right) as BOOL,
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn CoBuildVersion() -> u32 {
    (23 << 16) | 824 // OLE2VER.H rmm and rup
}

pub unsafe extern "win64" fn OleBuildVersion() -> u32 {
    CoBuildVersion()
}

const IID_IRUNNABLE_OBJECT: crate::com::Guid =
    crate::com::guid("00000126-0000-0000-c000-000000000046");

unsafe fn runnable_call(object: *mut c_void, slot: usize, first: u64, second: u64) -> i32 {
    let is_running = slot == 5;
    if let Err(hr) = super::combase::interface::method(object, 0) {
        return if is_running { FALSE } else { hr };
    }
    let mut runnable = std::ptr::null_mut();
    let hr = crate::com::com_call_qi(object, &IID_IRUNNABLE_OBJECT, &mut runnable);
    if hr < 0 {
        // IRunnableObject is optional. OLE considers a non-runnable object
        // running and has no transitions to perform on it.
        return if is_running { TRUE } else { S_OK };
    }
    let result = super::combase::instance::owned(hr, runnable).and_then(|runnable| {
        let target = super::combase::interface::method(runnable.as_ptr(), slot)?;
        Ok(crate::call_guest8(target, runnable.as_usize() as u64, first, second, 0, 0, 0, 0, 0) as i32)
    });
    result.unwrap_or_else(|hr| if is_running { FALSE } else { hr })
}

pub unsafe extern "win64" fn OleRun(object: *mut c_void) -> HRESULT {
    runnable_call(object, 4, 0, 0)
}

pub unsafe extern "win64" fn OleIsRunning(object: *mut c_void) -> BOOL {
    runnable_call(object, 5, 0, 0)
}

pub unsafe extern "win64" fn OleLockRunning(
    object: *mut c_void,
    lock: BOOL,
    last_unlock_closes: BOOL,
) -> HRESULT {
    runnable_call(object, 6, lock as u64, last_unlock_closes as u64)
}

pub unsafe extern "win64" fn OleSetContainedObject(object: *mut c_void, contained: BOOL) -> HRESULT {
    runnable_call(object, 7, contained as u64, 0)
}

pub unsafe extern "win64" fn OleNoteObjectVisible(object: *mut c_void, visible: BOOL) -> HRESULT {
    CoLockObjectExternal(object, visible, TRUE)
}

pub unsafe extern "win64" fn OleSaveToStream(
    persist: *mut c_void,
    stream: *mut c_void,
) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    let mut class = crate::com::Guid::ZERO;
    let hr = crate::com::com_call_slot(persist, 3, std::ptr::addr_of_mut!(class) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let hr = super::coml2::WriteClassStm(stream, &class);
    if hr < 0 {
        return hr;
    }
    crate::com::com_call_slot(persist, 6, stream as u64, TRUE as u64, 0)
}

pub unsafe extern "win64" fn OleLoadFromStream(
    stream: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    if iid.is_null() || stream.is_null() {
        return E_POINTER;
    }
    let mut class = crate::com::Guid::ZERO;
    let hr = super::coml2::ReadClassStm(stream, &mut class);
    if hr < 0 {
        return hr;
    }
    let mut object = std::ptr::null_mut();
    let class = match activation::resolve(ActivationSource::Stream, class) {
        Ok(class) => class,
        Err(hr) => return hr,
    };
    let hr = create_resolved(
        class.to_bytes().as_ptr(),
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        iid,
        &mut object,
    );
    if hr < 0 {
        return hr;
    }
    let mut persist = std::ptr::null_mut();
    let mut hr = crate::com::com_call_qi(object, &super::olepro32::IID_IPersistStream, &mut persist);
    if hr >= 0 {
        hr = crate::com::com_call_slot(persist, 5, stream as u64, 0, 0);
        com_call_release(persist);
    }
    if hr < 0 {
        com_call_release(object);
    } else {
        out.write_unaligned(object);
    }
    hr
}

pub unsafe extern "win64" fn OleSave(
    persist: *mut c_void,
    storage: *mut c_void,
    same_as_load: BOOL,
) -> HRESULT {
    if persist.is_null() || storage.is_null() {
        return E_POINTER;
    }
    let mut class = crate::com::Guid::ZERO;
    if crate::com::com_call_slot(persist, 3, std::ptr::addr_of_mut!(class) as u64, 0, 0) >= 0 {
        super::coml2::WriteClassStg(storage, &class);
    }
    // As in OleSave, the IPersistStorage::Save result takes precedence over
    // both the optional class transfer and IStorage::Commit.
    let hr = crate::com::com_call_slot(persist, 7, storage as u64, same_as_load as u64, 0);
    if hr >= 0 {
        crate::com::com_call_slot(storage, 9, 0, 0, 0);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[repr(C)]
    struct MockUnkVtbl {
        qi: unsafe extern "win64" fn(*mut MockUnk, *const u8, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "win64" fn(*mut MockUnk) -> u32,
        release: unsafe extern "win64" fn(*mut MockUnk) -> u32,
    }

    #[repr(C)]
    struct MockUnk {
        vtbl: *const MockUnkVtbl,
        refs: AtomicU32,
        released_count: AtomicU32,
    }

    unsafe extern "win64" fn mock_qi(this: *mut MockUnk, riid: *const u8, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
        if read_guid_bytes(riid) == Some(IID_IUNKNOWN_BYTES) {
            (&*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut MockUnk) -> u32 {
        (&*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut MockUnk) -> u32 {
        let obj = &*this;
        obj.released_count.fetch_add(1, Ordering::AcqRel);
        obj.refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    static MOCK_VTBL: MockUnkVtbl = MockUnkVtbl {
        qi: mock_qi,
        add_ref: mock_add_ref,
        release: mock_release,
    };

    #[test]
    fn ole_thread_releases_before_waiters_and_teb_detach() {
        use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};

        unsafe extern "win64" fn release(this: *mut MockUnk) -> u32 {
            // Record success inside the callback instead of unwinding across
            // the guest ABI. The retiring thread must still have its TEB and
            // a live, unsignalled thread object throughout Release.
            let mut object = this.cast::<c_void>();
            let live = !crate::teb::current_raw().is_null()
                && crate::thread::current_thread_object().is_some_and(|obj| obj.exit_code().is_none())
                && CoGetState(&mut object) == S_OK && object.is_null()
                && CoSetState(this.cast()) == E_UNEXPECTED;
            if live {
                (*this).released_count.fetch_add(1, Ordering::AcqRel);
            }
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }
        static VTABLE: MockUnkVtbl = MockUnkVtbl { qi: mock_qi, add_ref: mock_add_ref, release };
        unsafe {
            let object = Box::new(MockUnk {
                vtbl: &VTABLE,
                refs: AtomicU32::new(1),
                released_count: AtomicU32::new(0),
            });
            let addr = Box::into_raw(object) as usize;
            let worker = crate::thread::spawn(Box::new(move || {
                let ptr = addr as *mut c_void;
                u32::from(CoSetState(ptr) != S_OK
                    || super::super::oleaut32::SetErrorInfo(0, ptr) != S_OK
                    || super::super::combase::SetRestrictedErrorInfo(ptr) != S_OK)
            }), 64 * 1024, false, false).unwrap();
            let handle = crate::handles::insert(worker.clone());
            assert_eq!(WaitForSingleObject(handle, 5000), crate::types::WAIT_OBJECT_0);
            CloseHandle(handle);
            assert_eq!(worker.exit_code(), Some(0));
            let object = Box::from_raw(addr as *mut MockUnk);
            assert_eq!(object.released_count.load(Ordering::Acquire), 3);
            assert_eq!(object.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn ole_thread_state_reference_ownership_and_optional_runnable() {
        register_vtable_ptrs(&[
            mock_qi as *const () as usize,
            mock_add_ref as *const () as usize,
            mock_release as *const () as usize,
        ]);
        unsafe {
            let mut object = MockUnk {
                vtbl: &MOCK_VTBL,
                refs: AtomicU32::new(1),
                released_count: AtomicU32::new(0),
            };
            let ptr = std::ptr::addr_of_mut!(object).cast::<c_void>();
            assert_eq!(CoSetState(ptr), S_OK);
            assert_eq!(CoSetState(ptr), S_OK);
            assert_eq!(object.refs.load(Ordering::Acquire), 2);
            let mut odd = [0u8; 10];
            let out = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(CoGetState(out), S_OK);
            assert_eq!(out.read_unaligned(), ptr);
            assert_eq!(com_call_release(ptr), 2);
            std::thread::spawn(|| {
                let mut state = 1usize as *mut c_void;
                assert_eq!(CoGetState(&mut state), S_OK);
                assert!(state.is_null());
            }).join().unwrap();
            assert_eq!(CoSetState(std::ptr::null_mut()), S_OK);
            assert_eq!(object.refs.load(Ordering::Acquire), 1);
            assert_eq!(CoGetState(out), S_OK);
            assert!(out.read_unaligned().is_null());
            assert_eq!(OleRun(ptr), S_OK);
            assert_eq!(OleIsRunning(ptr), TRUE);
            assert_eq!(OleIsRunning(std::ptr::null_mut()), FALSE);
            assert_eq!(OleRun(1usize as *mut c_void), E_POINTER);
            assert_eq!(OleIsRunning(1usize as *mut c_void), FALSE);
            assert_eq!(OleNoteObjectVisible(ptr, TRUE), S_OK);
            assert_eq!(object.refs.load(Ordering::Acquire), 2);
            assert_eq!(OleNoteObjectVisible(ptr, FALSE), S_OK);
            assert_eq!(object.refs.load(Ordering::Acquire), 1);

            let mut guid = [0u8; 17];
            guid[1..].copy_from_slice(&IID_IUNKNOWN_BYTES);
            assert_eq!(IsEqualGUID(guid.as_ptr().add(1), IID_IUNKNOWN_BYTES.as_ptr()), TRUE);
            assert_eq!(IsEqualGUID(guid.as_ptr().add(1), IID_IMALLOC_BYTES.as_ptr()), FALSE);
        }
    }

    #[test]
    fn runnable_interface_dispatch_and_release() {
        use crate::com::{com_add_ref, com_release, qi_helper, ComObj, Guid};
        type Runnable = ComObj<Cell<u32>>;
        unsafe extern "win64" fn qi(
            this: *mut Runnable,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_IRUNNABLE_OBJECT])
        }
        unsafe extern "win64" fn run(this: *mut Runnable, bind: *mut c_void) -> HRESULT {
            if !bind.is_null() {
                return E_INVALIDARG;
            }
            ComObj::inner(this).set(1);
            S_FALSE
        }
        unsafe extern "win64" fn running(this: *mut Runnable) -> BOOL {
            (ComObj::inner(this).get() & 1 != 0) as BOOL
        }
        unsafe extern "win64" fn lock(this: *mut Runnable, set: BOOL, close: BOOL) -> HRESULT {
            ComObj::inner(this).set((set as u32) << 1 | (close as u32) << 2);
            E_FAIL
        }
        unsafe extern "win64" fn contained(this: *mut Runnable, flag: BOOL) -> HRESULT {
            ComObj::inner(this).set((flag as u32) << 3);
            S_OK
        }
        unsafe {
            let vtable = [
                qi as *const () as usize,
                com_add_ref::<Cell<u32>> as *const () as usize,
                com_release::<Cell<u32>> as *const () as usize,
                0,
                run as *const () as usize,
                running as *const () as usize,
                lock as *const () as usize,
                contained as *const () as usize,
            ];
            register_vtable_ptrs(&vtable);
            let object = ComObj::new(vtable.as_ptr(), Cell::new(0u32));
            let ptr = object.cast();
            assert_eq!(OleIsRunning(ptr), FALSE);
            assert_eq!(OleRun(ptr), S_FALSE);
            assert_eq!(OleIsRunning(ptr), TRUE);
            assert_eq!(OleLockRunning(ptr, FALSE, TRUE), E_FAIL);
            assert_eq!(ComObj::inner(object).get(), 4);
            assert_eq!(OleSetContainedObject(ptr, TRUE), S_OK);
            assert_eq!(ComObj::inner(object).get(), 8);
            assert_eq!(com_call_release(ptr), 0);
            let mut missing = vtable;
            missing[4] = 0;
            let object = ComObj::new(missing.as_ptr(), Cell::new(0u32));
            assert_eq!(OleRun(object.cast()), E_NOTIMPL);
            assert_eq!(com_call_release(object.cast()), 0);
        }
    }

    #[test]
    fn ole_save_and_load_picture_via_automation_and_storage_aliases() {
        use crate::com::{com_call_slot, Guid};
        use crate::misc::olepro32::{CLSID_StdPicture, IID_IPersistStream, IID_IPicture};
        unsafe {
            for name in ["WriteClassStm", "ReadClassStm", "CreateILockBytesOnHGlobal", "StgOpenStorage"] {
                assert_eq!(crate::lookup("ole32.dll", name).unwrap(), crate::lookup("coml2.dll", name).unwrap());
            }
            let load = crate::lookup_ordinal("oleaut32.dll", 418).unwrap();
            type Loader = unsafe extern "win64" fn(
                *mut c_void, i32, BOOL, *const Guid, *mut *mut c_void,
            ) -> HRESULT;
            let load: Loader = std::mem::transmute(load);
            let data = b"GIF89a\x60\x00\x30\x00";
            let source = memory_stream(data);
            let mut persist = std::ptr::null_mut();
            assert_eq!(load(source, 0, FALSE, &IID_IPersistStream, &mut persist), S_OK);
            assert_eq!(com_call_release(source), 0);
            let mut stream = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stream), S_OK);
            assert_eq!(OleSaveToStream(persist, stream), S_OK);
            assert_eq!(com_call_release(persist), 0);
            assert_eq!(com_call_slot(stream, 5, 0, 0, 0), S_OK);
            let mut class = Guid::ZERO;
            assert_eq!(crate::misc::coml2::ReadClassStm(stream, &mut class), S_OK);
            assert_eq!(class, CLSID_StdPicture);
            assert_eq!(com_call_slot(stream, 5, 0, 0, 0), S_OK);
            let mut odd = [0u8; 10];
            let out = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
            let iid = IID_IPicture.to_bytes();
            assert_eq!(OleLoadFromStream(stream, iid.as_ptr(), out), S_OK);
            let picture = out.read_unaligned();
            let mut width = 0i32;
            assert_eq!(com_call_slot(picture, 6, std::ptr::addr_of_mut!(width) as u64, 0, 0), S_OK);
            assert_eq!(width, 2540);
            assert_eq!(com_call_release(picture), 0);
            assert!(OleLoadFromStream(stream, iid.as_ptr(), out) < 0);
            assert!(out.read_unaligned().is_null());
            assert_eq!(com_call_release(stream), 0);
        }
    }

    #[test]
    fn istream_hglobal_full_roundtrip() {
        unsafe {
            let mut pstm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut pstm), S_OK);
            assert!(!pstm.is_null());
            let stm = pstm as *mut HGlobalStreamObj;
            let vt = &*(*stm).vtbl;

            // QI for IStream & ISequentialStream & IUnknown
            let mut qi_out: *mut c_void = std::ptr::null_mut();
            assert_eq!((vt.query_interface)(stm, IID_ISTREAM_BYTES.as_ptr(), &mut qi_out), S_OK);
            assert_eq!(qi_out, pstm);
            assert_eq!((vt.release)(stm), 1);

            assert_eq!((vt.query_interface)(stm, IID_ISEQUENTIALSTREAM_BYTES.as_ptr(), &mut qi_out), S_OK);
            assert_eq!((vt.release)(stm), 1);

            // Write payload
            let msg = b"Hello, Win64 IStream!";
            let mut written = 0u32;
            assert_eq!((vt.write)(stm, msg.as_ptr() as *const c_void, msg.len() as u32, &mut written), S_OK);
            assert_eq!(written, msg.len() as u32);

            // Stat reports exact byte size
            let mut stat_buf = [0u8; 80];
            assert_eq!((vt.stat)(stm, stat_buf.as_mut_ptr(), STATFLAG_NONAME), S_OK);
            let st = std::ptr::read_unaligned(stat_buf.as_ptr() as *const STATSTG);
            assert_eq!(st.ty, STGTY_STREAM);
            assert_eq!(st.cb_size, msg.len() as u64);

            // GetHGlobalFromStream returns live HGLOBAL with exact contents
            let mut hglob: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetHGlobalFromStream(pstm, &mut hglob), S_OK);
            assert!(!hglob.is_null());
            assert_eq!(crate::kernel32::memory::GlobalSize(hglob), msg.len());
            let locked = crate::kernel32::memory::GlobalLock(hglob) as *const u8;
            assert_eq!(std::slice::from_raw_parts(locked, msg.len()), msg);
            crate::kernel32::memory::GlobalUnlock(hglob);

            // Seek back to start and Read
            let mut new_pos = 99u64;
            assert_eq!((vt.seek)(stm, 0, STREAM_SEEK_SET, &mut new_pos), S_OK);
            assert_eq!(new_pos, 0);

            let mut buf = [0u8; 32];
            let mut read = 0u32;
            assert_eq!((vt.read)(stm, buf.as_mut_ptr() as *mut c_void, 32, &mut read), S_FALSE);
            assert_eq!(read as usize, msg.len());
            assert_eq!(&buf[..msg.len()], msg);

            // Clone shares backing with independent seek pointer
            assert_eq!((vt.seek)(stm, 7, STREAM_SEEK_SET, &mut new_pos), S_OK);
            let mut cloned_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!((vt.clone)(stm, &mut cloned_ptr), S_OK);
            let cloned = cloned_ptr as *mut HGlobalStreamObj;
            let cvt = &*(*cloned).vtbl;
            let mut tail = [0u8; 14];
            let mut cread = 0u32;
            assert_eq!((cvt.read)(cloned, tail.as_mut_ptr() as *mut c_void, 14, &mut cread), S_OK);
            assert_eq!(&tail, b"Win64 IStream!");

            // CopyTo into a second stream
            let mut dst_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut dst_ptr), S_OK);
            assert_eq!((vt.seek)(stm, 0, STREAM_SEEK_SET, std::ptr::null_mut()), S_OK);
            let (mut cr, mut cw) = (0u64, 0u64);
            assert_eq!((vt.copy_to)(stm, dst_ptr, 100, &mut cr, &mut cw), S_OK);
            assert_eq!(cr, msg.len() as u64);
            assert_eq!(cw, msg.len() as u64);

            // Commit/Revert/LockRegion/UnlockRegion/SetSize
            assert_eq!((vt.commit)(stm, 0), S_OK);
            assert_eq!((vt.revert)(stm), S_OK);
            assert_eq!((vt.lock_region)(stm, 0, 4, 2), STG_E_INVALIDFUNCTION);
            assert_eq!((vt.unlock_region)(stm, 0, 4, 2), STG_E_INVALIDFUNCTION);
            assert_eq!((vt.set_size)(stm, 5), S_OK);
            assert_eq!((vt.stat)(stm, stat_buf.as_mut_ptr(), STATFLAG_NONAME), S_OK);
            assert_eq!(std::ptr::read_unaligned(stat_buf.as_ptr() as *const STATSTG).cb_size, 5);

            // Release all streams
            assert_eq!((cvt.release)(cloned), 0);
            assert_eq!((vt.release)(stm), 0);
            let dst = dst_ptr as *mut HGlobalStreamObj;
            assert_eq!(((*(*dst).vtbl).release)(dst), 0);
            // Invalid stream rejected by GetHGlobalFromStream
            assert_eq!(GetHGlobalFromStream(pstm, &mut hglob), E_INVALIDARG);

            // delete_on_release = FALSE keeps HGLOBAL alive after Release, and seek-past-EOF zero-fills
            let h_keep = crate::kernel32::memory::GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4);
            let mut pkeep: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(h_keep, FALSE, &mut pkeep), S_OK);
            let kstm = pkeep as *mut HGlobalStreamObj;
            let kvt = &*(*kstm).vtbl;
            assert_eq!((kvt.seek)(kstm, 10, STREAM_SEEK_SET, std::ptr::null_mut()), S_OK);
            assert_eq!((kvt.write)(kstm, b"XY".as_ptr() as *const c_void, 2, std::ptr::null_mut()), S_OK);
            let mut h_after: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetHGlobalFromStream(pkeep, &mut h_after), S_OK);
            assert_eq!((kvt.release)(kstm), 0);
            let raw = std::slice::from_raw_parts(crate::kernel32::memory::GlobalLock(h_after) as *const u8, 12);
            assert_eq!(&raw[..10], &[0u8; 10]);
            assert_eq!(&raw[10..12], b"XY");
            crate::kernel32::memory::GlobalUnlock(h_after);
            assert!(crate::kernel32::memory::GlobalFree(h_after).is_null());
        }
    }

    #[test]
    fn propvariant_clear_handles_bstr_unknown_and_vectors() {
        unsafe {
            // VT_BSTR
            let w = crate::strings::to_wide_z("hello bstr");
            let bstr = super::super::oleaut32::SysAllocString(w.as_ptr());
            let mut pv = [0u8; 24];
            std::ptr::write_unaligned(pv.as_mut_ptr() as *mut u16, 8u16); // VT_BSTR
            std::ptr::write_unaligned(pv.as_mut_ptr().add(8) as *mut *mut u16, bstr);
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
            assert_eq!(pv, [0u8; 24]);

            // VT_UNKNOWN releases COM object
            let mut mock = MockUnk {
                vtbl: &MOCK_VTBL,
                refs: AtomicU32::new(2),
                released_count: AtomicU32::new(0),
            };
            std::ptr::write_unaligned(pv.as_mut_ptr() as *mut u16, 13u16); // VT_UNKNOWN
            std::ptr::write_unaligned(pv.as_mut_ptr().add(8) as *mut *mut MockUnk, &mut mock);
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
            assert_eq!(mock.released_count.load(Ordering::Acquire), 1);

            // VT_VECTOR | VT_LPWSTR frees inner elements and array buffer
            let arr = CoTaskMemAlloc(16) as *mut *mut u16;
            let s1 = crate::audio::com::co_wstr("alpha");
            let s2 = crate::audio::com::co_wstr("beta");
            std::ptr::write_unaligned(arr.add(0), s1);
            std::ptr::write_unaligned(arr.add(1), s2);
            std::ptr::write_unaligned(pv.as_mut_ptr() as *mut u16, 0x1000u16 | 31u16);
            std::ptr::write_unaligned(pv.as_mut_ptr().add(8) as *mut u32, 2u32);
            std::ptr::write_unaligned(pv.as_mut_ptr().add(16) as *mut *mut *mut u16, arr);
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
            assert_eq!(pv, [0u8; 24]);
        }
    }

    #[test]
    fn ftm_lock_proxy_dragdrop_stgmedium_and_class_object() {
        const MSHLFLAGS_NORMAL: u32 = 0;
        register_vtable_ptrs(&[
            mock_qi as *const () as usize,
            mock_add_ref as *const () as usize,
            mock_release as *const () as usize,
        ]);
        unsafe {
            // CoSetProxyBlanket
            assert_eq!(
                CoSetProxyBlanket(std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), 0),
                E_INVALIDARG
            );
            let mut mock = MockUnk {
                vtbl: &MOCK_VTBL,
                refs: AtomicU32::new(1),
                released_count: AtomicU32::new(0),
            };
            let mock_ptr = (&mut mock as *mut MockUnk) as *mut c_void;
            assert_eq!(
                CoSetProxyBlanket(mock_ptr, 0, 0, std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), 0),
                E_NOINTERFACE // MockUnk has no IClientSecurity interface.
            );

            // CoLockObjectExternal
            assert_eq!(CoLockObjectExternal(mock_ptr, TRUE, FALSE), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 2);
            assert_eq!(CoLockObjectExternal(mock_ptr, FALSE, TRUE), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);

            // RegisterDragDrop / RevokeDragDrop
            let fake_hwnd = 0x1234_5678usize as HWND;
            assert_eq!(RegisterDragDrop(fake_hwnd, mock_ptr), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 2);
            assert_eq!(RegisterDragDrop(fake_hwnd, mock_ptr), DRAGDROP_E_ALREADYREGISTERED);
            assert_eq!(RevokeDragDrop(fake_hwnd), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
            assert_eq!(RevokeDragDrop(fake_hwnd), DRAGDROP_E_NOTREGISTERED);

            // CoCreateFreeThreadedMarshaler marshal/unmarshal roundtrip through IStream
            let mut ftm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(std::ptr::null_mut(), &mut ftm), S_OK);
            let mut imarshal: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ftm, IID_IMARSHAL_BYTES.as_ptr(), &mut imarshal), S_OK);
            let mvt = &*(*(imarshal as *const *const IMarshalVtbl));
            let mut size = 0;
            assert_eq!((mvt.get_marshal_size_max)(
                imarshal, IID_IUNKNOWN_BYTES.as_ptr(), mock_ptr,
                3, std::ptr::null_mut(), MSHLFLAGS_NORMAL, &mut size,
            ), S_OK);
            assert_eq!(size, 28);

            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stm), S_OK);
            assert_eq!(
                (mvt.marshal_interface)(
                    imarshal,
                    stm,
                    IID_IUNKNOWN_BYTES.as_ptr(),
                    mock_ptr,
                    3,
                    std::ptr::null_mut(),
                    MSHLFLAGS_NORMAL
                ),
                S_OK
            );
            assert_eq!(mock.refs.load(Ordering::Acquire), 2);
            // Rewind stream and unmarshal
            let stm_obj = stm as *mut HGlobalStreamObj;
            assert_eq!(((*(*stm_obj).vtbl).seek)(stm_obj, 0, STREAM_SEEK_SET, std::ptr::null_mut()), S_OK);
            let mut unmarshaled: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (mvt.unmarshal_interface)(imarshal, stm, IID_IUNKNOWN_BYTES.as_ptr(), &mut unmarshaled),
                S_OK
            );
            assert_eq!(unmarshaled, mock_ptr);
            assert_eq!(mock.refs.load(Ordering::Acquire), 2); // QI added 1, normal unmarshal released 1
            com_call_release(unmarshaled);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
            com_call_release(imarshal);
            com_call_release(ftm);

            // ReleaseStgMedium with TYMED_ISTREAM & TYMED_HGLOBAL & pUnkForRelease
            let mut med = [0u8; 24];
            std::ptr::write_unaligned(med.as_mut_ptr() as *mut u32, TYMED_ISTREAM);
            std::ptr::write_unaligned(med.as_mut_ptr().add(8) as *mut *mut c_void, stm);
            ReleaseStgMedium(med.as_mut_ptr() as *mut c_void);
            assert_eq!(std::ptr::read_unaligned(med.as_ptr() as *const u32), TYMED_NULL);

            let h = crate::kernel32::memory::GlobalAlloc(GMEM_MOVEABLE, 32);
            std::ptr::write_unaligned(med.as_mut_ptr() as *mut u32, TYMED_HGLOBAL);
            std::ptr::write_unaligned(med.as_mut_ptr().add(8) as *mut *mut c_void, h);
            ReleaseStgMedium(med.as_mut_ptr() as *mut c_void);
            assert_eq!(std::ptr::read_unaligned(med.as_ptr() as *const u32), TYMED_NULL);

            com_call_add_ref(mock_ptr);
            std::ptr::write_unaligned(med.as_mut_ptr() as *mut u32, TYMED_HGLOBAL);
            std::ptr::write_unaligned(med.as_mut_ptr().add(16) as *mut *mut c_void, mock_ptr);
            ReleaseStgMedium(med.as_mut_ptr() as *mut c_void);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);

            // Both pointers carry their own reference, even for the same object.
            for ty in [TYMED_ISTREAM, TYMED_ISTORAGE] {
                let mut guarded = [0xa5u8; 26];
                let p = guarded.as_mut_ptr().add(1);
                com_call_add_ref(mock_ptr);
                com_call_add_ref(mock_ptr);
                p.cast::<u32>().write_unaligned(ty);
                p.add(8).cast::<*mut c_void>().write_unaligned(mock_ptr);
                p.add(16).cast::<*mut c_void>().write_unaligned(mock_ptr);
                ReleaseStgMedium(p.cast());
                assert_eq!(mock.refs.load(Ordering::Acquire), 1);
                assert_eq!(p.cast::<u32>().read_unaligned(), TYMED_NULL);
                assert_eq!(p.add(8).cast::<usize>().read_unaligned(), 0);
                assert_eq!(p.add(16).cast::<usize>().read_unaligned(), 0);
                assert_eq!((guarded[0], guarded[25]), (0xa5, 0xa5));
                ReleaseStgMedium(p.cast());
                assert_eq!(mock.refs.load(Ordering::Acquire), 1);
            }

            // Reject an invalid stream without skipping a valid owner, and
            // vice versa. The outer Release remains last after reentry.
            for (data, owner) in [(1usize as *mut c_void, mock_ptr), (mock_ptr, 1usize as *mut c_void)] {
                com_call_add_ref(mock_ptr);
                med.as_mut_ptr().cast::<u32>().write_unaligned(TYMED_ISTORAGE);
                med.as_mut_ptr().add(8).cast::<*mut c_void>().write_unaligned(data);
                med.as_mut_ptr().add(16).cast::<*mut c_void>().write_unaligned(owner);
                ReleaseStgMedium(med.as_mut_ptr().cast());
                assert_eq!(mock.refs.load(Ordering::Acquire), 1);
                assert_eq!(med.as_ptr().cast::<u32>().read_unaligned(), TYMED_NULL);
            }

            // Aggregated CoCreateFreeThreadedMarshaler delegates IMarshal refcounting to outer
            let mut agg_ftm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoCreateFreeThreadedMarshaler(mock_ptr, &mut agg_ftm), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
            let mut agg_m: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(agg_ftm, IID_IMARSHAL_BYTES.as_ptr(), &mut agg_m), S_OK);
            assert_eq!(mock.refs.load(Ordering::Acquire), 2);
            assert_eq!(com_call_add_ref(agg_m), 3);
            assert_eq!(com_call_release(agg_m), 2);
            assert_eq!(com_call_release(agg_m), 1);
            assert_eq!(com_call_release(agg_ftm), 0);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);

            // ReleaseStgMedium with TYMED_FILE deletes the file and frees its path string
            let tmp_dir = std::env::temp_dir().join(format!("win32_ole32_stg_{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp_file = tmp_dir.join("medium.tmp");
            std::fs::write(&tmp_file, b"temp").unwrap();
            crate::path::add_mount("O:\\StgTest", &tmp_dir);
            let w_path = crate::audio::com::co_wstr("O:\\StgTest\\medium.tmp");
            std::ptr::write_unaligned(med.as_mut_ptr() as *mut u32, TYMED_FILE);
            std::ptr::write_unaligned(med.as_mut_ptr().add(8) as *mut *mut u16, w_path);
            std::ptr::write_unaligned(med.as_mut_ptr().add(16) as *mut usize, 0);
            ReleaseStgMedium(med.as_mut_ptr() as *mut c_void);
            assert!(!tmp_file.exists());
            let _ = std::fs::remove_dir_all(&tmp_dir);

            // CoGetClassObject returns real IClassFactory for CLSID_MMDeviceEnumerator
            let mut cf_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CoGetClassObject(
                    CLSID_MMDEVICEENUMERATOR_BYTES.as_ptr(),
                    1,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf_ptr
                ),
                S_OK
            );
            let cf = cf_ptr as *mut ClassFactoryObj;
            let cfvt = &*(*cf).vtbl;
            assert_eq!((cfvt.lock_server)(cf, TRUE), S_OK);
            assert_eq!((cfvt.lock_server)(cf, FALSE), S_OK);
            let mut mmdev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (cfvt.create_instance)(cf, std::ptr::null_mut(), IID_IUNKNOWN_BYTES.as_ptr(), &mut mmdev),
                S_OK
            );
            assert!(!mmdev.is_null());
            com_call_release(mmdev);
            assert_eq!((cfvt.release)(cf), 0);
        }
    }

    #[test]
    fn co_register_class_object_get_create_and_revoke_with_guest_factory() {
        const CLSID_APP_WIDGET: crate::com::Guid =
            crate::com::guid("55aa1122-3344-5566-7788-99aabbccdd01");
        const IID_APP_WIDGET: crate::com::Guid =
            crate::com::guid("55aa1122-3344-5566-7788-99aabbccdd02");
        const IID_UNSUPPORTED: crate::com::Guid =
            crate::com::guid("55aa1122-3344-5566-7788-99aabbccdd99");

        #[repr(C)]
        struct GuestWidget {
            vtbl: *const usize,
            refs: AtomicU32,
            magic: u32,
        }

        unsafe extern "win64" fn widget_qi(
            this: *mut GuestWidget,
            riid: *const crate::com::Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            crate::com::write_null_out(ppv);
            let Some(g) = crate::com::read_guid(riid) else {
                return E_INVALIDARG;
            };
            if g == crate::com::IID_IUnknown || g == IID_APP_WIDGET {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn widget_add_ref(this: *mut GuestWidget) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn widget_release(this: *mut GuestWidget) -> u32 {
            let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if rem == 0 {
                drop(Box::from_raw(this));
            }
            rem
        }
        fn widget_vtbl() -> *const usize {
            static VT: std::sync::OnceLock<[usize; 3]> = std::sync::OnceLock::new();
            VT.get_or_init(|| {
                [
                    widget_qi as *const () as usize,
                    widget_add_ref as *const () as usize,
                    widget_release as *const () as usize,
                ]
            })
            .as_ptr()
        }

        #[repr(C)]
        struct GuestFactory {
            vtbl: *const usize,
            refs: AtomicU32,
            created_count: AtomicU32,
        }

        unsafe extern "win64" fn gf_qi(
            this: *mut GuestFactory,
            riid: *const crate::com::Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            crate::com::write_null_out(ppv);
            let Some(g) = crate::com::read_guid(riid) else {
                return E_INVALIDARG;
            };
            if g == crate::com::IID_IUnknown || g == crate::com::IID_IClassFactory {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn gf_add_ref(this: *mut GuestFactory) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn gf_release(this: *mut GuestFactory) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }
        unsafe extern "win64" fn gf_create_instance(
            this: *mut GuestFactory,
            outer: *mut c_void,
            riid: *const crate::com::Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if !outer.is_null() {
                return CLASS_E_NOAGGREGATION;
            }
            (*this).created_count.fetch_add(1, Ordering::AcqRel);
            let w = Box::into_raw(Box::new(GuestWidget {
                vtbl: widget_vtbl(),
                refs: AtomicU32::new(1),
                magic: 0x1337,
            }));
            let hr = widget_qi(w, riid, ppv);
            widget_release(w);
            hr
        }
        unsafe extern "win64" fn gf_lock_server(_this: *mut GuestFactory, _lock: BOOL) -> HRESULT {
            S_OK
        }

        let gf_vtbl: [usize; 5] = [
            gf_qi as *const () as usize,
            gf_add_ref as *const () as usize,
            gf_release as *const () as usize,
            gf_create_instance as *const () as usize,
            gf_lock_server as *const () as usize,
        ];
        let mut gf = GuestFactory {
            vtbl: gf_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            created_count: AtomicU32::new(0),
        };
        let gf_ptr = (&mut gf as *mut GuestFactory) as *mut c_void;
        let clsid_bytes = CLSID_APP_WIDGET.to_bytes();
        let iid_widget_bytes = IID_APP_WIDGET.to_bytes();
        let iid_bad_bytes = IID_UNSUPPORTED.to_bytes();

        unsafe {
            // Before registration -> REGDB_E_CLASSNOTREG.
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CoCreateInstance(clsid_bytes.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid_widget_bytes.as_ptr(), &mut obj),
                REGDB_E_CLASSNOTREG
            );

            // Register guest factory -> AddRef increments 1 -> 2.
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(clsid_bytes.as_ptr(), gf_ptr, CLSCTX_INPROC_SERVER, 1, &mut cookie),
                S_OK
            );
            assert_ne!(cookie, 0);
            assert_eq!(gf.refs.load(Ordering::Acquire), 2);

            // CoGetClassObject returns guest IClassFactory and rejects unsupported IID with E_NOINTERFACE.
            let mut got_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CoGetClassObject(clsid_bytes.as_ptr(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), IID_ICLASSFACTORY_BYTES.as_ptr(), &mut got_cf),
                S_OK
            );
            assert_eq!(got_cf, gf_ptr);
            assert_eq!(gf.refs.load(Ordering::Acquire), 3);
            com_call_release(got_cf);
            assert_eq!(gf.refs.load(Ordering::Acquire), 2);

            assert_eq!(
                CoGetClassObject(clsid_bytes.as_ptr(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), iid_bad_bytes.as_ptr(), &mut got_cf),
                E_NOINTERFACE
            );

            // CoCreateInstance invokes guest IClassFactory::CreateInstance via call_guest8.
            assert_eq!(
                CoCreateInstance(clsid_bytes.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid_widget_bytes.as_ptr(), &mut obj),
                S_OK
            );
            assert!(!obj.is_null());
            assert_eq!((*(obj as *const GuestWidget)).magic, 0x1337);
            assert_eq!(gf.created_count.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(obj), 0);

            // Unsupported IID on CoCreateInstance -> E_NOINTERFACE.
            assert_eq!(
                CoCreateInstance(clsid_bytes.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid_bad_bytes.as_ptr(), &mut obj),
                E_NOINTERFACE
            );

            // Revoke releases factory ref (2 -> 1) and makes class unregistered again.
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(gf.refs.load(Ordering::Acquire), 1);
            assert_eq!(CoRevokeClassObject(cookie), E_INVALIDARG);
            assert_eq!(
                CoCreateInstance(clsid_bytes.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid_widget_bytes.as_ptr(), &mut obj),
                REGDB_E_CLASSNOTREG
            );
        }
    }

    #[test]
    fn winrt_activation_property_value_uri_custom_factory_and_unregistered_rejection() {
        unsafe {
            // 1. Unavailable WinRT class strictly returns REGDB_E_CLASSNOTREG.
            let missing_id = rust_to_hstring("Windows.System.NonExistentRuntimeClass").unwrap();
            let act_iid = crate::com::IID_IActivationFactory.to_bytes();
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(missing_id, act_iid.as_ptr(), &mut out), REGDB_E_CLASSNOTREG);
            assert!(out.is_null());
            assert_eq!(RoActivateInstance(missing_id, &mut out), REGDB_E_CLASSNOTREG);
            WindowsDeleteString(missing_id);

            // 2. Real Windows.Foundation.PropertyValue activation + IInspectable + IPropertyValue.
            let pv_class = rust_to_hstring("Windows.Foundation.PropertyValue").unwrap();
            let pvs_iid = crate::com::IID_IPropertyValueStatics.to_bytes();
            let mut pvs: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(pv_class, pvs_iid.as_ptr(), &mut pvs), S_OK);
            assert!(!pvs.is_null());

            // Unsupported IID on real WinRT class -> E_NOINTERFACE.
            let bad_iid = crate::com::guid("deadbeef-1111-2222-3333-444444444444").to_bytes();
            let mut bad_out: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(pv_class, bad_iid.as_ptr(), &mut bad_out), E_NOINTERFACE);

            // Create Int32 PropertyValue via typed COM slot 10 (CreateInt32).
            let mut pv_i32: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    10,
                    &[(-42i32) as i64 as u64, &mut pv_i32 as *mut *mut c_void as u64]
                ),
                S_OK
            );
            assert!(!pv_i32.is_null());
            let mut ptype = 0i32;
            let mut is_num = 0u8;
            let mut got_i32 = 0i32;
            assert_eq!(
                crate::com::com_invoke_hresult(pv_i32, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]),
                S_OK
            );
            assert_eq!(ptype, WinRtPropertyType::Int32 as i32);
            assert_eq!(
                crate::com::com_invoke_hresult(pv_i32, &crate::com::IID_IPropertyValue, 7, &[&mut is_num as *mut u8 as u64]),
                S_OK
            );
            assert_eq!(is_num, 1);
            assert_eq!(
                crate::com::com_invoke_hresult(pv_i32, &crate::com::IID_IPropertyValue, 11, &[&mut got_i32 as *mut i32 as u64]),
                S_OK
            );
            assert_eq!(got_i32, -42);

            // Verify IInspectable::GetRuntimeClassName & GetTrustLevel & GetIids.
            let mut rcn: usize = 0;
            assert_eq!(
                crate::com::com_invoke_hresult(pv_i32, &crate::com::IID_IInspectable, 4, &[&mut rcn as *mut usize as u64]),
                S_OK
            );
            assert_eq!(hstring_to_rust(rcn), "Windows.Foundation.PropertyValue");
            WindowsDeleteString(rcn);

            let mut trust = -1i32;
            assert_eq!(
                crate::com::com_invoke_hresult(pv_i32, &crate::com::IID_IInspectable, 5, &[&mut trust as *mut i32 as u64]),
                S_OK
            );
            assert_eq!(trust, TRUST_LEVEL_BASE);

            let mut iid_cnt = 0u32;
            let mut iid_arr: *mut crate::com::Guid = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pv_i32,
                    &crate::com::IID_IInspectable,
                    3,
                    &[&mut iid_cnt as *mut u32 as u64, &mut iid_arr as *mut *mut crate::com::Guid as u64]
                ),
                S_OK
            );
            assert_eq!(iid_cnt, 1);
            assert_eq!(std::ptr::read_unaligned(iid_arr), crate::com::IID_IPropertyValue);
            CoTaskMemFree(iid_arr as *mut c_void);

            // Create String PropertyValue via slot 18.
            let hello = rust_to_hstring("WinRT works").unwrap();
            let mut pv_str: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    18,
                    &[hello as u64, &mut pv_str as *mut *mut c_void as u64]
                ),
                S_OK
            );
            let mut got_hstr: usize = 0;
            assert_eq!(
                crate::com::com_invoke_hresult(pv_str, &crate::com::IID_IPropertyValue, 19, &[&mut got_hstr as *mut usize as u64]),
                S_OK
            );
            assert_eq!(hstring_to_rust(got_hstr), "WinRT works");
            assert_eq!(WindowsGetStringLen(got_hstr), 11);
            assert_eq!(WindowsIsStringEmpty(got_hstr), FALSE);
            WindowsDeleteString(got_hstr);
            WindowsDeleteString(hello);
            assert_eq!(com_call_release(pv_str), 0);
            assert_eq!(com_call_release(pv_i32), 0);
            assert_eq!(com_call_release(pvs), 0);
            WindowsDeleteString(pv_class);

            // 3. Real Windows.Foundation.Uri activation & RFC 3986 parsing.
            let uri_class = rust_to_hstring("Windows.Foundation.Uri").unwrap();
            let urif_iid = crate::com::IID_IUriRuntimeClassFactory.to_bytes();
            let mut urif: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(uri_class, urif_iid.as_ptr(), &mut urif), S_OK);
            let raw_uri = rust_to_hstring("https://example.com:8443/api/v1/doc.json?ok=1#top").unwrap();
            let mut uri_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    urif,
                    &crate::com::IID_IUriRuntimeClassFactory,
                    6, // CreateUri
                    &[raw_uri as u64, &mut uri_obj as *mut *mut c_void as u64]
                ),
                S_OK
            );
            let mut scheme_h: usize = 0;
            let mut host_h: usize = 0;
            let mut path_h: usize = 0;
            let mut ext_h: usize = 0;
            let mut port = 0i32;
            assert_eq!(crate::com::com_invoke_hresult(uri_obj, &crate::com::IID_IUriRuntimeClass, 17, &[&mut scheme_h as *mut usize as u64]), S_OK);
            assert_eq!(crate::com::com_invoke_hresult(uri_obj, &crate::com::IID_IUriRuntimeClass, 11, &[&mut host_h as *mut usize as u64]), S_OK);
            assert_eq!(crate::com::com_invoke_hresult(uri_obj, &crate::com::IID_IUriRuntimeClass, 13, &[&mut path_h as *mut usize as u64]), S_OK);
            assert_eq!(crate::com::com_invoke_hresult(uri_obj, &crate::com::IID_IUriRuntimeClass, 9, &[&mut ext_h as *mut usize as u64]), S_OK);
            assert_eq!(crate::com::com_invoke_hresult(uri_obj, &crate::com::IID_IUriRuntimeClass, 19, &[&mut port as *mut i32 as u64]), S_OK);
            assert_eq!(hstring_to_rust(scheme_h), "https");
            assert_eq!(hstring_to_rust(host_h), "example.com");
            assert_eq!(hstring_to_rust(path_h), "/api/v1/doc.json");
            assert_eq!(hstring_to_rust(ext_h), ".json");
            assert_eq!(port, 8443);
            for h in [scheme_h, host_h, path_h, ext_h, raw_uri, uri_class] {
                WindowsDeleteString(h);
            }
            assert_eq!(com_call_release(uri_obj), 0);
            assert_eq!(com_call_release(urif), 0);

            // 4. Custom registered WinRT activation factory exercised through RoActivateInstance.
            struct CustomActInner;
            unsafe extern "win64" fn custom_act_qi(
                this: *mut crate::com::ComObj<CustomActInner>,
                riid: *const crate::com::Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                crate::com::qi_helper(
                    this,
                    riid,
                    ppv,
                    &[crate::com::IID_IInspectable, crate::com::IID_IActivationFactory],
                )
            }
            unsafe extern "win64" fn custom_act_activate(
                _this: *mut crate::com::ComObj<CustomActInner>,
                out: *mut *mut c_void,
            ) -> HRESULT {
                std::ptr::write_unaligned(out, new_prop_val(PropValData::UInt32(9001)));
                S_OK
            }
            let custom_vtbl: [usize; 7] = [
                custom_act_qi as *const () as usize,
                crate::com::com_add_ref::<CustomActInner> as *const () as usize,
                crate::com::com_release::<CustomActInner> as *const () as usize,
                pvf_get_iids as *const () as usize,
                pvf_get_runtime_class_name as *const () as usize,
                pvf_get_trust_level as *const () as usize,
                custom_act_activate as *const () as usize,
            ];
            let cf_raw = crate::com::ComObj::new(custom_vtbl.as_ptr(), CustomActInner) as *mut c_void;
            register_winrt_activation_factory(
                "Test.Custom.Activatable",
                crate::com::ComPtr::from_raw(cf_raw).unwrap(),
            );
            let cname = rust_to_hstring("Test.Custom.Activatable").unwrap();
            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoActivateInstance(cname, &mut inst), S_OK);
            assert!(!inst.is_null());
            let mut got_u32 = 0u32;
            assert_eq!(
                crate::com::com_invoke_hresult(inst, &crate::com::IID_IPropertyValue, 12, &[&mut got_u32 as *mut u32 as u64]),
                S_OK
            );
            assert_eq!(got_u32, 9001);
            assert_eq!(com_call_release(inst), 0);
            WindowsDeleteString(cname);
            unregister_winrt_activation_factory("Test.Custom.Activatable");
        }
    }

    #[test]
    fn winrt_property_value_and_statics_complete_vtable_abi_order_and_final_slots() {
        unsafe {
            // Verify full WinMD ABI method order & count (6 IInspectable + 39 own = 45 slots each).
            let pv_desc = crate::com::lookup_interface(&crate::com::IID_IPropertyValue)
                .expect("IPropertyValue descriptor must be registered");
            let pvs_desc = crate::com::lookup_interface(&crate::com::IID_IPropertyValueStatics)
                .expect("IPropertyValueStatics descriptor must be registered");
            let expected_pv = [
                "get_Type",
                "get_IsNumericScalar",
                "GetUInt8",
                "GetInt16",
                "GetUInt16",
                "GetInt32",
                "GetUInt32",
                "GetInt64",
                "GetUInt64",
                "GetSingle",
                "GetDouble",
                "GetChar16",
                "GetBoolean",
                "GetString",
                "GetGuid",
                "GetDateTime",
                "GetTimeSpan",
                "GetPoint",
                "GetSize",
                "GetRect",
                "GetUInt8Array",
                "GetInt16Array",
                "GetUInt16Array",
                "GetInt32Array",
                "GetUInt32Array",
                "GetInt64Array",
                "GetUInt64Array",
                "GetSingleArray",
                "GetDoubleArray",
                "GetChar16Array",
                "GetBooleanArray",
                "GetStringArray",
                "GetInspectableArray",
                "GetGuidArray",
                "GetDateTimeArray",
                "GetTimeSpanArray",
                "GetPointArray",
                "GetSizeArray",
                "GetRectArray",
            ];
            let expected_pvs = [
                "CreateEmpty",
                "CreateUInt8",
                "CreateInt16",
                "CreateUInt16",
                "CreateInt32",
                "CreateUInt32",
                "CreateInt64",
                "CreateUInt64",
                "CreateSingle",
                "CreateDouble",
                "CreateChar16",
                "CreateBoolean",
                "CreateString",
                "CreateInspectable",
                "CreateGuid",
                "CreateDateTime",
                "CreateTimeSpan",
                "CreatePoint",
                "CreateSize",
                "CreateRect",
                "CreateUInt8Array",
                "CreateInt16Array",
                "CreateUInt16Array",
                "CreateInt32Array",
                "CreateUInt32Array",
                "CreateInt64Array",
                "CreateUInt64Array",
                "CreateSingleArray",
                "CreateDoubleArray",
                "CreateChar16Array",
                "CreateBooleanArray",
                "CreateStringArray",
                "CreateInspectableArray",
                "CreateGuidArray",
                "CreateDateTimeArray",
                "CreateTimeSpanArray",
                "CreatePointArray",
                "CreateSizeArray",
                "CreateRectArray",
            ];
            assert_eq!(pv_desc.slots.len(), 39);
            assert_eq!(pvs_desc.slots.len(), 39);
            for (i, &name) in expected_pv.iter().enumerate() {
                assert_eq!(pv_desc.slots[i].slot, 6 + i);
                assert_eq!(pv_desc.slots[i].name, name);
            }
            for (i, &name) in expected_pvs.iter().enumerate() {
                assert_eq!(pvs_desc.slots[i].slot, 6 + i);
                assert_eq!(pvs_desc.slots[i].name, name);
            }

            // Activate Windows.Foundation.PropertyValue as IActivationFactory, then QI to IPropertyValueStatics.
            let pv_class = rust_to_hstring("Windows.Foundation.PropertyValue").unwrap();
            let act_iid = crate::com::IID_IActivationFactory.to_bytes();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(pv_class, act_iid.as_ptr(), &mut factory), S_OK);
            assert!(!factory.is_null());

            let mut pvs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    factory,
                    &crate::com::IID_IUnknown,
                    0, // QueryInterface
                    &[
                        &crate::com::IID_IPropertyValueStatics as *const crate::com::Guid as u64,
                        &mut pvs as *mut *mut c_void as u64,
                    ],
                ),
                S_OK
            );
            assert!(!pvs.is_null());

            // Verify all 45 vtable slots on IPropertyValueStatics are populated and non-null.
            let pvs_vtbl_ptr = *(pvs as *const *const usize);
            for slot in 0..45usize {
                assert_ne!(
                    *pvs_vtbl_ptr.add(slot),
                    0,
                    "IPropertyValueStatics vtable slot {slot} must be populated"
                );
            }

            // Create a boxed Int32 via slot 10 and QI it to IPropertyValue.
            let mut pv_unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    10,
                    &[1234u64, &mut pv_unk as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut pv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pv_unk,
                    &crate::com::IID_IUnknown,
                    0,
                    &[
                        &crate::com::IID_IPropertyValue as *const crate::com::Guid as u64,
                        &mut pv as *mut *mut c_void as u64,
                    ],
                ),
                S_OK
            );
            assert!(!pv.is_null());

            // Verify all 45 vtable slots on IPropertyValue are populated and non-null.
            let pv_vtbl_ptr = *(pv as *const *const usize);
            for slot in 0..45usize {
                assert_ne!(
                    *pv_vtbl_ptr.add(slot),
                    0,
                    "IPropertyValue vtable slot {slot} must be populated"
                );
            }

            // Existing scalar getter (slot 11: GetInt32) remains intact.
            let mut got_i32 = 0i32;
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pv,
                    &crate::com::IID_IPropertyValue,
                    11,
                    &[&mut got_i32 as *mut i32 as u64],
                ),
                S_OK
            );
            assert_eq!(got_i32, 1234);

            // Exercise struct getters on a mismatched Int32 PropertyValue -> TYPE_E_TYPEMISMATCH.
            let mut dt = 0x1122_3344_5566_7788i64;
            assert_eq!(
                crate::com::com_invoke_hresult(pv, &crate::com::IID_IPropertyValue, 21, &[&mut dt as *mut i64 as u64]),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(dt, 0);
            assert_eq!(
                crate::com::com_invoke_hresult(pv, &crate::com::IID_IPropertyValue, 21, &[0]),
                E_POINTER
            );

            let mut rect = [1.0f32, 2.0, 3.0, 4.0];
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pv,
                    &crate::com::IID_IPropertyValue,
                    25, // GetRect
                    &[&mut rect as *mut [f32; 4] as u64],
                ),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(rect, [0.0; 4]);

            // Exercise array getters on mismatched Int32 PropertyValue -> TYPE_E_TYPEMISMATCH.
            for slot in [26usize, 37, 38, 39, 42, 43, 44] {
                let mut len = 0xCAFE_BABEu32;
                let mut ptr = 0xDEAD_BEEFusize as *mut c_void;
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        pv,
                        &crate::com::IID_IPropertyValue,
                        slot,
                        &[&mut len as *mut u32 as u64, &mut ptr as *mut *mut c_void as u64],
                    ),
                    TYPE_E_TYPEMISMATCH,
                    "IPropertyValue slot {slot} should return TYPE_E_TYPEMISMATCH for Int32"
                );
                assert_eq!(len, 0, "IPropertyValue slot {slot} must zero out_len");
                assert!(ptr.is_null(), "IPropertyValue slot {slot} must null out_ptr");

                // Null out_ptr must still zero out_len and return E_POINTER.
                len = 99;
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        pv,
                        &crate::com::IID_IPropertyValue,
                        slot,
                        &[&mut len as *mut u32 as u64, 0],
                    ),
                    E_POINTER
                );
                assert_eq!(len, 0);
            }

            // Round-trip DateTime (slot 21), TimeSpan (22), Point (23), Size (24), Rect (25).
            let mut created = std::ptr::null_mut::<c_void>();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    21, // CreateDateTime
                    &[133_000_000_000_000_000i64 as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut ptype = 0i32;
            let mut is_num = 1u8;
            let mut got_dt = 0i64;
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::DateTime as i32);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 7, &[&mut is_num as *mut u8 as u64]), S_OK);
            assert_eq!(is_num, 0);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 21, &[&mut got_dt as *mut i64 as u64]), S_OK);
            assert_eq!(got_dt, 133_000_000_000_000_000);
            assert_eq!(com_call_release(created), 0);

            created = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    22, // CreateTimeSpan
                    &[(-5_000_000i64) as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut got_ts = 0i64;
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::TimeSpan as i32);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 22, &[&mut got_ts as *mut i64 as u64]), S_OK);
            assert_eq!(got_ts, -5_000_000);
            assert_eq!(com_call_release(created), 0);

            created = std::ptr::null_mut();
            let pt_bits = (1.5f32.to_bits() as u64) | ((2.25f32.to_bits() as u64) << 32);
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    23, // CreatePoint
                    &[pt_bits, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut got_pt = [0.0f32; 2];
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::Point as i32);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 23, &[&mut got_pt as *mut [f32; 2] as u64]), S_OK);
            assert_eq!(got_pt, [1.5, 2.25]);
            assert_eq!(com_call_release(created), 0);

            created = std::ptr::null_mut();
            let sz_bits = (640.0f32.to_bits() as u64) | ((480.0f32.to_bits() as u64) << 32);
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    24, // CreateSize
                    &[sz_bits, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut got_sz = [0.0f32; 2];
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::Size as i32);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 24, &[&mut got_sz as *mut [f32; 2] as u64]), S_OK);
            assert_eq!(got_sz, [640.0, 480.0]);
            assert_eq!(com_call_release(created), 0);

            created = std::ptr::null_mut();
            let sample_rect = [10.0f32, 20.0, 100.0, 200.0];
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    25, // CreateRect
                    &[&sample_rect as *const [f32; 4] as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            let mut got_rect = [0.0f32; 4];
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::Rect as i32);
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 25, &[&mut got_rect as *mut [f32; 4] as u64]), S_OK);
            assert_eq!(got_rect, sample_rect);
            assert_eq!(com_call_release(created), 0);

            // CreateRect with null rect pointer returns E_POINTER and nulls out-param.
            created = 0xDEAD_BEEFusize as *mut c_void;
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    25,
                    &[0, &mut created as *mut *mut c_void as u64],
                ),
                E_POINTER
            );
            assert!(created.is_null());

            // Error validation on array creators: null data with len > 0 or null out-param -> E_POINTER.
            for slot in [26usize, 37, 38, 39, 42, 43, 44] {
                created = 0xDEAD_BEEFusize as *mut c_void;
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        pvs,
                        &crate::com::IID_IPropertyValueStatics,
                        slot,
                        &[2, 0, &mut created as *mut *mut c_void as u64],
                    ),
                    E_POINTER
                );
                assert!(created.is_null());
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        pvs,
                        &crate::com::IID_IPropertyValueStatics,
                        slot,
                        &[0, 0, 0],
                    ),
                    E_POINTER
                );
            }

            // Round-trip Int32Array (slot 29), BooleanArray (36), StringArray (37), InspectableArray (38), RectArray (44).
            let i32s = [7i32, -42, 1024];
            created = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    29, // CreateInt32Array
                    &[i32s.len() as u64, i32s.as_ptr() as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(crate::com::com_invoke_hresult(created, &crate::com::IID_IPropertyValue, 6, &[&mut ptype as *mut i32 as u64]), S_OK);
            assert_eq!(ptype, WinRtPropertyType::Int32Array as i32);
            let mut out_len = 0u32;
            let mut out_ptr = std::ptr::null_mut::<c_void>();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    created,
                    &crate::com::IID_IPropertyValue,
                    29, // GetInt32Array
                    &[&mut out_len as *mut u32 as u64, &mut out_ptr as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(out_len, 3);
            assert_eq!(std::slice::from_raw_parts(out_ptr as *const i32, 3), &i32s);
            CoTaskMemFree(out_ptr);
            assert_eq!(com_call_release(created), 0);

            let raw_bools = [0u8, 5u8, 1u8];
            created = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    36, // CreateBooleanArray
                    &[raw_bools.len() as u64, raw_bools.as_ptr() as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(
                crate::com::com_invoke_hresult(
                    created,
                    &crate::com::IID_IPropertyValue,
                    36, // GetBooleanArray
                    &[&mut out_len as *mut u32 as u64, &mut out_ptr as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(out_len, 3);
            assert_eq!(std::slice::from_raw_parts(out_ptr as *const u8, 3), &[0, 1, 1]);
            CoTaskMemFree(out_ptr);
            assert_eq!(com_call_release(created), 0);

            let h1 = rust_to_hstring("alpha").unwrap();
            let h2 = rust_to_hstring("").unwrap();
            let h3 = rust_to_hstring("omega").unwrap();
            let hstrs = [h1, h2, h3];
            created = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    37, // CreateStringArray
                    &[hstrs.len() as u64, hstrs.as_ptr() as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            WindowsDeleteString(h1);
            WindowsDeleteString(h2);
            WindowsDeleteString(h3);
            assert_eq!(
                crate::com::com_invoke_hresult(
                    created,
                    &crate::com::IID_IPropertyValue,
                    37, // GetStringArray
                    &[&mut out_len as *mut u32 as u64, &mut out_ptr as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(out_len, 3);
            let got_hs = std::slice::from_raw_parts(out_ptr as *const usize, 3);
            assert_eq!(hstring_to_rust(got_hs[0]), "alpha");
            assert_eq!(hstring_to_rust(got_hs[1]), "");
            assert_eq!(hstring_to_rust(got_hs[2]), "omega");
            for &h in got_hs {
                WindowsDeleteString(h);
            }
            CoTaskMemFree(out_ptr);
            assert_eq!(com_call_release(created), 0);

            // InspectableArray retains COM elements and AddRefs copies on GetInspectableArray.
            let elem_arr = [pv, std::ptr::null_mut()];
            created = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    pvs,
                    &crate::com::IID_IPropertyValueStatics,
                    38, // CreateInspectableArray
                    &[elem_arr.len() as u64, elem_arr.as_ptr() as u64, &mut created as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(
                crate::com::com_invoke_hresult(
                    created,
                    &crate::com::IID_IPropertyValue,
                    38, // GetInspectableArray
                    &[&mut out_len as *mut u32 as u64, &mut out_ptr as *mut *mut c_void as u64],
                ),
                S_OK
            );
            assert_eq!(out_len, 2);
            let got_insps = std::slice::from_raw_parts(out_ptr as *const *mut c_void, 2);
            assert_eq!(got_insps[0], pv);
            assert!(got_insps[1].is_null());
            let _ = com_call_release(got_insps[0]);
            CoTaskMemFree(out_ptr);
            assert_eq!(com_call_release(created), 0);

            // Raw vtable call on final slot (44: CreateRectArray / GetRectArray) including 0-len and non-empty.
            type GetRectArrayFn = unsafe extern "win64" fn(*mut c_void, *mut u32, *mut *mut c_void) -> HRESULT;
            type CreateRectArrayFn = unsafe extern "win64" fn(*mut c_void, u32, *const c_void, *mut *mut c_void) -> HRESULT;
            let raw_get_rect_array: GetRectArrayFn = std::mem::transmute(*pv_vtbl_ptr.add(44));
            let raw_create_rect_array: CreateRectArrayFn = std::mem::transmute(*pvs_vtbl_ptr.add(44));
            let mut raw_len = 77u32;
            let mut raw_ptr = 0x1234usize as *mut c_void;
            assert_eq!(raw_get_rect_array(pv, &mut raw_len, &mut raw_ptr), TYPE_E_TYPEMISMATCH);
            assert_eq!(raw_len, 0);
            assert!(raw_ptr.is_null());

            created = std::ptr::null_mut();
            assert_eq!(raw_create_rect_array(pvs, 0, std::ptr::null(), &mut created), S_OK);
            assert!(!created.is_null());
            raw_len = 99;
            raw_ptr = 0x1234usize as *mut c_void;
            assert_eq!(raw_get_rect_array(created, &mut raw_len, &mut raw_ptr), S_OK);
            assert_eq!(raw_len, 0);
            assert!(raw_ptr.is_null());
            assert_eq!(com_call_release(created), 0);

            let rects = [[1.0f32, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 8.0]];
            created = std::ptr::null_mut();
            assert_eq!(raw_create_rect_array(pvs, 2, rects.as_ptr() as *const c_void, &mut created), S_OK);
            assert_eq!(raw_get_rect_array(created, &mut raw_len, &mut raw_ptr), S_OK);
            assert_eq!(raw_len, 2);
            assert_eq!(std::slice::from_raw_parts(raw_ptr as *const [f32; 4], 2), &rects);
            CoTaskMemFree(raw_ptr);
            assert_eq!(com_call_release(created), 0);

            assert_eq!(com_call_release(pv), 1);
            assert_eq!(com_call_release(pv_unk), 0);
            assert_eq!(com_call_release(pvs), 1);
            assert_eq!(com_call_release(factory), 0);
            WindowsDeleteString(pv_class);
        }
    }

    #[test]
    fn winrt_uri_combine_preserves_base_path_for_query_and_fragment_references() {
        unsafe {
            let uri_class = rust_to_hstring("Windows.Foundation.Uri").unwrap();
            let urif_iid = crate::com::IID_IUriRuntimeClassFactory.to_bytes();
            let mut urif: *mut c_void = std::ptr::null_mut();
            assert_eq!(RoGetActivationFactory(uri_class, urif_iid.as_ptr(), &mut urif), S_OK);

            // (base, rel, expected_abs, expected_raw, expected_path, expected_query, expected_frag)
            let cases: &[(&str, &str, &str, &str, &str, &str, &str)] = &[
                // Reviewer doc.json examples: query-only and fragment-only keep doc.json.
                (
                    "https://example.com/a/doc.json",
                    "?k=v",
                    "https://example.com/a/doc.json?k=v",
                    "https://example.com/a/doc.json?k=v",
                    "/a/doc.json",
                    "?k=v",
                    "",
                ),
                (
                    "https://example.com/a/doc.json",
                    "#sec",
                    "https://example.com/a/doc.json#sec",
                    "https://example.com/a/doc.json#sec",
                    "/a/doc.json",
                    "",
                    "#sec",
                ),
                // Replacing existing fragment preserves base query, userinfo, and port.
                (
                    "https://user:pw@example.com:8443/a/doc.json?old=1#old",
                    "#new",
                    "https://user:pw@example.com:8443/a/doc.json?old=1#new",
                    "https://user:pw@example.com:8443/a/doc.json?old=1#new",
                    "/a/doc.json",
                    "?old=1",
                    "#new",
                ),
                // Query + fragment replaces both existing query and fragment.
                (
                    "https://example.com/a/doc.json?old=1#old",
                    "?new=2#frag",
                    "https://example.com/a/doc.json?new=2#frag",
                    "https://example.com/a/doc.json?new=2#frag",
                    "/a/doc.json",
                    "?new=2",
                    "#frag",
                ),
                // Explicitly empty '?' / '#' / '?#' vs empty reference "".
                (
                    "https://example.com/a/doc.json?old=1#old",
                    "?",
                    "https://example.com/a/doc.json?",
                    "https://example.com/a/doc.json?",
                    "/a/doc.json",
                    "?",
                    "",
                ),
                (
                    "https://example.com/a/doc.json?old=1#old",
                    "#",
                    "https://example.com/a/doc.json?old=1#",
                    "https://example.com/a/doc.json?old=1#",
                    "/a/doc.json",
                    "?old=1",
                    "#",
                ),
                (
                    "https://example.com/a/doc.json?old=1#old",
                    "?#",
                    "https://example.com/a/doc.json?#",
                    "https://example.com/a/doc.json?#",
                    "/a/doc.json",
                    "?",
                    "#",
                ),
                (
                    "https://example.com/a/doc.json?old=1#old",
                    "",
                    "https://example.com/a/doc.json?old=1",
                    "https://example.com/a/doc.json?old=1",
                    "/a/doc.json",
                    "?old=1",
                    "",
                ),
                // Embedded '://' inside query or fragment must not be treated as an absolute URI.
                (
                    "https://example.com/a/doc.json",
                    "?next=https://other.example/x",
                    "https://example.com/a/doc.json?next=https://other.example/x",
                    "https://example.com/a/doc.json?next=https://other.example/x",
                    "/a/doc.json",
                    "?next=https://other.example/x",
                    "",
                ),
                (
                    "https://example.com/a/doc.json?a=1",
                    "#https://other.example/x",
                    "https://example.com/a/doc.json?a=1#https://other.example/x",
                    "https://example.com/a/doc.json?a=1#https://other.example/x",
                    "/a/doc.json",
                    "?a=1",
                    "#https://other.example/x",
                ),
                // Scheme-relative (network-path) references inherit only the base scheme.
                (
                    "https://example.com:8443/a/doc.json?old=1#old",
                    "//cdn.example.net/assets/app.js",
                    "https://cdn.example.net/assets/app.js",
                    "https://cdn.example.net/assets/app.js",
                    "/assets/app.js",
                    "",
                    "",
                ),
                (
                    "https://example.com:8443/a/doc.json?old=1#old",
                    "//cdn.example.net:9443/p/http://origin/img.png?v=2#hero",
                    "https://cdn.example.net:9443/p/http://origin/img.png?v=2#hero",
                    "https://cdn.example.net:9443/p/http://origin/img.png?v=2#hero",
                    "/p/http://origin/img.png",
                    "?v=2",
                    "#hero",
                ),
                (
                    "http://example.com/a/doc.json",
                    "//cdn.example.net?v=1#top",
                    "http://cdn.example.net/?v=1#top",
                    "http://cdn.example.net?v=1#top",
                    "/",
                    "?v=1",
                    "#top",
                ),
                // Single-slash root-relative reference keeps base authority/port.
                (
                    "https://example.com:8443/a/doc.json?old=1#old",
                    "/root/other.json?k=1#s",
                    "https://example.com:8443/root/other.json?k=1#s",
                    "https://example.com:8443/root/other.json?k=1#s",
                    "/root/other.json",
                    "?k=1",
                    "#s",
                ),
                // Normal relative-file (including embedded '://' in query) and absolute controls.
                (
                    "https://example.com:8443/a/doc.json?old=1#old",
                    "other.json?next=https://other.example/x",
                    "https://example.com:8443/a/other.json?next=https://other.example/x",
                    "https://example.com:8443/a/other.json?next=https://other.example/x",
                    "/a/other.json",
                    "?next=https://other.example/x",
                    "",
                ),
                // Non-authority schemes (mailto, urn, custom with uppercase/punctuation).
                (
                    "https://example.com/a/doc.json",
                    "mailto:user@example.com?subject=hi",
                    "mailto:user@example.com?subject=hi",
                    "mailto:user@example.com?subject=hi",
                    "user@example.com",
                    "?subject=hi",
                    "",
                ),
                (
                    "https://example.com/a/doc.json",
                    "urn:isbn:0451450523",
                    "urn:isbn:0451450523",
                    "urn:isbn:0451450523",
                    "isbn:0451450523",
                    "",
                    "",
                ),
                (
                    "https://example.com/a/doc.json",
                    "Foo+Bar.v1-test:opaque/part?q=1#f",
                    "foo+bar.v1-test:opaque/part?q=1#f",
                    "Foo+Bar.v1-test:opaque/part?q=1#f",
                    "opaque/part",
                    "?q=1",
                    "#f",
                ),
                // Relative colons in non-initial segments, dot-segment resolution, and userinfo preservation.
                (
                    "https://example.com/a/doc.json",
                    "dir/item:123?k=a:b#c:d",
                    "https://example.com/a/dir/item:123?k=a:b#c:d",
                    "https://example.com/a/dir/item:123?k=a:b#c:d",
                    "/a/dir/item:123",
                    "?k=a:b",
                    "#c:d",
                ),
                (
                    "https://user:pw@example.com:8443/a/doc.json?old=1#old",
                    "./item:123",
                    "https://user:pw@example.com:8443/a/item:123",
                    "https://user:pw@example.com:8443/a/item:123",
                    "/a/item:123",
                    "",
                    "",
                ),
                (
                    "https://user:pw@example.com:8443/a/doc.json?old=1#old",
                    "../b/c.json",
                    "https://user:pw@example.com:8443/b/c.json",
                    "https://user:pw@example.com:8443/b/c.json",
                    "/b/c.json",
                    "",
                    "",
                ),
                (
                    "https://example.com/a/doc.json",
                    "https://other.example/x?q=1#f",
                    "https://other.example/x?q=1#f",
                    "https://other.example/x?q=1#f",
                    "/x",
                    "?q=1",
                    "#f",
                ),
            ];

            let check_uri = |obj: *mut c_void, label: &str, exp_abs: &str, exp_raw: &str, exp_path: &str, exp_q: &str, exp_f: &str| {
                let mut abs_h = 0usize;
                let mut raw_h = 0usize;
                let mut path_h = 0usize;
                let mut query_h = 0usize;
                let mut frag_h = 0usize;
                assert_eq!(crate::com::com_invoke_hresult(obj, &crate::com::IID_IUriRuntimeClass, 6, &[&mut abs_h as *mut usize as u64]), S_OK, "{label} AbsoluteUri");
                assert_eq!(crate::com::com_invoke_hresult(obj, &crate::com::IID_IUriRuntimeClass, 16, &[&mut raw_h as *mut usize as u64]), S_OK, "{label} RawUri");
                assert_eq!(crate::com::com_invoke_hresult(obj, &crate::com::IID_IUriRuntimeClass, 13, &[&mut path_h as *mut usize as u64]), S_OK, "{label} Path");
                assert_eq!(crate::com::com_invoke_hresult(obj, &crate::com::IID_IUriRuntimeClass, 14, &[&mut query_h as *mut usize as u64]), S_OK, "{label} Query");
                assert_eq!(crate::com::com_invoke_hresult(obj, &crate::com::IID_IUriRuntimeClass, 10, &[&mut frag_h as *mut usize as u64]), S_OK, "{label} Fragment");
                assert_eq!(hstring_to_rust(abs_h), exp_abs, "{label} AbsoluteUri");
                assert_eq!(hstring_to_rust(raw_h), exp_raw, "{label} RawUri");
                assert_eq!(hstring_to_rust(path_h), exp_path, "{label} Path");
                assert_eq!(hstring_to_rust(query_h), exp_q, "{label} Query");
                assert_eq!(hstring_to_rust(frag_h), exp_f, "{label} Fragment");
                for h in [abs_h, raw_h, path_h, query_h, frag_h] {
                    WindowsDeleteString(h);
                }
            };

            for &(base, rel, exp_abs, exp_raw, exp_path, exp_q, exp_f) in cases {
                let base_h = rust_to_hstring(base).unwrap();
                let rel_h = rust_to_hstring(rel).unwrap();

                // Entry point 1: IUriRuntimeClass::CombineUri (slot 22).
                let mut base_obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        urif,
                        &crate::com::IID_IUriRuntimeClassFactory,
                        6, // CreateUri
                        &[base_h as u64, &mut base_obj as *mut *mut c_void as u64],
                    ),
                    S_OK
                );
                let mut combined_obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        base_obj,
                        &crate::com::IID_IUriRuntimeClass,
                        22, // CombineUri
                        &[rel_h as u64, &mut combined_obj as *mut *mut c_void as u64],
                    ),
                    S_OK,
                    "CombineUri({base:?}, {rel:?})"
                );
                check_uri(combined_obj, &format!("CombineUri({base:?}, {rel:?})"), exp_abs, exp_raw, exp_path, exp_q, exp_f);
                assert_eq!(com_call_release(combined_obj), 0);
                assert_eq!(com_call_release(base_obj), 0);

                // Entry point 2: IUriRuntimeClassFactory::CreateWithRelativeUri (slot 7).
                let mut factory_combined: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        urif,
                        &crate::com::IID_IUriRuntimeClassFactory,
                        7, // CreateWithRelativeUri
                        &[base_h as u64, rel_h as u64, &mut factory_combined as *mut *mut c_void as u64],
                    ),
                    S_OK,
                    "CreateWithRelativeUri({base:?}, {rel:?})"
                );
                check_uri(factory_combined, &format!("CreateWithRelativeUri({base:?}, {rel:?})"), exp_abs, exp_raw, exp_path, exp_q, exp_f);
                assert_eq!(com_call_release(factory_combined), 0);

                WindowsDeleteString(rel_h);
                WindowsDeleteString(base_h);
            }

            // Malformed scheme candidates (':' in first path segment failing RFC 3986 §3.1)
            // must fail honestly with E_INVALIDARG on both WinRT entry points.
            let base_h = rust_to_hstring("https://example.com/a/doc.json").unwrap();
            let mut base_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::com::com_invoke_hresult(
                    urif,
                    &crate::com::IID_IUriRuntimeClassFactory,
                    6, // CreateUri
                    &[base_h as u64, &mut base_obj as *mut *mut c_void as u64],
                ),
                S_OK
            );
            for bad_rel in ["1bad:foo", ":missing-scheme", "bad_scheme:foo"] {
                let rel_h = rust_to_hstring(bad_rel).unwrap();

                let mut out_comb: *mut c_void = 0xDEAD_BEEFusize as *mut c_void;
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        base_obj,
                        &crate::com::IID_IUriRuntimeClass,
                        22, // CombineUri
                        &[rel_h as u64, &mut out_comb as *mut *mut c_void as u64],
                    ),
                    E_INVALIDARG,
                    "CombineUri should reject malformed scheme {bad_rel:?}"
                );
                assert!(out_comb.is_null());

                let mut out_fac: *mut c_void = 0xDEAD_BEEFusize as *mut c_void;
                assert_eq!(
                    crate::com::com_invoke_hresult(
                        urif,
                        &crate::com::IID_IUriRuntimeClassFactory,
                        7, // CreateWithRelativeUri
                        &[base_h as u64, rel_h as u64, &mut out_fac as *mut *mut c_void as u64],
                    ),
                    E_INVALIDARG,
                    "CreateWithRelativeUri should reject malformed scheme {bad_rel:?}"
                );
                assert!(out_fac.is_null());

                WindowsDeleteString(rel_h);
            }
            assert_eq!(com_call_release(base_obj), 0);
            WindowsDeleteString(base_h);

            assert_eq!(com_call_release(urif), 0);
            WindowsDeleteString(uri_class);
        }
    }

    #[test]
    fn string_from_clsid_formats_and_validates() {
        unsafe {
            assert_eq!(
                StringFromCLSID(IID_IUNKNOWN_BYTES.as_ptr(), std::ptr::null_mut()),
                E_POINTER
            );
            let mut out: LPWSTR = 0x1usize as LPWSTR;
            assert_eq!(StringFromCLSID(std::ptr::null(), &mut out), E_INVALIDARG);
            assert!(out.is_null());

            assert_eq!(StringFromCLSID(IID_IUNKNOWN_BYTES.as_ptr(), &mut out), S_OK);
            assert!(!out.is_null());
            let s = crate::strings::from_wide(out);
            let mut g2 = [0u16; 64];
            assert_eq!(StringFromGUID2(IID_IUNKNOWN_BYTES.as_ptr(), g2.as_mut_ptr(), 64), 39);
            assert_eq!(s, crate::strings::from_wide(g2.as_ptr()));
            assert_eq!(s, "{00000000-0000-0000-C000-000000000046}");
            CoTaskMemFree(out as *mut c_void);
        }
    }

    #[test]
    fn propvariant_copy_binary_string_vector_owns_payload_and_rolls_back_errors() {
        unsafe {
            let mut src_bytes = [0u8; 25];
            let src = src_bytes.as_mut_ptr().add(1);
            src.cast::<u16>().write_unaligned(0x1fff);
            src.add(8).cast::<u32>().write_unaligned(2);
            let mut items = [0u8; 33];
            let first = items.as_mut_ptr().add(1);
            src.add(16).cast::<*mut u8>().write_unaligned(first);
            let mut payload = [0x41, 0, 0xf3u8];
            first.cast::<u32>().write_unaligned(3);
            first.add(8).cast::<*mut u8>().write_unaligned(payload.as_mut_ptr());
            let mut dst_bytes = [0x7fu8; 26];
            let dst = dst_bytes.as_mut_ptr().add(1);
            assert_eq!(PropVariantCopy(dst, src), S_OK);
            let copied = dst.add(16).cast::<*mut u8>().read_unaligned();
            assert_ne!(copied, first);
            let owned = copied.add(8).cast::<*mut u8>().read_unaligned();
            assert_ne!(owned, payload.as_mut_ptr());
            payload[0] = 0x99;
            assert_eq!(owned.cast::<[u8; 3]>().read_unaligned(), [0x41, 0, 0xf3]);
            assert_eq!(copied.add(16).cast::<u32>().read_unaligned(), 0);
            assert_eq!(copied.add(24).cast::<usize>().read_unaligned(), 0);
            assert_eq!(PropVariantClear(dst), S_OK);
            assert_eq!(&dst_bytes[1..25], &[0u8; 24]);
            assert_eq!(payload[0], 0x99);

            first.add(16).cast::<u32>().write_unaligned(1);
            assert_eq!(PropVariantCopy(dst, src), STG_E_INVALIDPARAMETER);
            assert_eq!(&dst_bytes[1..25], &[0u8; 24]);
            assert_eq!((dst_bytes[0], dst_bytes[25]), (0x7f, 0x7f));
            assert_eq!(first.add(8).cast::<*mut u8>().read_unaligned(), payload.as_mut_ptr());
        }
    }

    #[test]
    fn propvariant_copy_deep_copies_strings_blobs_vectors_and_com() {
        unsafe {
            assert!(crate::lookup("ole32.dll", "PropVariantCopy").is_some());
            assert_eq!(PropVariantCopy(std::ptr::null_mut(), std::ptr::null()), E_INVALIDARG);

            // 1. VT_LPWSTR deep copy into unaligned destination.
            let mut src = [0u8; 24];
            let mut raw_dst = [0xAAu8; 25];
            let dst = raw_dst.as_mut_ptr().add(1);
            let wsrc = crate::strings::to_wide_z("SpiderMan");
            let wbuf = copy_cotask_bytes(wsrc.as_ptr() as *const u8, wsrc.len() * 2).unwrap();
            std::ptr::write_unaligned(src.as_mut_ptr() as *mut u16, 31); // VT_LPWSTR
            std::ptr::write_unaligned(src.as_mut_ptr().add(8) as *mut *mut u8, wbuf);
            assert_eq!(PropVariantCopy(dst, src.as_ptr()), S_OK);
            let copied_w = std::ptr::read_unaligned(dst.add(8) as *const *const u16);
            assert_ne!(copied_w as usize, wbuf as usize);
            assert_eq!(PropVariantClear(src.as_mut_ptr()), S_OK);
            assert_eq!(crate::strings::from_wide(copied_w), "SpiderMan");
            assert_eq!(PropVariantClear(dst), S_OK);

            // 2. VT_BLOB deep copy.
            let blob_in = [1u8, 2, 3, 4, 5];
            let bbuf = copy_cotask_bytes(blob_in.as_ptr(), blob_in.len()).unwrap();
            std::ptr::write_unaligned(src.as_mut_ptr() as *mut u16, 65); // VT_BLOB
            std::ptr::write_unaligned(src.as_mut_ptr().add(8) as *mut u32, blob_in.len() as u32);
            std::ptr::write_unaligned(src.as_mut_ptr().add(16) as *mut *mut u8, bbuf);
            assert_eq!(PropVariantCopy(dst, src.as_ptr()), S_OK);
            let copied_b = std::ptr::read_unaligned(dst.add(16) as *const *const u8);
            assert_ne!(copied_b as usize, bbuf as usize);
            assert_eq!(PropVariantClear(src.as_mut_ptr()), S_OK);
            assert_eq!(std::slice::from_raw_parts(copied_b, 5), &blob_in);
            assert_eq!(PropVariantClear(dst), S_OK);

            // 3. VT_VECTOR | VT_UI4 deep copy.
            let nums = [10u32, 20, 30];
            let vbuf = copy_cotask_bytes(nums.as_ptr() as *const u8, nums.len() * 4).unwrap();
            std::ptr::write_unaligned(src.as_mut_ptr() as *mut u16, 0x1000 | 19); // VT_VECTOR | VT_UI4
            std::ptr::write_unaligned(src.as_mut_ptr().add(8) as *mut u32, 3);
            std::ptr::write_unaligned(src.as_mut_ptr().add(16) as *mut *mut u8, vbuf);
            assert_eq!(PropVariantCopy(dst, src.as_ptr()), S_OK);
            let copied_v = std::ptr::read_unaligned(dst.add(16) as *const *const u32);
            assert_ne!(copied_v as usize, vbuf as usize);
            assert_eq!(PropVariantClear(src.as_mut_ptr()), S_OK);
            assert_eq!(std::slice::from_raw_parts(copied_v, 3), &nums);
            assert_eq!(PropVariantClear(dst), S_OK);

            // 4. Unsupported VT fails with STG_E_INVALIDPARAMETER and zeroes dst.
            let mut bad = [0u8; 24];
            std::ptr::write_unaligned(bad.as_mut_ptr() as *mut u16, 0x0555);
            assert_eq!(PropVariantCopy(dst, bad.as_ptr()), STG_E_INVALIDPARAMETER);
            assert_eq!(std::ptr::read_unaligned(dst as *const u16), 0);
        }
    }

    #[test]
    fn com_apartment_mode_ole_refcount_and_cotaskmem_realloc_zero() {
        // Run apartment checks on a dedicated thread so TLS state starts clean.
        std::thread::spawn(|| unsafe {
            // Non-NULL pvReserved fails with E_INVALIDARG.
            assert_eq!(CoInitializeEx(1usize as *mut c_void, 0), E_INVALIDARG);
            assert_eq!(OleInitialize(1usize as *mut c_void), E_INVALIDARG);

            // Init as MTA -> repeat MTA returns S_FALSE, STA / OleInitialize returns RPC_E_CHANGED_MODE.
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_FALSE);
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), RPC_E_CHANGED_MODE);
            assert_eq!(CoInitialize(std::ptr::null_mut()), RPC_E_CHANGED_MODE);
            assert_eq!(OleInitialize(std::ptr::null_mut()), RPC_E_CHANGED_MODE);

            // Unmatched OleUninitialize must not tear down COM refcount.
            OleUninitialize();
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), RPC_E_CHANGED_MODE);

            // Balance the two MTA inits -> apartment clears, allowing STA next.
            CoUninitialize();
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), RPC_E_CHANGED_MODE);
            CoUninitialize();

            // Now initialize as STA, then OleInitialize -> first OleInitialize returns S_OK, second S_FALSE.
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(OleInitialize(std::ptr::null_mut()), S_OK);
            assert_eq!(OleInitialize(std::ptr::null_mut()), S_FALSE);
            // Extra OleUninitialize calls stop at ole_refs==0 and leave CoInitialize STA intact.
            OleUninitialize();
            OleUninitialize();
            OleUninitialize();
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), RPC_E_CHANGED_MODE);
            CoUninitialize();
            // After final CoUninitialize, switching back to MTA succeeds with S_OK.
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();

        unsafe {
            // CoTaskMemRealloc(p, 0) frees p and returns NULL; CoTaskMemRealloc(NULL, 0) allocates.
            let p = CoTaskMemAlloc(64);
            assert!(!p.is_null());
            assert!(CoTaskMemRealloc(p, 0).is_null());
            let z = CoTaskMemRealloc(std::ptr::null_mut(), 0);
            assert!(!z.is_null());
            CoTaskMemFree(z);
        }
    }

    #[test]
    fn wine_11_23_stream_seek_error_propvariant_guid_and_co_create_ex() {
        unsafe {
            // 1. IStream::Seek returns STG_E_SEEKERROR on bad origin or negative seek and writes unchanged pos.
            let mut pstm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut pstm), S_OK);
            let stm = pstm as *mut HGlobalStreamObj;
            let vt = &*(*stm).vtbl;
            assert_eq!((vt.write)(stm, b"abcdef".as_ptr() as *const c_void, 6, std::ptr::null_mut()), S_OK);
            let mut pos = 999u64;
            assert_eq!((vt.seek)(stm, 2, STREAM_SEEK_SET, &mut pos), S_OK);
            assert_eq!(pos, 2);
            // Negative seek past start -> STG_E_SEEKERROR, pos unchanged (2) written to out.
            pos = 999;
            assert_eq!((vt.seek)(stm, -10, STREAM_SEEK_CUR, &mut pos), STG_E_SEEKERROR);
            assert_eq!(pos, 2);
            // Bad origin -> STG_E_SEEKERROR, pos unchanged (2) written to out.
            pos = 999;
            assert_eq!((vt.seek)(stm, 0, 99, &mut pos), STG_E_SEEKERROR);
            assert_eq!(pos, 2);
            // SetSize(0) and CopyTo(0) succeed cleanly.
            let (mut cr, mut cw) = (99u64, 99u64);
            assert_eq!((vt.copy_to)(stm, pstm, 0, &mut cr, &mut cw), S_OK);
            assert_eq!((cr, cw), (0, 0));
            assert_eq!((vt.set_size)(stm, 0), S_OK);
            let mut st_buf = [0u8; 80];
            assert_eq!((vt.stat)(stm, st_buf.as_mut_ptr(), STATFLAG_NONAME), S_OK);
            assert_eq!(std::ptr::read_unaligned(st_buf.as_ptr() as *const STATSTG).cb_size, 0);
            assert_eq!((vt.release)(stm), 0);

            // 2. FreePropVariantArray & VT_VECTOR | VT_DECIMAL deep copy.
            let mut arr = [[0u8; 24]; 2];
            let s0 = crate::strings::to_wide_z("item0");
            let p0 = copy_cotask_bytes(s0.as_ptr() as *const u8, s0.len() * 2).unwrap();
            std::ptr::write_unaligned(arr[0].as_mut_ptr() as *mut u16, 31); // VT_LPWSTR
            std::ptr::write_unaligned(arr[0].as_mut_ptr().add(8) as *mut *mut u8, p0);

            let dec_elem = [0x11u8; 16];
            let dvec = copy_cotask_bytes(dec_elem.as_ptr(), 16).unwrap();
            std::ptr::write_unaligned(arr[1].as_mut_ptr() as *mut u16, 0x1000 | 14); // VT_VECTOR | VT_DECIMAL
            std::ptr::write_unaligned(arr[1].as_mut_ptr().add(8) as *mut u32, 1);
            std::ptr::write_unaligned(arr[1].as_mut_ptr().add(16) as *mut *mut u8, dvec);
            let mut dec_copy = [0u8; 24];
            assert_eq!(PropVariantCopy(dec_copy.as_mut_ptr(), arr[1].as_ptr()), S_OK);
            assert_eq!(FreePropVariantArray(2, arr.as_mut_ptr() as *mut u8), S_OK);
            assert_eq!(std::ptr::read_unaligned(arr[0].as_ptr() as *const u16), 0);
            assert_eq!(std::ptr::read_unaligned(arr[1].as_ptr() as *const u16), 0);
            let copied_ptr = std::ptr::read_unaligned(dec_copy.as_ptr().add(16) as *const *const u8);
            assert_eq!(std::slice::from_raw_parts(copied_ptr, 16), &dec_elem);
            assert_eq!(PropVariantClear(dec_copy.as_mut_ptr()), S_OK);

            // 3. StringFromIID, IIDFromString (NULL -> S_OK, bad len -> E_INVALIDARG, bad 38-char -> CO_E_IIDSTRING),
            //    CLSIDFromProgID / CLSIDFromString registry ProgID lookup.
            let target_iid = crate::com::IID_IShellItem2.to_bytes();
            let mut iid_str: LPWSTR = std::ptr::null_mut();
            assert_eq!(StringFromIID(target_iid.as_ptr(), &mut iid_str), S_OK);
            let mut parsed = [0xFFu8; 16];
            assert_eq!(IIDFromString(iid_str, parsed.as_mut_ptr()), S_OK);
            assert_eq!(parsed, target_iid);
            CoTaskMemFree(iid_str as *mut c_void);

            assert_eq!(IIDFromString(std::ptr::null(), parsed.as_mut_ptr()), S_OK);
            assert_eq!(parsed, [0u8; 16]);
            let short_w = crate::strings::to_wide_z("too-short");
            assert_eq!(IIDFromString(short_w.as_ptr(), parsed.as_mut_ptr()), E_INVALIDARG);
            let bad38_w = crate::strings::to_wide_z("{ZZZZZZZZ-0000-0000-0000-000000000000}");
            assert_eq!(IIDFromString(bad38_w.as_ptr(), parsed.as_mut_ptr()), CO_E_IIDSTRING);

            // Register a temporary ProgID under HKCR\WinePortTest.ShellItem\CLSID and resolve via CLSIDFromProgID & CLSIDFromString.
            let progid = format!("WinePortTest{}.ShellItem", std::process::id());
            let subkey_w = crate::strings::to_wide_z(&format!("{progid}\\CLSID"));
            let mut hkey: HANDLE = std::ptr::null_mut();
            let mut disp: u32 = 0;
            let rc = crate::advapi32::RegCreateKeyExW(
                HKEY_CLASSES_ROOT_RAW as HANDLE,
                subkey_w.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                0x000F_003F,
                std::ptr::null_mut(),
                &mut hkey,
                &mut disp,
            );
            assert_eq!(rc, 0);
            let clsid_txt = crate::strings::to_wide_z("{9AC9FBE1-E0A2-4AD6-B4EE-E212013EA917}");
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    hkey,
                    std::ptr::null(),
                    0,
                    1, // REG_SZ
                    clsid_txt.as_ptr() as *const u8,
                    (clsid_txt.len() * 2) as u32,
                ),
                0
            );
            crate::advapi32::RegCloseKey(hkey);

            let progid_w = crate::strings::to_wide_z(&progid);
            let mut resolved = [0u8; 16];
            assert_eq!(CLSIDFromProgID(progid_w.as_ptr(), resolved.as_mut_ptr()), S_OK);
            assert_eq!(resolved, crate::com::CLSID_ShellItem.to_bytes());
            resolved = [0u8; 16];
            assert_eq!(CLSIDFromString(progid_w.as_ptr(), resolved.as_mut_ptr()), S_OK);
            assert_eq!(resolved, crate::com::CLSID_ShellItem.to_bytes());
            let missing_w = crate::strings::to_wide_z("NoSuchProgId.Anywhere");
            assert_eq!(CLSIDFromProgIDEx(missing_w.as_ptr(), resolved.as_mut_ptr()), CO_E_CLASSSTRING);

            // 4. CoCreateInstanceEx & CoCreateInstanceFromApp with MULTI_QI on CLSID_ShellItem.
            let clsid_si = crate::com::CLSID_ShellItem.to_bytes();
            let iid_si = crate::com::IID_IShellItem.to_bytes();
            let iid_si2 = crate::com::IID_IShellItem2.to_bytes();
            let iid_pil = crate::com::IID_IPersistIDList.to_bytes();
            let iid_bogus = [0xDEu8; 16];

            // All 3 supported -> S_OK
            let mut mqi_all = [0u8; 24 * 3];
            std::ptr::write_unaligned(mqi_all.as_mut_ptr().add(0) as *mut *const u8, iid_si.as_ptr());
            std::ptr::write_unaligned(mqi_all.as_mut_ptr().add(24) as *mut *const u8, iid_si2.as_ptr());
            std::ptr::write_unaligned(mqi_all.as_mut_ptr().add(48) as *mut *const u8, iid_pil.as_ptr());
            assert_eq!(
                CoCreateInstanceEx(clsid_si.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), 3, mqi_all.as_mut_ptr()),
                S_OK
            );
            for i in 0..3 {
                assert_eq!(std::ptr::read_unaligned(mqi_all.as_ptr().add(i * 24 + 16) as *const HRESULT), S_OK);
                let iface = std::ptr::read_unaligned(mqi_all.as_ptr().add(i * 24 + 8) as *const *mut c_void);
                assert!(!iface.is_null());
                com_call_release(iface);
            }

            // Mixed supported + unsupported -> CO_S_NOTALLINTERFACES
            let mut mqi_mix = [0u8; 24 * 2];
            std::ptr::write_unaligned(mqi_mix.as_mut_ptr().add(0) as *mut *const u8, iid_si.as_ptr());
            std::ptr::write_unaligned(mqi_mix.as_mut_ptr().add(24) as *mut *const u8, iid_bogus.as_ptr());
            assert_eq!(
                CoCreateInstanceFromApp(clsid_si.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), 2, mqi_mix.as_mut_ptr()),
                CO_S_NOTALLINTERFACES
            );
            let iface0 = std::ptr::read_unaligned(mqi_mix.as_ptr().add(8) as *const *mut c_void);
            let iface1 = std::ptr::read_unaligned(mqi_mix.as_ptr().add(32) as *const *mut c_void);
            assert!(!iface0.is_null());
            assert!(iface1.is_null());
            assert_eq!(std::ptr::read_unaligned(mqi_mix.as_ptr().add(16) as *const HRESULT), S_OK);
            assert_eq!(std::ptr::read_unaligned(mqi_mix.as_ptr().add(40) as *const HRESULT), E_NOINTERFACE);
            com_call_release(iface0);

            // All unsupported -> E_NOINTERFACE
            let mut mqi_none = [0u8; 24];
            std::ptr::write_unaligned(mqi_none.as_mut_ptr() as *mut *const u8, iid_bogus.as_ptr());
            assert_eq!(
                CoCreateInstanceEx(clsid_si.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), 1, mqi_none.as_mut_ptr()),
                E_NOINTERFACE
            );
        }
    }

    #[test]
    fn wic_and_xapofx_clsids_wired_into_ole32() {
        unsafe {
            // 1. CLSID_WICImagingFactory & CLSID_WICImagingFactory2 via CoCreateInstance and CoGetClassObject.
            let iid_wic = crate::com::IID_IWICImagingFactory.to_bytes();
            let iid_wic2 = crate::com::IID_IWICImagingFactory2.to_bytes();
            for clsid in [
                crate::com::CLSID_WICImagingFactory.to_bytes(),
                crate::com::CLSID_WICImagingFactory2.to_bytes(),
            ] {
                let mut fac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoCreateInstance(
                        clsid.as_ptr(),
                        std::ptr::null_mut(),
                        CLSCTX_INPROC_SERVER,
                        iid_wic.as_ptr(),
                        &mut fac,
                    ),
                    S_OK
                );
                assert!(!fac.is_null());
                let mut fac2: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(fac, iid_wic2.as_ptr(), &mut fac2), S_OK);
                assert!(!fac2.is_null());
                com_call_release(fac2);
                com_call_release(fac);

                // Aggregation rejected with CLASS_E_NOAGGREGATION.
                let mut agg: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoCreateInstance(
                        clsid.as_ptr(),
                        0x1000 as *mut c_void,
                        CLSCTX_INPROC_SERVER,
                        iid_wic.as_ptr(),
                        &mut agg,
                    ),
                    CLASS_E_NOAGGREGATION
                );
                assert!(agg.is_null());

                // CoGetClassObject -> IClassFactory::CreateInstance.
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoGetClassObject(
                        clsid.as_ptr(),
                        CLSCTX_INPROC_SERVER,
                        std::ptr::null_mut(),
                        IID_ICLASSFACTORY_BYTES.as_ptr(),
                        &mut cf,
                    ),
                    S_OK
                );
                assert!(!cf.is_null());
                let mut inst: *mut c_void = std::ptr::null_mut();
                let hr = crate::com::com_invoke_hresult(
                    cf,
                    &crate::com::IID_IClassFactory,
                    3,
                    &[0, iid_wic2.as_ptr() as u64, (&mut inst as *mut *mut c_void) as u64],
                );
                assert_eq!(hr, S_OK);
                assert!(!inst.is_null());
                com_call_release(inst);
                com_call_release(cf);
            }

            // 2. WIC codec CLSIDs (e.g. CLSID_WICPngDecoder) via CoCreateInstance.
            let clsid_png = crate::com::guid("389ea17b-5078-4cde-b6ef-25c15175c751").to_bytes();
            let iid_dec = crate::com::guid("9edde9e7-8dee-47ea-99df-e6faf2ed44bf").to_bytes();
            let mut png_dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CoCreateInstance(
                    clsid_png.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_dec.as_ptr(),
                    &mut png_dec,
                ),
                S_OK
            );
            assert!(!png_dec.is_null());
            com_call_release(png_dec);

            // 3. XAPOFX CLSIDs via CoCreateInstance and CoGetClassObject.
            let iid_xapo = crate::com::Guid::from_win_guid(crate::misc::xapofx1_5::IID_IXAPO).to_bytes();
            for clsid in [
                crate::com::Guid::from_win_guid(crate::misc::xapofx1_5::CLSID_FX_ECHO).to_bytes(),
                crate::com::Guid::from_win_guid(crate::misc::xapofx1_5::CLSID_FX_EQ).to_bytes(),
                crate::com::Guid::from_win_guid(crate::misc::xapofx1_5::CLSID_FX_REVERB_27).to_bytes(),
            ] {
                let mut fx: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoCreateInstance(
                        clsid.as_ptr(),
                        std::ptr::null_mut(),
                        CLSCTX_INPROC_SERVER,
                        iid_xapo.as_ptr(),
                        &mut fx,
                    ),
                    S_OK
                );
                assert!(!fx.is_null());
                com_call_release(fx);

                let mut agg: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoCreateInstance(
                        clsid.as_ptr(),
                        0x1000 as *mut c_void,
                        CLSCTX_INPROC_SERVER,
                        iid_xapo.as_ptr(),
                        &mut agg,
                    ),
                    CLASS_E_NOAGGREGATION
                );

                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    CoGetClassObject(
                        clsid.as_ptr(),
                        CLSCTX_INPROC_SERVER,
                        std::ptr::null_mut(),
                        IID_ICLASSFACTORY_BYTES.as_ptr(),
                        &mut cf,
                    ),
                    S_OK
                );
                assert!(!cf.is_null());
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave2_com_clsids_winrt_and_d3d12_get_interface() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            // Representative CLSIDs from every Wave 2 COM server batch.
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_CorMetaDataDispenser", crate::misc::wintypes::CLSID_CorMetaDataDispenser.to_bytes()),
                ("CLSID_InMemoryPropertyStore", crate::com::guid("9a02e012-6303-4e1e-b9a1-630f802592c5").to_bytes()),
                ("CLSID_PropertySystem", crate::com::guid("b8967f85-58ae-4f46-9fb2-5d7904798f4b").to_bytes()),
                ("CLSID_StdURLMoniker", crate::com::guid("79eac9e0-baf9-11ce-8c82-00aa004ba90b").to_bytes()),
                ("CLSID_CAccPropServices", crate::com::guid("b5f8350b-0548-48b1-a6ee-88bd00b4a5e7").to_bytes()),
                ("CLSID_CUIAutomation", crate::com::guid("ff48dba4-60ef-4201-aa87-54103eef594e").to_bytes()),
                ("CLSID_DirectDraw7", crate::com::guid("3c305196-50db-11d3-9cfe-00c04fd930c5").to_bytes()),
                ("CLSID_DirectDrawFactory", crate::com::guid("4fd2a832-86c8-11d0-8fca-00c04fd9189d").to_bytes()),
                ("CLSID_CDirect3DRM", crate::misc::d3drm::CLSID_CDirect3DRM.to_bytes()),
                ("CLSID_CDirectXFile", crate::com::guid("4516ec43-8f20-11d0-9b6d-0000c0781bc3").to_bytes()),
                ("CLSID_DxDiagProvider", crate::com::guid("a65b8071-3bfe-4213-9a5b-491da4461ca7").to_bytes()),
                ("CLSID_DirectInput", crate::com::guid("25e609e0-b259-11cf-bfc7-444553540000").to_bytes()),
                ("CLSID_DirectManipulationManager", crate::com::guid("54e211b6-3650-4f75-8334-fa359598e1c5").to_bytes()),
                ("CLSID_FilterGraph", crate::com::guid("e436ebb3-524f-11ce-9f53-0020af0ba770").to_bytes()),
                ("CLSID_SystemDeviceEnum", crate::com::guid("62be5d10-60eb-11d0-bd3b-00a0c911ce86").to_bytes()),
                ("CLSID_CaptureGraphBuilder2", crate::com::guid("bf87b6e1-8c27-11d0-b3f0-00aa003761c5").to_bytes()),
                ("CLSID_SampleGrabber", crate::com::guid("c1f400a0-3f08-11d3-9f0b-006008039e37").to_bytes()),
                ("CLSID_DMOWrapperFilter", crate::com::guid("94297043-bd82-4dfd-b0de-8177739c6d20").to_bytes()),
                ("CLSID_DvdGraphBuilder", crate::com::guid("fcc152b7-f372-11d0-8e00-00c04fd7c08b").to_bytes()),
                ("CLSID_AMMultiMediaStream", crate::com::guid("49c47ce5-9ba4-11d0-8212-00c04fc32c45").to_bytes()),
                ("CLSID_MFMediaEngineClassFactory", crate::com::guid("b44392da-499b-446b-a4cb-005fead0e6d5").to_bytes()),
                ("CLSID_AsfByteStreamPlugin", crate::com::guid("41457294-644c-4298-a28a-bd69f2c0cf3b").to_bytes()),
                ("CLSID_MPEG4ByteStreamHandlerPlugin", crate::com::guid("271c3902-6095-4c45-a22f-20091816ee9e").to_bytes()),
                ("CLSID_AVIByteStreamPlugin", crate::misc::mfsrcsnk::CLSID_AVIByteStreamPlugin.to_bytes()),
                ("CLSID_MSAACDecMFT", crate::com::guid("32d186a7-218f-4c75-8876-dd77273a8999").to_bytes()),
                ("CLSID_MSH264DecoderMFT", crate::com::guid("62ce7e72-4c71-4d20-b15d-452831a87d9d").to_bytes()),
                ("CLSID_WMVDecoderMFT", crate::com::guid("82d353df-90bd-4382-8bc2-3f6192b76e34").to_bytes()),
                ("GUID_DSFX_STANDARD_CHORUS", crate::com::guid("efe6629c-81f7-4281-bd91-c9d604a95af6").to_bytes()),
                ("CLSID_CResamplerMediaObject", crate::com::guid("f447b69e-1884-4a7e-8055-346f74d6edb3").to_bytes()),
                ("CLSID_XACTEngine37", crate::com::guid("bcc782bc-6492-4c22-8c35-f5d72fe73c6e").to_bytes()),
                ("CLSID_SpVoice", crate::com::guid("96749377-3391-11d2-9ee3-00c04f797396").to_bytes()),
                ("CLSID_DirectMusic", crate::com::guid("636b9f10-0c7d-11d1-95b2-0020afdc7421").to_bytes()),
                ("CLSID_DirectMusicSynth", crate::com::guid("58c2b4d0-46e7-11d1-89ac-00a0c9054129").to_bytes()),
                ("CLSID_DirectMusicPerformance", crate::com::guid("d2ac2881-b39b-11d1-8704-00600893b1bd").to_bytes()),
                ("CLSID_DirectMusicLoader", crate::com::guid("d2ac2892-b39b-11d1-8704-00600893b1bd").to_bytes()),
                ("CLSID_DirectMusicBand", crate::com::guid("79ba9e00-b6ee-11d1-86be-00c04fbf8fef").to_bytes()),
                ("CLSID_DirectMusicComposer", crate::com::guid("d2ac2890-b39b-11d1-8704-00600893b1bd").to_bytes()),
                ("CLSID_DirectMusicScript", crate::com::guid("810b5013-e88d-11d2-8bc1-00600893b1b6").to_bytes()),
                ("CLSID_DirectMusicStyle", crate::com::guid("d2ac288a-b39b-11d1-8704-00600893b1bd").to_bytes()),
                ("CLSID_DirectSoundWave", crate::com::guid("8a667154-f9cb-11d2-ad8a-0060b0575abc").to_bytes()),
                ("CLSID_DirectPlay", crate::com::guid("d1eb6d20-8923-11d0-9d97-00a0c90a43cb").to_bytes()),
                ("CLSID_DirectPlay8Peer", crate::com::guid("286f484d-375e-4458-a272-b138e2f80a6a").to_bytes()),
                ("CLSID_DirectPlayNATHelpPAST", crate::com::guid("963ab779-16a1-477c-a36d-cb5e711938f7").to_bytes()),
                ("CLSID_DirectPlayNATHelpUPnP", crate::com::guid("b9c2e9c4-68c1-4d42-a7a1-e76a26982ad6").to_bytes()),
                ("CLSID_DirectPlayVoiceClient", crate::com::guid("b9f3eb85-b781-4ac1-8d90-93a05ee37d7d").to_bytes()),
                ("CLSID_CMP3DecMediaObject", crate::com::guid("bbeea841-0a63-4f52-a7ab-a9b3a84ed38a").to_bytes()),
                ("CLSID_CWMADecMediaObject", crate::com::guid("2eeb4adf-4578-4d10-bca7-bb955f56320a").to_bytes()),
                ("CLSID_CColorConvertDMO", crate::com::guid("98230571-0087-4204-b020-3282538e57d3").to_bytes()),
                ("CLSID_CResizerDMO", crate::com::guid("1ea1ea14-48f4-4054-ad1a-e8aee10ac805").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }

            // Unknown CLSID still returns REGDB_E_CLASSNOTREG cleanly.
            let bogus = crate::com::guid("deadbeef-0000-0000-0000-000000000001").to_bytes();
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CoCreateInstance(bogus.as_ptr(), std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid_unk.as_ptr(), &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert_eq!(
                CoGetClassObject(bogus.as_ptr(), CLSCTX_INPROC_SERVER, std::ptr::null_mut(), IID_ICLASSFACTORY_BYTES.as_ptr(), &mut out),
                REGDB_E_CLASSNOTREG
            );

            // WinRT activation factories wired into ole32::RoGetActivationFactory (and combase).
            let iid_af = crate::com::IID_IActivationFactory.to_bytes();
            for class_name in [
                "Windows.Foundation.Metadata.ApiInformation",
                "Windows.Graphics.Capture.GraphicsCaptureSession",
                "Windows.Graphics.Capture.Direct3D11CaptureFramePool",
                "Windows.Graphics.Capture.GraphicsCaptureItem",
            ] {
                let units: Vec<u16> = class_name.encode_utf16().collect();
                let mut hstr: usize = 0;
                assert_eq!(WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr), S_OK);
                let mut fac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    RoGetActivationFactory(hstr, iid_af.as_ptr(), &mut fac),
                    S_OK,
                    "ole32::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!fac.is_null());
                com_call_release(fac);
                let _ = WindowsDeleteString(hstr);

                let mut chstr: usize = 0;
                assert_eq!(
                    crate::misc::combase::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut chstr),
                    S_OK
                );
                let mut cfac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::misc::combase::RoGetActivationFactory(chstr, iid_af.as_ptr(), &mut cfac),
                    S_OK,
                    "combase::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!cfac.is_null());
                com_call_release(cfac);
                let _ = crate::misc::combase::WindowsDeleteString(chstr);
            }

            // d3d12::D3D12GetInterface routes to d3d12core::D3D12GetInterface.
            let clsid_sdk = crate::com::guid("7cda6aca-a03e-49c8-9458-0334d20e07ce");
            let mut sdk_cfg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::d3d12::D3D12GetInterface(&clsid_sdk, &crate::com::IID_IUnknown, &mut sdk_cfg),
                S_OK
            );
            assert!(!sdk_cfg.is_null());
            com_call_release(sdk_cfg);
        }
    }

    #[test]
    fn wave3_directory_profile_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_Pathname", crate::misc::activeds::CLSID_PATHNAME.to_bytes()),
                ("CLSID_DNWithString", crate::misc::activeds::CLSID_DN_WITH_STRING.to_bytes()),
                ("CLSID_DNWithBinary", crate::misc::activeds::CLSID_DN_WITH_BINARY.to_bytes()),
                ("CLSID_LDAP", crate::misc::adsldp::CLSID_LDAP.to_bytes()),
                ("CLSID_LDAPNamespace", crate::misc::adsldp::CLSID_LDAP_NAMESPACE.to_bytes()),
                ("CLSID_ADSystemInfo", crate::misc::adsldp::CLSID_AD_SYSTEM_INFO.to_bytes()),
                ("CLSID_CommonQuery", crate::misc::dsquery::CLSID_COMMON_QUERY.to_bytes()),
                ("CLSID_DsDisplaySpecifier", crate::misc::dsuiext::CLSID_DS_DISPLAY_SPECIFIER.to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave3_win10_modern_shell_com_and_winrt() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_GameExplorer", crate::com::guid("9a5ea990-3034-4d6f-9128-01f3c61022bc").to_bytes()),
                ("CLSID_GameStatistics", crate::com::guid("dbc85a2c-c0dc-4961-b6e2-d28b62c11ad4").to_bytes()),
                ("CLSID_WindowsParentalControls", crate::com::guid("e77cc89b-7401-4c04-8ced-149db35add04").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }

            let iid_af = crate::com::IID_IActivationFactory.to_bytes();
            for class_name in [
                "Windows.System.DispatcherQueueController",
                "Windows.System.DispatcherQueue",
                "Windows.Security.Cryptography.CryptographicBuffer",
                "Windows.Security.Cryptography.Core.HashAlgorithmProvider",
                "Windows.Security.Cryptography.Core.HashAlgorithmNames",
                "Windows.Security.Credentials.KeyCredentialManager",
                "Windows.Management.Deployment.PackageManager",
                "Windows.Security.Authorization.AppCapabilityAccess.AppCapability",
                "Windows.ApplicationModel.DataTransfer.DragDrop.Core.CoreDragDropManager",
                "Windows.Devices.Geolocation.Geolocator",
                "Windows.Security.Isolation.IsolatedWindowsEnvironmentHost",
                "Windows.UI.Notifications.ToastNotificationManager",
                "Windows.UI.Notifications.ToastNotification",
            ] {
                let units: Vec<u16> = class_name.encode_utf16().collect();
                let mut hstr: usize = 0;
                assert_eq!(WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr), S_OK);
                let mut fac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    RoGetActivationFactory(hstr, iid_af.as_ptr(), &mut fac),
                    S_OK,
                    "ole32::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!fac.is_null());
                com_call_release(fac);
                let _ = WindowsDeleteString(hstr);

                let mut chstr: usize = 0;
                assert_eq!(
                    crate::misc::combase::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut chstr),
                    S_OK
                );
                let mut cfac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::misc::combase::RoGetActivationFactory(chstr, iid_af.as_ptr(), &mut cfac),
                    S_OK,
                    "combase::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!cfac.is_null());
                com_call_release(cfac);
                let _ = crate::misc::combase::WindowsDeleteString(chstr);
            }
        }
    }

    #[test]
    fn windows_installer_progid_roundtrips_and_registry_remaps_are_live() {
        use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
        use crate::strings::{from_wide, to_wide_z};
        use std::ptr::{null, null_mut};
        unsafe {
            // Wine 12.0-rc2 dlls/msi/msiserver.idl registers this unversioned ProgID.
            let installed = crate::misc::msi::CLSID_MsiInstaller;
            let name = to_wide_z("windowsinstaller.INSTALLER");
            let mut id = [0u8; 16];
            assert_eq!(CLSIDFromProgID(name.as_ptr(), id.as_mut_ptr()), S_OK);
            assert_eq!(id, installed.to_bytes());
            let mut reverse = null_mut();
            assert_eq!(crate::misc::combase::ProgIDFromCLSID(&installed, &mut reverse), S_OK);
            let result = from_wide(reverse);
            CoTaskMemFree(reverse.cast());
            assert_eq!(result, "WindowsInstaller.Installer");

            // Remap a separate test ProgID so the shared installer registration
            // and any guest-provided overrides are never overwritten.
            let root = HKEY_CLASSES_ROOT_RAW as HANDLE;
            let test = format!("TestInstaller.{}", guid_string(new_guid().as_ptr()));
            let name = to_wide_z(&test);
            let sub = to_wide_z(&format!(r"{test}\CLSID"));
            let mut key = null_mut();
            let mut created = 0;
            assert_eq!(RegCreateKeyExW(root, sub.as_ptr(), 0, null_mut(), 0, 0x000f_003f,
                null_mut(), &mut key, &mut created), 0);
            assert_eq!(created, 1);
            for clsid in [installed.to_bytes(), new_guid()] {
                let value = to_wide_z(&guid_string(clsid.as_ptr()));
                assert_eq!(RegSetValueExW(key, null(), 0, 1, value.as_ptr().cast(),
                    (value.len() * 2) as u32), 0);
                assert_eq!(CLSIDFromProgIDEx(name.as_ptr(), id.as_mut_ptr()), S_OK);
                assert_eq!(id, clsid);
            }
            assert_eq!(RegCloseKey(key), 0);
            assert_eq!(RegDeleteTreeW(root, name.as_ptr()), 0);
            assert_eq!(CLSIDFromProgID(name.as_ptr(), id.as_mut_ptr()), CO_E_CLASSSTRING);
            assert_eq!(id, [0; 16]);
        }
    }

    #[test]
    fn wave3_icu_sqlite_msi_odbc_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_MsiInstaller", crate::com::guid("000C1090-0000-0000-C000-000000000046").to_bytes()),
                ("CLSID_Command", crate::com::guid("00000507-0000-0010-8000-00AA006D2EA4").to_bytes()),
                ("CLSID_Connection", crate::com::guid("00000514-0000-0010-8000-00AA006D2EA4").to_bytes()),
                ("CLSID_Recordset", crate::com::guid("00000535-0000-0010-8000-00AA006D2EA4").to_bytes()),
                ("CLSID_Stream", crate::com::guid("00000566-0000-0010-8000-00AA006D2EA4").to_bytes()),
                ("CLSID_wine_row_server", crate::com::guid("38248178-CF6D-11DE-ABE5-000C2916D865").to_bytes()),
                ("CLSID_wine_row_proxy", crate::com::guid("38248179-CF6D-11DE-ABE5-000C2916D865").to_bytes()),
                ("CLSID_wine_rowset_server", crate::com::guid("3824817A-CF6D-11DE-ABE5-000C2916D865").to_bytes()),
                ("CLSID_wine_rowset_proxy", crate::com::guid("3824817B-CF6D-11DE-ABE5-000C2916D865").to_bytes()),
                ("CLSID_MSDASQL", crate::com::guid("C8B522CB-5CF3-11CE-ADE5-00AA0044773D").to_bytes()),
                ("CLSID_MSDASQL_ENUMERATOR", crate::com::guid("C8B522CD-5CF3-11CE-ADE5-00AA0044773D").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }

            // CLSID_PSFactoryBuffer exposes IPSFactoryBuffer via CoGetClassObject.
            let clsid_psf = crate::com::guid("06210E88-01F5-11D1-B512-0080C781C384").to_bytes();
            let iid_psf = crate::com::guid("D5F569D0-593B-101A-B569-08002B2DBF7A").to_bytes();
            let mut psf: *mut c_void = std::ptr::null_mut();
            let hr_psf = CoGetClassObject(
                clsid_psf.as_ptr(),
                CLSCTX_INPROC_SERVER,
                std::ptr::null_mut(),
                iid_psf.as_ptr(),
                &mut psf,
            );
            assert_eq!(hr_psf, S_OK, "CoGetClassObject(CLSID_PSFactoryBuffer) failed: 0x{:08x}", hr_psf as u32);
            assert!(!psf.is_null());
            com_call_release(psf);
        }
    }

    #[test]
    fn wave3_winrt_devices_media_net_factories() {
        unsafe {
            let iid_af = crate::com::IID_IActivationFactory.to_bytes();
            for class_name in [
                "Windows.Devices.Bluetooth.BluetoothAdapter",
                "Windows.Devices.Bluetooth.BluetoothDevice",
                "Windows.Devices.Bluetooth.BluetoothLEDevice",
                "Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher",
                "Windows.Devices.Enumeration.DeviceInformation",
                "Windows.Devices.Enumeration.DeviceAccessInformation",
                "Windows.Devices.Radios.Radio",
                "Windows.Devices.Usb.UsbDevice",
                "Windows.Media.ClosedCaptioning.ClosedCaptionProperties",
                "Windows.Media.Transcoding.MediaTranscoder",
                "Windows.Media.Devices.MediaDevice",
                "Windows.Media.SystemMediaTransportControls",
                "Windows.Media.Playback.BackgroundMediaPlayer",
                "Windows.Media.Playback.MediaPlayer",
                "Windows.Media.SpeechSynthesis.SpeechSynthesizer",
                "Windows.Media.SpeechRecognition.SpeechRecognizer",
                "Windows.Media.SpeechRecognition.SpeechRecognitionListConstraint",
                "Windows.Networking.Connectivity.NetworkInformation",
                "Windows.Networking.HostName",
                "Windows.Networking.EndpointPair",
                "Windows.Security.Authentication.OnlineId.OnlineIdSystemAuthenticator",
                "Windows.Security.Authentication.OnlineId.OnlineIdServiceTicketRequest",
                "Windows.Security.Credentials.UI.UserConsentVerifier",
                "Windows.Data.Json.JsonValue",
                "Windows.Data.Json.JsonArray",
                "Windows.Data.Json.JsonObject",
            ] {
                let units: Vec<u16> = class_name.encode_utf16().collect();
                let mut hstr: usize = 0;
                assert_eq!(WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr), S_OK);
                let mut fac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    RoGetActivationFactory(hstr, iid_af.as_ptr(), &mut fac),
                    S_OK,
                    "ole32::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!fac.is_null());
                com_call_release(fac);
                let _ = WindowsDeleteString(hstr);

                let mut chstr: usize = 0;
                assert_eq!(
                    crate::misc::combase::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut chstr),
                    S_OK
                );
                let mut cfac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::misc::combase::RoGetActivationFactory(chstr, iid_af.as_ptr(), &mut cfac),
                    S_OK,
                    "combase::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!cfac.is_null());
                com_call_release(cfac);
                let _ = crate::misc::combase::WindowsDeleteString(chstr);
            }
        }
    }

    #[test]
    fn wave3_wmi_xml_mlang_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_WbemLocator", crate::com::guid("4590f811-1d3a-11d0-891f-00aa004b2e24").to_bytes()),
                ("CLSID_WbemAdministrativeLocator", crate::com::guid("cb8555cc-9128-11d1-ad9b-00c04fd8fdff").to_bytes()),
                ("CLSID_WbemContext", crate::com::guid("674b6698-ee92-11d0-ad71-00c04fd8fdff").to_bytes()),
                ("CLSID_WbemDefPath", crate::com::guid("cf4cc405-e2c5-4ddd-b3ce-5e7582d8c9fa").to_bytes()),
                ("CLSID_WbemStatusCode", crate::com::guid("eb87e1bd-3233-11d2-aec9-00c04fb68820").to_bytes()),
                ("CLSID_SWbemLocator", crate::com::guid("76a64158-cb41-11d1-8b02-00600806d9b6").to_bytes()),
                ("CLSID_SWbemNamedValueSet", crate::com::guid("9aed384e-ce8b-11d1-8b05-00600806d9b6").to_bytes()),
                ("CLSID_WinMGMTS", crate::com::guid("172bddf8-ceea-11d1-8b05-00600806d9b6").to_bytes()),
                ("CLSID_DOMDocument", crate::com::guid("2933bf90-7b36-11d2-b20e-00c04f983e60").to_bytes()),
                ("CLSID_DOMDocument26", crate::com::guid("f5078f1b-c551-11d3-89b9-0000f81fe221").to_bytes()),
                ("CLSID_DOMDocument30", crate::com::guid("f5078f32-c551-11d3-89b9-0000f81fe221").to_bytes()),
                ("CLSID_DOMDocument40", crate::com::guid("88d969c0-f192-11d4-a65f-0040963251e5").to_bytes()),
                ("CLSID_DOMDocument60", crate::com::guid("88d96a05-f192-11d4-a65f-0040963251e5").to_bytes()),
                ("CLSID_XMLHTTPRequest", crate::com::guid("ed8c108e-4349-11d2-91a4-00c04f7969e8").to_bytes()),
                ("CLSID_CMultiLanguage", crate::com::guid("275c23e2-3747-11d0-9fea-00aa003f8646").to_bytes()),
                ("CLSID_CMLangConvertCharset", crate::com::guid("d66d6f99-cdaa-11d0-b822-00c04fc9b31f").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave3_net_http_ws_usb_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_NetFwMgr", crate::com::guid("304CE942-6E39-40D8-943A-B913C40C9CD4").to_bytes()),
                ("CLSID_NetFwPolicy2", crate::com::guid("E2B3C97F-6AE1-41AC-817A-F6F92166D7DD").to_bytes()),
                ("CLSID_NetFwAuthorizedApplication", crate::com::guid("EC9846B3-2762-4A6B-A214-6ACB603462D2").to_bytes()),
                ("CLSID_NetFwOpenPort", crate::com::guid("0CA545C6-37AD-4A6C-BF92-9F7610067EF5").to_bytes()),
                ("CLSID_NetFwRule", crate::com::guid("2C5BC43E-3369-4C33-AB0C-BE9469677AF4").to_bytes()),
                ("CLSID_UPnPNAT", crate::com::guid("AE1E00AA-3FD5-403C-8A27-2BBDC30CD0E1").to_bytes()),
                ("CLSID_NetworkListManager", crate::com::guid("DCB00C01-570F-4A9B-8D69-199FDBA5723B").to_bytes()),
                ("CLSID_CNetCfg", crate::com::guid("5B035261-40F9-11D1-AAEC-00805FC1270E").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave3_msvc_atl_registrar_com_clsid() {
        unsafe {
            let clsid = crate::com::guid("44ec053a-400f-11d0-9dcd-00a0c90391d3").to_bytes();
            let iid_unk = IID_IUNKNOWN_BYTES;
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                clsid.as_ptr(),
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                iid_unk.as_ptr(),
                &mut obj,
            );
            assert_eq!(hr, S_OK, "CoCreateInstance(CLSID_Registrar) failed: 0x{:08x}", hr as u32);
            assert!(!obj.is_null());
            com_call_release(obj);

            let mut cf: *mut c_void = std::ptr::null_mut();
            let hr_cf = CoGetClassObject(
                clsid.as_ptr(),
                CLSCTX_INPROC_SERVER,
                std::ptr::null_mut(),
                IID_ICLASSFACTORY_BYTES.as_ptr(),
                &mut cf,
            );
            assert_eq!(hr_cf, S_OK, "CoGetClassObject(CLSID_Registrar) failed: 0x{:08x}", hr_cf as u32);
            assert!(!cf.is_null());
            com_call_release(cf);
        }
    }

    #[test]
    fn wave3_winrt_core_gaming_factories() {
        unsafe {
            let iid_af = crate::com::IID_IActivationFactory.to_bytes();
            for class_name in [
                "Windows.ApplicationModel.Package",
                "Windows.Gaming.Input.Gamepad",
                "Windows.Gaming.Input.RawGameController",
                "Windows.Gaming.UI.GameBar",
                "Windows.Globalization.Language",
                "Windows.System.UserProfile.GlobalizationPreferences",
                "Windows.Graphics.Display.DisplayInformation",
                "Windows.Storage.KnownFolders",
                "Windows.Storage.Streams.Buffer",
                "Windows.Storage.ApplicationData",
                "Windows.System.Profile.SystemIdentification",
                "Windows.System.Profile.SystemManufacturers.SmbiosInformation",
                "Windows.UI.ViewManagement.UISettings",
                "Windows.UI.ViewManagement.Core.CoreInputView",
                "Windows.UI.ColorHelper",
                "Windows.Perception.Spatial.SpatialAnchorExporter",
                "Windows.System.Threading.ThreadPool",
                "Windows.ApplicationModel.Core.CoreApplication",
                "Windows.Security.ExchangeActiveSyncProvisioning.EasClientDeviceInformation",
            ] {
                let units: Vec<u16> = class_name.encode_utf16().collect();
                let mut hstr: usize = 0;
                assert_eq!(WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr), S_OK);
                let mut fac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    RoGetActivationFactory(hstr, iid_af.as_ptr(), &mut fac),
                    S_OK,
                    "ole32::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!fac.is_null());
                com_call_release(fac);
                let _ = WindowsDeleteString(hstr);

                let mut chstr: usize = 0;
                assert_eq!(
                    crate::misc::combase::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut chstr),
                    S_OK
                );
                let mut cfac: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    crate::misc::combase::RoGetActivationFactory(chstr, iid_af.as_ptr(), &mut cfac),
                    S_OK,
                    "combase::RoGetActivationFactory({class_name}) failed"
                );
                assert!(!cfac.is_null());
                com_call_release(cfac);
                let _ = crate::misc::combase::WindowsDeleteString(chstr);
            }
        }
    }

    #[test]
    fn wave4_sys_install_services_acl_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_InstallEngine", crate::com::guid("6e449686-c509-11cf-aafa-00aa00b6015c").to_bytes()),
                ("CLSID_UpdateSession", crate::com::guid("4cb43d7f-7eee-4906-8698-60da1c38f2fe").to_bytes()),
                ("CLSID_AutomaticUpdates", crate::com::guid("bfe18e9c-6d87-4450-b37c-e02f0b373803").to_bytes()),
                ("CLSID_SystemInformation", crate::com::guid("c01b9ba0-bea7-41ba-b604-d0a36f469133").to_bytes()),
                ("CLSID_UpdateInstaller", crate::com::guid("d2e0fe7f-d23e-48e1-93c0-6fa8cc346474").to_bytes()),
                ("CLSID_WindowsUpdateAgentInfo", crate::com::guid("c2e88c2f-6f5b-4aaa-894b-55c847ad3a2d").to_bytes()),
                ("CLSID_BackgroundCopyManager", crate::com::guid("4991d34b-80a1-4291-83b6-3328366b9097").to_bytes()),
                ("CLSID_BackgroundCopyManager1_5", crate::com::guid("f087771f-d74f-4c1a-bb8a-e16aca9124ea").to_bytes()),
                ("CLSID_BackgroundCopyManager2_0", crate::com::guid("6d18ad12-bde3-4393-b311-099c346e6df9").to_bytes()),
                ("CLSID_BackgroundCopyManager2_5", crate::com::guid("03ca98d6-ff5d-49b8-abc6-03dd84127020").to_bytes()),
                ("CLSID_BackgroundCopyManager3_0", crate::com::guid("659cdea7-489e-11d9-a9cd-000d56965251").to_bytes()),
                ("CLSID_PSFactoryBuffer", crate::com::guid("5ce34c0d-0dc9-4c1f-897c-daa1b78cee7c").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }

            // Also verify direct IPSFactoryBuffer retrieval via CoGetClassObject for qmgrprxy.
            let psfb_clsid = crate::misc::qmgrprxy::CLSID_QMGR_PS_FACTORY_BUFFER.to_bytes();
            let iid_psfb = crate::misc::qmgrprxy::IID_IPS_FACTORY_BUFFER.to_bytes();
            let mut psfb: *mut c_void = std::ptr::null_mut();
            let hr_psfb = CoGetClassObject(
                psfb_clsid.as_ptr(),
                CLSCTX_INPROC_SERVER,
                std::ptr::null_mut(),
                iid_psfb.as_ptr(),
                &mut psfb,
            );
            assert_eq!(hr_psfb, S_OK, "CoGetClassObject(CLSID_PSFactoryBuffer, IPSFactoryBuffer) failed: 0x{:08x}", hr_psfb as u32);
            assert!(!psfb.is_null());
            com_call_release(psfb);
        }
    }

    #[test]
    fn wave4_ui_win32u_controls_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_ImageList", crate::com::guid("7c476ba2-02b1-48f4-8048-b24619ddc058").to_bytes()),
                ("CLSID_StdComponentCategoriesMgr", crate::com::guid("0002e005-0000-0000-c000-000000000046").to_bytes()),
                ("CLSID_UIAnimationManager", crate::com::guid("4c1fc63a-695c-47e8-a339-1a194be3d0b8").to_bytes()),
                ("CLSID_UIAnimationTimer", crate::com::guid("bfcd4a0c-06b6-4384-b768-0daa792c380e").to_bytes()),
                ("CLSID_UIAnimationTransitionLibrary", crate::com::guid("1d6322ad-aa85-4ef5-a828-86d71067d145").to_bytes()),
                ("CLSID_UIAnimationTransitionFactory", crate::com::guid("8a9b1cdd-fcd7-419c-8b44-42fd17db1887").to_bytes()),
                ("CLSID_UIRibbonFramework", crate::com::guid("926749fa-2615-4987-8845-c33e65f2b957").to_bytes()),
                ("CLSID_UIRibbonImageFromBitmapFactory", crate::com::guid("0f7434b6-59b6-4250-999e-d168d6ae4293").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave4_comms_mail_smartcard_net_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_IMimeBody", crate::com::guid("fd853cdb-7f86-11d0-8252-00c04fd85ab4").to_bytes()),
                ("CLSID_IMimeAllocator", crate::com::guid("fd853cdd-7f86-11d0-8252-00c04fd85ab4").to_bytes()),
                ("CLSID_IMimeSecurity", crate::com::guid("fd853cde-7f86-11d0-8252-00c04fd85ab4").to_bytes()),
                ("CLSID_IVirtualStream", crate::com::guid("fd853cdf-7f86-11d0-8252-00c04fd85ab4").to_bytes()),
                ("CLSID_IMimeMessage", crate::com::guid("fd853ce3-7f86-11d0-8252-00c04fd85ab4").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave4_web_ie_script_media_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_HTMLDocument", crate::com::guid("25336920-03f9-11cf-8fd0-00aa00686f13").to_bytes()),
                ("CLSID_MHTMLDocument", crate::com::guid("3050f3d9-98b5-11cf-bb82-00aa00bdce0b").to_bytes()),
                ("CLSID_HTMLPluginDocument", crate::com::guid("25336921-03f9-11cf-8fd0-00aa00686f13").to_bytes()),
                ("CLSID_HTMLLoadOptions", crate::com::guid("18845040-0fa5-11d1-ba19-00c04fd912d0").to_bytes()),
                ("CLSID_WebBrowser", crate::com::guid("8856f961-340a-11d0-a96b-00c04fd705a2").to_bytes()),
                ("CLSID_WebBrowser_V1", crate::com::guid("eab22ac3-30c1-11cf-a7eb-0000c05bae0b").to_bytes()),
                ("CLSID_InternetExplorer", crate::com::guid("0002df01-0000-0000-c000-000000000046").to_bytes()),
                ("CLSID_CUrlHistory", crate::com::guid("3c374a40-bae4-11cf-bf7d-00aa006946ee").to_bytes()),
                ("CLSID_JScript", crate::com::guid("f414c260-6ac0-11cf-b6d1-00aa00bbbb58").to_bytes()),
                ("CLSID_JScriptEncode", crate::com::guid("f414c262-6ac0-11cf-b6d1-00aa00bbbb58").to_bytes()),
                ("CLSID_VBScript", crate::com::guid("b54f3741-5b07-11cf-a4b0-00aa004a55e8").to_bytes()),
                ("CLSID_VBScriptRegExp", crate::com::guid("3f4daca4-160d-11d2-a8e9-00104b365c9f").to_bytes()),
                ("CLSID_Chakra", crate::com::guid("16d51579-a30b-4c8b-a276-0ff4dc41e755").to_bytes()),
                ("CLSID_ChakraEdge", crate::com::guid("1b7cd997-e5ff-4932-a7a6-2a9e636da385").to_bytes()),
                ("CLSID_FileSystemObject", crate::com::guid("0d43fe01-f093-11cf-8940-00a0c9054228").to_bytes()),
                ("CLSID_Dictionary", crate::com::guid("ee09b103-97e0-11cf-978f-00a02463e06f").to_bytes()),
                ("CLSID_GenTypeLib", crate::com::guid("06290bd5-48aa-11d2-8432-006008c3fbfc").to_bytes()),
                ("CLSID_WindowsMediaPlayer", crate::com::guid("6bf52a52-394a-11d3-b153-00c04f79faa6").to_bytes()),
                ("CLSID_WICWmpDecoder", crate::com::guid("a26cec36-234c-4950-ae16-e34aace71d0d").to_bytes()),
                ("CLSID_WICWmpEncoder", crate::com::guid("ac4ce3cb-e1c1-44cd-8215-5a1665509ec2").to_bytes()),
                ("CLSID_WICColorTransform", crate::com::guid("b4c57941-59e1-4c94-a12c-8477092f322a").to_bytes()),
                ("CLSID_PhotoMetadataHandler", crate::com::guid("a38b883c-1682-497e-97b0-0a3a9e801682").to_bytes()),
                ("CLSID_IeProxyPSFactoryBuffer", crate::com::guid("a4a1a128-768f-41e0-bf75-e4fddd701cba").to_bytes()),
                ("CLSID_DispExPSFactoryBuffer", crate::com::guid("a6ef9860-c720-11d0-9337-00a0c90dcaa9").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave4_shell_text_tablet_ink_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_InternetShortcut", crate::com::guid("fbf23b40-e3f0-101b-8488-00aa003e56f8").to_bytes()),
                ("CLSID_NamespaceTreeControl", crate::com::guid("ae054212-3535-4430-83ed-d501aa6680e6").to_bytes()),
                ("CLSID_TaskbarList", crate::com::guid("56fdf344-fd6d-11d0-958a-006097c9a090").to_bytes()),
                ("CLSID_AutoComplete", crate::com::guid("00bb2763-6a77-11d0-a535-00c04fd7d062").to_bytes()),
                ("CLSID_ACLMulti", crate::com::guid("00bb2765-6a77-11d0-a535-00c04fd7d062").to_bytes()),
                ("CLSID_ACListISF", crate::com::guid("03c036f1-a186-11d0-824a-00aa005b4383").to_bytes()),
                ("CLSID_ProgressDialog", crate::com::guid("f8383852-fcd3-11d1-a6b9-006097df5bd4").to_bytes()),
                ("CLSID_CompCatCacheDaemon", crate::com::guid("8c7461ef-2b13-11d2-be35-3078302c2030").to_bytes()),
                ("CLSID_LocalThumbnailCache", crate::com::guid("50ef4544-ac9f-4a8e-b21b-8a26180db13f").to_bytes()),
                ("CLSID_SharedBitmap", crate::com::guid("4db26476-6787-4046-b836-e8412a9e8a27").to_bytes()),
                ("CLSID_StdHlink", crate::com::guid("79eac9d0-baf9-11ce-8c82-00aa004ba90b").to_bytes()),
                ("CLSID_StdHlinkBrowseContext", crate::com::guid("79eac9d1-baf9-11ce-8c82-00aa004ba90b").to_bytes()),
                ("CLSID_InkRecognizers", crate::com::guid("9fd4e808-f6e6-4e65-98d3-aa39054c1255").to_bytes()),
                ("CLSID_InkRectangle", crate::com::guid("43b07326-aae0-4b62-a83d-5fd768b7353c").to_bytes()),
                ("CLSID_RealTimeStylus", crate::com::guid("e26b366d-f998-43ce-836f-cb6d904432b0").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave4_sys_diag_storage_sched_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_CorSymWriter_SxS", crate::com::guid("0ae2deb0-f901-478b-bb9f-881ee8066788").to_bytes()),
                ("CLSID_CorMetaDataDispenser", crate::com::guid("e5cb7a31-7512-11d2-89ce-0080c792e5d8").to_bytes()),
                ("CLSID_TaskScheduler", crate::com::guid("0f87369f-a4e5-4cfc-bd3e-73e6154572dd").to_bytes()),
                ("CLSID_CTaskScheduler", crate::com::guid("148bd52a-a2ab-11ce-b11f-00aa00530503").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_tsf_ime_ui_shell_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_PSFactoryBuffer", crate::com::guid("b5f8fb3b-393f-4f7c-84cb-504924c2705a").to_bytes()),
                ("CLSID_CActiveIMM", crate::com::guid("4955dd33-b159-11d0-8fcf-00aa006bcc59").to_bytes()),
                ("CLSID_CActiveIMMAppEx", crate::com::guid("c1ee01f2-b3b6-4a6a-9ddd-e988c088ec82").to_bytes()),
                ("CLSID_CActiveIMMAppEx_Trident", crate::com::guid("50d5107a-d278-4871-8989-f4ceaaf59cfc").to_bytes()),
                ("CLSID_TextInputPanel", crate::com::guid("f9b189d7-228b-4f2b-8650-b97f59e02c8c").to_bytes()),
                ("CLSID_DsObjectPicker", crate::com::guid("17d6ccd8-3b7b-11d2-b9e0-00c04fd8dbf7").to_bytes()),
                ("CLSID_MMCVersionInfo", crate::com::guid("d6fedb1d-cf21-4bd9-af3b-c5468e9c6684").to_bytes()),
                ("CLSID_UserIdentityManager", crate::com::guid("a9ae6c91-1d1b-11d2-b21a-00c04fa357fa").to_bytes()),
                ("CLSID_wb_Neutral", crate::com::guid("369647e0-17b0-11ce-9950-00aa004bbb1f").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_hardware_comms_scan_com_clsids() {
        unsafe {
            let cases: &[(&str, [u8; 16], [u8; 16])] = &[
                (
                    "CLSID_Sti",
                    crate::com::guid("b323f8e0-2e68-11d0-90ea-00aa0060f86c").to_bytes(),
                    crate::com::guid("641bd880-2dc8-11d0-90ea-00aa0060f86c").to_bytes(),
                ),
                (
                    "CLSID_WiaDevMgr",
                    crate::com::guid("a1f4e726-8cf1-11d1-bf92-0060081ed811").to_bytes(),
                    crate::com::guid("5eb2502a-8cf1-11d1-bf92-0060081ed811").to_bytes(),
                ),
                (
                    "CLSID_WiaDevMgr2",
                    crate::com::guid("b6c292bc-7c88-41ee-8b54-8ec92617e599").to_bytes(),
                    crate::com::guid("79c07cf1-cbdd-41ee-8ec3-f00080cada7a").to_bytes(),
                ),
            ];
            for (name, clsid, iid) in cases {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_security_drm_csp_com_clsids() {
        unsafe {
            let iid_ipstore = crate::com::guid("5a6f1ec0-2db1-11d0-8c39-00c04fd9126b").to_bytes();
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_CPStore", crate::com::guid("5a6f1ec3-2db1-11d0-8c39-00c04fd9126b").to_bytes()),
                ("CLSID_PSTORE_ALT", crate::com::guid("5a6f1ebe-2db1-11d0-8c39-00c04fd9126b").to_bytes()),
                ("MS_BASE_PSTPROVIDER_ID", crate::com::guid("df9d8cd0-1501-11d1-8c7a-00c04fc297eb").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_ipstore.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_dx_graphics_legacy_com_clsids() {
        unsafe {
            let cases: &[(&str, [u8; 16], [u8; 16])] = &[
                (
                    "CLSID_DirectX8",
                    crate::com::guid("e7ff1300-96a5-11d3-ac85-00c04fc2c602").to_bytes(),
                    crate::com::guid("e7ff1301-96a5-11d3-ac85-00c04fc2c602").to_bytes(),
                ),
                (
                    "CLSID_D3DX8",
                    crate::com::guid("58356c5d-0bfd-48ed-93c5-f4520b6233de").to_bytes(),
                    crate::com::guid("3ac50043-cf82-4c44-862e-b206b4f03301").to_bytes(),
                ),
            ];
            for (name, clsid, iid) in cases {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_acm_ax_media_codecs_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_MPEGLayer3Decoder", crate::com::guid("38be3000-dbf4-11d0-860e-00a024cfef6d").to_bytes()),
                ("CLSID_Proxy", crate::com::guid("17cca71b-ecd7-11d0-b908-00a0c9223196").to_bytes()),
                ("CLSID_KsClockForwarder", crate::com::guid("877e4351-6fea-11d0-b863-00aa00a216a1").to_bytes()),
                ("CLSID_KsQualityForwarder", crate::com::guid("e05592e4-c0b5-11d0-a439-00a0c9223196").to_bytes()),
                ("CLSID_MSH264EncoderMFT", crate::com::guid("6ca50344-051a-4ded-9779-a43305165e35").to_bytes()),
                ("CLSID_CWMAudioAEC", crate::com::guid("745057c7-f353-4f2d-a7ee-58434477730e").to_bytes()),
                ("CLSID_CFrameRateConvertDmo", crate::com::guid("01f36ce2-0907-4d8b-979d-f151be91c883").to_bytes()),
                ("CLSID_CColorControlDmo", crate::com::guid("798059f0-89ca-4160-b325-aeb48efe4f9a").to_bytes()),
                ("CLSID_VideoProcessorMFT", crate::com::guid("88753b26-5b24-49bd-b2e7-0c445c78c982").to_bytes()),
                ("CLSID_TTSEngineCom", crate::com::guid("c64501f6-e6e6-451f-a150-25d0839bc510").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }

    #[test]
    fn wave5_final_ole_com_db_doc_com_clsids() {
        unsafe {
            let iid_unk = IID_IUNKNOWN_BYTES;
            let clsids: &[(&str, [u8; 16])] = &[
                ("CLSID_DispenserManager", crate::com::guid("ecabb0c0-7f19-11d2-978e-0000f8757e2a").to_bytes()),
                ("CLSID_SharedPropertyGroupManager", crate::com::guid("2a005c11-a5de-11cf-9e66-00aa00a3f464").to_bytes()),
                ("CLSID_NewMoniker", crate::com::guid("ecabafc6-7f19-11d2-978e-0000f8757e2a").to_bytes()),
                ("CLSID_StdFont", crate::com::guid("0be35203-8f91-11ce-9de3-00aa004bb851").to_bytes()),
                ("CLSID_StdPicture", crate::com::guid("0be35204-8f91-11ce-9de3-00aa004bb851").to_bytes()),
                ("CLSID_MSDAINITIALIZE", crate::com::guid("2206cdb0-19c1-11d1-89e0-00c04fd7a829").to_bytes()),
                ("CLSID_DataLinks", crate::com::guid("2206cdb2-19c1-11d1-89e0-00c04fd7a829").to_bytes()),
                ("CLSID_OLEDB_CONVERSIONLIBRARY", crate::com::guid("c8b522d1-5cf3-11ce-ade5-00aa0044773d").to_bytes()),
                ("CLSID_EXTENDEDERRORINFO", crate::com::guid("c8b522cf-5cf3-11ce-ade5-00aa0044773d").to_bytes()),
                ("CLSID_OLEDB_ROWPOSITIONLIBRARY", crate::com::guid("2048eee6-7fa2-11d0-9e6a-00a0c9138c29").to_bytes()),
                ("CLSID_OpcFactory", crate::com::guid("6b2d6ba0-9f3e-4f27-920b-313cc426a39e").to_bytes()),
                ("CLSID_Package", crate::com::guid("f20da720-c02f-11ce-927b-0800095ae340").to_bytes()),
                ("CLSID_MSITStore", crate::com::guid("9d148290-b9c8-11d0-a4cc-0000f80149f6").to_bytes()),
                ("CLSID_ITSProtocol", crate::com::guid("9d148291-b9c8-11d0-a4cc-0000f80149f6").to_bytes()),
                ("CLSID_MSFSStore", crate::com::guid("d54eee56-aaab-11d0-9e1d-00a0c922e6ec").to_bytes()),
                ("CLSID_ITStorage", crate::com::guid("5d02926a-212e-11d0-9df9-00a0c922e6ec").to_bytes()),
                ("CLSID_ActxPrxyPSFactoryBuffer", crate::com::guid("b8da6310-e19b-11d0-933c-00a0c90dcaa9").to_bytes()),
                ("CLSID_IA2ProxyStub", crate::com::guid("01c20f2b-3dd2-400f-949f-ad00bdab1d41").to_bytes()),
            ];
            for (name, clsid) in clsids {
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    clsid.as_ptr(),
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    iid_unk.as_ptr(),
                    &mut obj,
                );
                assert_eq!(hr, S_OK, "CoCreateInstance({name}) failed: 0x{:08x}", hr as u32);
                assert!(!obj.is_null(), "CoCreateInstance({name}) returned null");
                com_call_release(obj);

                let mut cf: *mut c_void = std::ptr::null_mut();
                let hr_cf = CoGetClassObject(
                    clsid.as_ptr(),
                    CLSCTX_INPROC_SERVER,
                    std::ptr::null_mut(),
                    IID_ICLASSFACTORY_BYTES.as_ptr(),
                    &mut cf,
                );
                assert_eq!(hr_cf, S_OK, "CoGetClassObject({name}) failed: 0x{:08x}", hr_cf as u32);
                assert!(!cf.is_null(), "CoGetClassObject({name}) returned null");
                com_call_release(cf);
            }
        }
    }
}
