// Ported from Wine 11.23 dlls/combase/ (LGPL-2.1-or-later)
//! combase.dll: WinRT `HSTRING` runtime, activation & error reporting (`Ro*`,
//! `GetRestrictedErrorInfo`/`SetRestrictedErrorInfo`, `RoGetAgileReference`),
//! COM apartment/context APIs (`CoIncrementMTAUsage`, `CoDecrementMTAUsage`,
//! `CoGetApartmentType`, `CoGetContextToken`), and COM core forwards to `ole32`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_from_table,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IUnknown,
};
use crate::misc::{ole32, oleaut32};
use crate::strings;
use crate::types::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

pub(crate) mod interface;
pub(crate) mod comwin110;
mod objref124;
pub(super) mod ctx171;
mod verifier457;
mod catalog469;
mod agg477;
pub use agg477::{InternalCreateCAggId, InternalCreateIdentityHandler};
// @exports InternalCreateCAggId InternalCreateIdentityHandler
mod ext485;
pub use ext485::{InternalCMLSendReceive, InternalDoATClassCreate, NdrOleInitializeExtension};
// @exports InternalCMLSendReceive InternalDoATClassCreate NdrOleInitializeExtension
pub use ext485::InternalCallerIsAppContainer;
// @exports InternalCallerIsAppContainer
mod surrogate500;
pub use surrogate500::InternalCoRegisterSurrogatedObject;
// @exports InternalCoRegisterSurrogatedObject
mod tracing522;
pub use tracing522::UpdateProcessTracing;
// @exports UpdateProcessTracing
pub use catalog469::GetCatalogHelper;
// @exports GetCatalogHelper
pub use verifier457::{CoVrfCheckThreadState, CoVrfGetThreadState, CoVrfReleaseThreadState};
// @exports CoVrfCheckThreadState CoVrfGetThreadState CoVrfReleaseThreadState
mod light187;
pub use light187::{CoDeactivateObject, CoReactivateObject};
// @exports CoDeactivateObject CoReactivateObject
pub use ctx171::{CoCreateObjectInContext, CoPopServiceDomain, CoPushServiceDomain, DcomChannelSetHResult};
// @exports CoCreateObjectInContext CoPopServiceDomain CoPushServiceDomain DcomChannelSetHResult
pub(super) mod com150;
pub use com150::{ClearCleanupFlag, SetCleanupFlag};
// @exports ClearCleanupFlag SetCleanupFlag
pub use objref124::{
    InternalCompleteObjRef, InternalFillLocalOXIDInfo, InternalFreeObjRef,
    InternalMarshalObjRef, InternalReleaseMarshalObjRef, InternalUnmarshalObjRef,
};
// @exports InternalCompleteObjRef InternalFillLocalOXIDInfo InternalFreeObjRef
// @exports InternalMarshalObjRef InternalReleaseMarshalObjRef InternalUnmarshalObjRef
pub use comwin110::*;
// @exports InternalCCGetClassInformationForDde InternalCCGetClassInformationFromKey
// @exports InternalCCSetDdeServerWindow InternalGetWindowPropInterface InternalRegisterWindowPropInterface
mod retail;
pub use retail::*;
// @exports CoGetApartmentID CoGetProcessIdentifier FreePropVariantArrayWorker GetFuncDescs
// @exports InternalCCFreeUnused InternalIsApartmentInitialized NdrpFindInterface ReleaseFuncDescs
pub use interface::{
    CoDisconnectObject, CoGetInterfaceAndReleaseStream, CoGetMarshalSizeMax, CoGetStandardMarshal,
    CoGetStdMarshalEx, CoMarshalInterThreadInterfaceInStream, CoMarshalInterface, CoReleaseMarshalData,
    CoUnmarshalInterface, InternalCoStdMarshalObject, WdtpInterfacePointer_UserFree,
    WdtpInterfacePointer_UserMarshal, WdtpInterfacePointer_UserMarshal64,
    WdtpInterfacePointer_UserSize, WdtpInterfacePointer_UserSize64,
    WdtpInterfacePointer_UserUnmarshal, WdtpInterfacePointer_UserUnmarshal64,
};
// @exports CoDisconnectObject CoGetInterfaceAndReleaseStream CoGetMarshalSizeMax CoGetStandardMarshal
// @exports CoGetStdMarshalEx CoMarshalInterThreadInterfaceInStream CoMarshalInterface CoReleaseMarshalData
// @exports CoUnmarshalInterface InternalCoStdMarshalObject WdtpInterfacePointer_UserFree
// @exports WdtpInterfacePointer_UserMarshal WdtpInterfacePointer_UserMarshal64
// @exports WdtpInterfacePointer_UserSize WdtpInterfacePointer_UserSize64
// @exports WdtpInterfacePointer_UserUnmarshal WdtpInterfacePointer_UserUnmarshal64

// This Win64 release helper has no packet argument. The two Windows
// exports share one entry point and take the transferred IUnknown.
pub use interface::WdtpInterfacePointer_UserFree as WdtpInterfacePointer_UserFree64;
// @exports WdtpInterfacePointer_UserFree64

mod proxy;
pub use proxy::*;
// @exports ObjectStublessClient3 ObjectStublessClient4 ObjectStublessClient5
// @exports ObjectStublessClient6 ObjectStublessClient7 ObjectStublessClient8
// @exports ObjectStublessClient9 ObjectStublessClient10 ObjectStublessClient11
// @exports ObjectStublessClient12 ObjectStublessClient13 ObjectStublessClient14
// @exports ObjectStublessClient15 ObjectStublessClient16 ObjectStublessClient17
// @exports ObjectStublessClient18 ObjectStublessClient19 ObjectStublessClient20
// @exports ObjectStublessClient21 ObjectStublessClient22 ObjectStublessClient23
// @exports ObjectStublessClient24 ObjectStublessClient25 ObjectStublessClient26
// @exports ObjectStublessClient27 ObjectStublessClient28 ObjectStublessClient29
// @exports ObjectStublessClient30 ObjectStublessClient31 ObjectStublessClient32
// @exports NdrProxyForwardingFunction3 NdrProxyForwardingFunction4 NdrProxyForwardingFunction5
// @exports NdrProxyForwardingFunction6 NdrProxyForwardingFunction7 NdrProxyForwardingFunction8
// @exports NdrProxyForwardingFunction9 NdrProxyForwardingFunction10 NdrProxyForwardingFunction11
// @exports NdrProxyForwardingFunction12 NdrProxyForwardingFunction13 NdrProxyForwardingFunction14
// @exports NdrProxyForwardingFunction15 NdrProxyForwardingFunction16 NdrProxyForwardingFunction17
// @exports NdrProxyForwardingFunction18 NdrProxyForwardingFunction19 NdrProxyForwardingFunction20
// @exports NdrProxyForwardingFunction21 NdrProxyForwardingFunction22 NdrProxyForwardingFunction23
// @exports NdrProxyForwardingFunction24 NdrProxyForwardingFunction25 NdrProxyForwardingFunction26
// @exports NdrProxyForwardingFunction27 NdrProxyForwardingFunction28 NdrProxyForwardingFunction29
// @exports NdrProxyForwardingFunction30 NdrProxyForwardingFunction31 NdrProxyForwardingFunction32

pub(super) mod activation;
pub use activation::InternalCoIsSurrogateProcess;
// @exports InternalCoIsSurrogateProcess
mod com52;
mod cleanup58;
pub use super::ole32::ole98::{
    EnableHookObject, GetHookInterface, HkOleRegisterObject, InternalAppInvokeExceptionFilter,
    InternalCallAsProxyExceptionFilter, InternalCallFrameExceptionFilter, InternalCanMakeOutCall,
    InternalServerExceptionFilter,
};
// @exports EnableHookObject GetHookInterface HkOleRegisterObject InternalAppInvokeExceptionFilter
// @exports InternalCallAsProxyExceptionFilter InternalCallFrameExceptionFilter InternalCanMakeOutCall InternalServerExceptionFilter
pub use cleanup58::{InternalCoRegisterDisconnectCallback, InternalCoUnregisterDisconnectCallback};
// @exports InternalCoRegisterDisconnectCallback InternalCoUnregisterDisconnectCallback
pub use com52::{NdrExtStubInitialize, NdrOleDllGetClassObject, RoReportCapabilityCheckFailure};
// @exports NdrExtStubInitialize NdrOleDllGetClassObject RoReportCapabilityCheckFailure
pub use activation::{
    CoRegisterActivationFilter, CoRegisterChannelHook, CoRegisterSurrogate, CoRegisterSurrogateEx,
    DllDebugObjectRPCHook,
};
// @exports CoRegisterActivationFilter CoRegisterChannelHook CoRegisterSurrogate
// @exports CoRegisterSurrogateEx DllDebugObjectRPCHook

pub(super) mod ole_tls;
pub use ole_tls::{CleanupTlsOleState, InternalTlsAllocData};
// @exports CleanupTlsOleState InternalTlsAllocData

pub(super) mod registration;
pub use registration::RoGetActivatableClassRegistration;
// @exports RoGetActivatableClassRegistration

pub(super) mod runtime;
pub use runtime::{
    CoAllowUnmarshalerCLSID, CoDecodeProxy, CoDisconnectContext, CoGetActivationState,
    CoGetCallState, CoGetCallerTID, CoGetSystemSecurityPermissions, CoInitializeWOW,
    CoInvalidateRemoteMachineBindings, CoIsHandlerConnected, CoIsOle1Class,
    CoQueryAuthenticationServices, DllGetActivationFactory, RoFailFastWithErrorContext,
    RoFailFastWithErrorContextInternal, RoFailFastWithErrorContextInternal2,
    RoGetServerActivatableClasses,
};
// @exports CoAllowUnmarshalerCLSID CoDecodeProxy CoGetActivationState CoGetCallState CoGetCallerTID
// @exports CoGetSystemSecurityPermissions CoInitializeWOW CoDisconnectContext
// @exports CoInvalidateRemoteMachineBindings CoQueryAuthenticationServices CoIsHandlerConnected
// @exports CoIsOle1Class DllGetActivationFactory RoFailFastWithErrorContext
// @exports RoFailFastWithErrorContextInternal RoFailFastWithErrorContextInternal2
// @exports RoGetServerActivatableClasses

mod class_info;
pub use class_info::{CLSIDFromOle1Class, CoGetClassVersion, CoGetModuleType};
// @exports CLSIDFromOle1Class CoGetClassVersion CoGetModuleType

mod irot;
pub use irot::{
    InternalIrotEnumRunning, InternalIrotGetObject, InternalIrotGetTimeOfLastChange,
    InternalIrotIsRunning, InternalIrotNoteChangeTime, InternalIrotRegister, InternalIrotRevoke,
};
// @exports InternalIrotEnumRunning InternalIrotGetObject InternalIrotGetTimeOfLastChange
// @exports InternalIrotIsRunning InternalIrotNoteChangeTime InternalIrotRegister InternalIrotRevoke

mod error;
pub use error::{
    IsErrorPropagationEnabled, RoCaptureErrorContext, RoGetMatchingRestrictedErrorInfo,
    RoInspectCapturedStackBackTrace, RoInspectThreadErrorInfo, RoReportFailedDelegate,
    RoResolveRestrictedErrorInfoReference,
};
// @exports IsErrorPropagationEnabled RoCaptureErrorContext RoGetMatchingRestrictedErrorInfo
// @exports RoInspectCapturedStackBackTrace RoInspectThreadErrorInfo RoReportFailedDelegate
// @exports RoResolveRestrictedErrorInfoReference

pub(super) mod cancel;
pub use cancel::{CoCancelCall, CoGetCancelObject, CoSetCancelObject, CoTestCancel};
// @exports CoCancelCall CoGetCancelObject CoSetCancelObject CoTestCancel

mod wait;
pub use wait::{
    CoRegisterMessageFilter, CoWaitForMultipleHandles, CoWaitForMultipleObjects,
    InternalOleModalLoopBlockFn, InternalSTAInvoke, InternalSetAptCallCtrlOnTlsIfRequired,
};
// @exports CoRegisterMessageFilter CoWaitForMultipleHandles CoWaitForMultipleObjects InternalOleModalLoopBlockFn
// @exports InternalSTAInvoke InternalSetAptCallCtrlOnTlsIfRequired

pub(in crate::misc) mod instance;
pub use instance::{
    CoGetInstanceFromFile, CoGetInstanceFromIStorage,
};
// @exports CoGetInstanceFromFile CoGetInstanceFromIStorage

pub(super) mod lifecycle;
pub use lifecycle::{RoRegisterForApartmentShutdown, RoUnregisterForApartmentShutdown};
// @exports RoRegisterForApartmentShutdown RoUnregisterForApartmentShutdown
pub use lifecycle::{
    CoRegisterInitializeSpy, CoResumeClassObjects, CoRevokeInitializeSpy, CoSuspendClassObjects,
};
// @exports CoRegisterInitializeSpy CoResumeClassObjects CoRevokeInitializeSpy CoSuspendClassObjects

pub(super) mod malloc;
pub use malloc::{
    CoRegisterMallocSpy, CoRevokeMallocSpy,
};
// @exports CoRegisterMallocSpy CoRevokeMallocSpy

mod parameterized;
pub use parameterized::{
    RoFreeParameterizedTypeExtra, RoGetParameterizedTypeInstanceIID,
    RoParameterizedTypeExtraGetTypeSignature,
};
// @exports RoFreeParameterizedTypeExtra RoGetParameterizedTypeInstanceIID
// @exports RoParameterizedTypeExtraGetTypeSignature

mod call_context;
pub use call_context::{
    CoImpersonateClient, CoQueryClientBlanket, CoRevertToSelf,
};
// @exports CoImpersonateClient CoQueryClientBlanket CoRevertToSelf

pub(crate) mod bitmap;
pub use bitmap::{
    HBITMAP_UserFree, HBITMAP_UserMarshal, HBITMAP_UserSize, HBITMAP_UserUnmarshal,
    HPALETTE_UserFree, HPALETTE_UserMarshal, HPALETTE_UserSize, HPALETTE_UserUnmarshal,
};
// @exports HBITMAP_UserFree HBITMAP_UserMarshal HBITMAP_UserSize HBITMAP_UserUnmarshal
// @exports HPALETTE_UserFree HPALETTE_UserMarshal HPALETTE_UserSize HPALETTE_UserUnmarshal

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & IIDs
// ---------------------------------------------------------------------------

const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01F0u32 as i32;
const CO_E_NOT_SUPPORTED: HRESULT = 0x8000_4021u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const COINIT_APARTMENTTHREADED: u32 = 0x2;

// RO_ERROR_REPORTING_FLAGS
const RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS: u32 = 0x1;
const RO_ERROR_REPORTING_FORCEEXCEPTIONS: u32 = 0x2;
const RO_ERROR_REPORTING_USESETERRORINFO: u32 = 0x4;
const RO_ERROR_REPORTING_SUPPRESSSETERRORINFO: u32 = 0x8;
const RO_ERROR_REPORTING_VALID_MASK: u32 = 0xF;

// AgileReferenceOptions
const AGILEREFERENCE_DEFAULT: u32 = 0;
const AGILEREFERENCE_DELAYEDMARSHAL: u32 = 1;

// APTTYPE
const APTTYPE_CURRENT: i32 = -1;
const APTTYPE_STA: i32 = 0;
const APTTYPE_MTA: i32 = 1;
const APTTYPE_MAINSTA: i32 = 3;

// APTTYPEQUALIFIER
const APTTYPEQUALIFIER_NONE: i32 = 0;
const APTTYPEQUALIFIER_IMPLICIT_MTA: i32 = 1;

// Machine types for WindowsInspectString / WindowsInspectString2
const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const IMAGE_FILE_MACHINE_ARMNT: u16 = 0x01C4;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

const IID_IRestrictedErrorInfo: Guid = guid("82ba7092-4c88-427d-a7bc-16dd93feb67e");
const IID_ILanguageExceptionErrorInfo: Guid = guid("04a2dbf3-df83-116c-0946-0812abf6e07d");
const IID_IAgileReference: Guid = guid("c03f6a43-65a4-9818-987e-e0b810d2a6f2");
const IID_INoMarshal: Guid = guid("ecc8691b-c1db-4dc0-855e-65f6c551af49");
const IID_IErrorInfo: Guid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");
const IID_ICreateErrorInfo: Guid = guid("22f03340-547d-101b-8e65-08002b2bd119");
const IID_ISupportErrorInfo: Guid = guid("df0b3d60-548f-101b-8e65-08002b2bd119");
const IID_IContext: Guid = guid("000001c0-0000-0000-c000-000000000046");
const IID_IObjContext: Guid = guid("000001c6-0000-0000-c000-000000000046");
const IID_IContextCallback: Guid = guid("000001da-0000-0000-c000-000000000046");

// ---------------------------------------------------------------------------
// WinRT HSTRING implementation (Wine 11.23 dlls/combase/string.c)
// ---------------------------------------------------------------------------

const HSTRING_REFERENCE_FLAG: u32 = 1;
const HSTRING_PREALLOC_FLAG: u32 = 2;
const HSTRING_MAGIC: u32 = 0x4853_5452; // "HSTR"

static EMPTY_WIDE: u16 = 0;

/// Exact 24-byte `HSTRING_HEADER` layout on x64 (matches Wine `struct hstring_header`).
#[repr(C)]
#[derive(Clone, Copy)]
struct HstringHeader {
    flags: u32,
    length: u32,
    padding1: u32,
    padding2: u32,
    str_ptr: *const u16,
}

const _: () = assert!(std::mem::size_of::<HstringHeader>() == 24);

/// Heap-allocated refcounted HSTRING header + trailing UTF-16 buffer at `HSTRING_BUF_OFFSET`.
#[repr(C)]
struct HstringPrivate {
    header: HstringHeader,
    refcount: AtomicI32,
}

const HSTRING_BUF_OFFSET: usize = std::mem::size_of::<HstringPrivate>();

unsafe fn alloc_hstring(len: u32, flags: u32) -> Option<(*mut HstringPrivate, *mut u16)> {
    let wchar_bytes = (len as usize).checked_add(1)?.checked_mul(2)?;
    let total = HSTRING_BUF_OFFSET.checked_add(wchar_bytes)?;
    let raw = crate::heap::alloc(total, true) as *mut u8;
    if raw.is_null() {
        return None;
    }
    let buf = raw.add(HSTRING_BUF_OFFSET) as *mut u16;
    let priv_ptr = raw as *mut HstringPrivate;
    std::ptr::write(
        priv_ptr,
        HstringPrivate {
            header: HstringHeader {
                flags,
                length: len,
                padding1: HSTRING_MAGIC,
                padding2: 0,
                str_ptr: buf,
            },
            refcount: AtomicI32::new(1),
        },
    );
    std::ptr::write_unaligned(buf.add(len as usize), 0u16);
    Some((priv_ptr, buf))
}

#[inline]
unsafe fn read_hstring_header(h: usize) -> HstringHeader {
    std::ptr::read_unaligned(h as *const HstringHeader)
}

#[inline]
unsafe fn read_hstring_units(h: usize) -> Vec<u16> {
    if h == 0 {
        return Vec::new();
    }
    let hdr = read_hstring_header(h);
    if hdr.length == 0 || hdr.str_ptr.is_null() {
        return Vec::new();
    }
    let len = hdr.length as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(std::ptr::read_unaligned(hdr.str_ptr.add(i)));
    }
    out
}

/// Validate an HSTRING supplied as a collection key or returned by an
/// external property value before copying it or releasing the caller's ref.
pub(super) unsafe fn checked_hstring(handle: usize) -> Result<String, HRESULT> {
    checked_header(handle)?;
    String::from_utf16(&read_hstring_units(handle)).map_err(|_| E_INVALIDARG)
}

unsafe fn checked_header(handle: usize) -> Result<Option<HstringHeader>, HRESULT> {
    use super::oleaut32::marshal::check;
    if handle == 0 {
        return Ok(None);
    }
    let raw = handle as *const u8;
    check(raw, size_of::<HstringHeader>(), false).map_err(|_| E_POINTER)?;
    let h = read_hstring_header(handle);
    if h.padding1 != HSTRING_MAGIC || h.flags & !HSTRING_REFERENCE_FLAG != 0 {
        return Err(E_INVALIDARG);
    }
    let bytes = (h.length as usize + 1) * 2;
    if h.flags == 0
        && (h.str_ptr.cast::<u8>() != raw.wrapping_add(HSTRING_BUF_OFFSET)
            || crate::heap::size(handle as *mut c_void).is_none_or(|n| n < HSTRING_BUF_OFFSET + bytes))
    {
        return Err(E_INVALIDARG);
    }
    check(h.str_ptr.cast(), bytes, false).map_err(|_| E_POINTER)?;
    if h.str_ptr.add(h.length as usize).read_unaligned() != 0 {
        return Err(E_INVALIDARG);
    }
    Ok(Some(h))
}

/// Convert a `combase` `HSTRING` into a Rust `String`.
pub(crate) unsafe fn hstring_to_rust(h: usize) -> String {
    let units = read_hstring_units(h);
    if units.is_empty() {
        String::new()
    } else {
        String::from_utf16_lossy(&units)
    }
}

/// Allocate a `combase` `HSTRING` from a Rust `&str` (`0` for empty string).
pub(crate) unsafe fn rust_to_hstring(s: &str) -> Result<usize, HRESULT> {
    if s.is_empty() {
        return Ok(0);
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out: usize = 0;
    let hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut out);
    if hr < 0 { Err(hr) } else { Ok(out) }
}

pub unsafe extern "win64" fn WindowsCreateString(
    source_string: LPCWSTR,
    length: u32,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(string, 0);
    if length == 0 {
        return S_OK;
    }
    if source_string.is_null() {
        return E_POINTER;
    }
    let Some((priv_ptr, buf)) = alloc_hstring(length, 0) else {
        return E_OUTOFMEMORY;
    };
    std::ptr::copy_nonoverlapping(source_string as *const u8, buf as *mut u8, length as usize * 2);
    std::ptr::write_unaligned(buf.add(length as usize), 0u16);
    std::ptr::write_unaligned(string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsCreateStringReference(
    source_string: LPCWSTR,
    length: u32,
    hstring_header: *mut u8,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() || hstring_header.is_null() {
        return E_INVALIDARG;
    }
    if !source_string.is_null() && std::ptr::read_unaligned(source_string.add(length as usize)) != 0 {
        return E_INVALIDARG;
    }
    if length == 0 {
        std::ptr::write_unaligned(string, 0);
        return S_OK;
    }
    if source_string.is_null() {
        std::ptr::write_unaligned(string, 0);
        return E_POINTER;
    }
    let hdr = HstringHeader {
        flags: HSTRING_REFERENCE_FLAG,
        length,
        padding1: HSTRING_MAGIC,
        padding2: 0,
        str_ptr: source_string,
    };
    std::ptr::write_unaligned(hstring_header as *mut HstringHeader, hdr);
    std::ptr::write_unaligned(string, hstring_header as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsDeleteString(string: usize) -> HRESULT {
    if string == 0 {
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if (hdr.flags & HSTRING_REFERENCE_FLAG) != 0 {
        return S_OK;
    }
    let priv_ptr = string as *mut HstringPrivate;
    if (*priv_ptr).refcount.fetch_sub(1, Ordering::AcqRel) <= 1 {
        crate::heap::free(priv_ptr as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn WindowsDuplicateString(
    string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if (hdr.flags & HSTRING_REFERENCE_FLAG) != 0 {
        return WindowsCreateString(hdr.str_ptr, hdr.length, new_string);
    }
    let priv_ptr = string as *mut HstringPrivate;
    (*priv_ptr).refcount.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(new_string, string);
    S_OK
}

pub unsafe extern "win64" fn WindowsGetStringRawBuffer(
    string: usize,
    length: *mut u32,
) -> LPCWSTR {
    if string == 0 {
        if !length.is_null() {
            std::ptr::write_unaligned(length, 0);
        }
        return &EMPTY_WIDE;
    }
    let hdr = read_hstring_header(string);
    if !length.is_null() {
        std::ptr::write_unaligned(length, hdr.length);
    }
    if hdr.str_ptr.is_null() {
        &EMPTY_WIDE
    } else {
        hdr.str_ptr
    }
}

pub unsafe extern "win64" fn WindowsGetStringLen(string: usize) -> u32 {
    if string == 0 {
        return 0;
    }
    read_hstring_header(string).length
}

pub unsafe extern "win64" fn WindowsIsStringEmpty(string: usize) -> BOOL {
    if string == 0 {
        return TRUE;
    }
    (read_hstring_header(string).length == 0) as BOOL
}

pub unsafe extern "win64" fn WindowsStringHasEmbeddedNull(
    string: usize,
    has_embed_null: *mut BOOL,
) -> HRESULT {
    if has_embed_null.is_null() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(has_embed_null, FALSE);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if !hdr.str_ptr.is_null() {
        for i in 0..hdr.length as usize {
            if std::ptr::read_unaligned(hdr.str_ptr.add(i)) == 0 {
                std::ptr::write_unaligned(has_embed_null, TRUE);
                return S_OK;
            }
        }
    }
    std::ptr::write_unaligned(has_embed_null, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WindowsCompareStringOrdinal(
    string1: usize,
    string2: usize,
    result: *mut i32,
) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    if string1 == string2 {
        std::ptr::write_unaligned(result, 0);
        return S_OK;
    }
    let s1 = read_hstring_units(string1);
    let s2 = read_hstring_units(string2);
    let cmp = match s1.cmp(&s2) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    std::ptr::write_unaligned(result, cmp);
    S_OK
}

pub unsafe extern "win64" fn WindowsConcatString(
    string1: usize,
    string2: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    if string1 == 0 {
        return WindowsDuplicateString(string2, new_string);
    }
    if string2 == 0 {
        return WindowsDuplicateString(string1, new_string);
    }
    let hdr1 = read_hstring_header(string1);
    let hdr2 = read_hstring_header(string2);
    if hdr1.length == 0 && hdr2.length == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let Some(total_len) = hdr1.length.checked_add(hdr2.length) else {
        return E_OUTOFMEMORY;
    };
    let Some((priv_ptr, buf)) = alloc_hstring(total_len, 0) else {
        return E_OUTOFMEMORY;
    };
    if hdr1.length > 0 && !hdr1.str_ptr.is_null() {
        std::ptr::copy_nonoverlapping(
            hdr1.str_ptr as *const u8,
            buf as *mut u8,
            hdr1.length as usize * 2,
        );
    }
    if hdr2.length > 0 && !hdr2.str_ptr.is_null() {
        std::ptr::copy_nonoverlapping(
            hdr2.str_ptr as *const u8,
            buf.add(hdr1.length as usize) as *mut u8,
            hdr2.length as usize * 2,
        );
    }
    std::ptr::write_unaligned(buf.add(total_len as usize), 0u16);
    std::ptr::write_unaligned(new_string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsSubstring(
    string: usize,
    start_index: u32,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let len = WindowsGetStringLen(string);
    if start_index > len {
        return E_BOUNDS;
    }
    if start_index == len {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    WindowsCreateString(hdr.str_ptr.add(start_index as usize), len - start_index, new_string)
}

pub unsafe extern "win64" fn WindowsSubstringWithSpecifiedLength(
    string: usize,
    start_index: u32,
    length: u32,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let total = WindowsGetStringLen(string);
    let Some(end) = start_index.checked_add(length) else {
        return E_BOUNDS;
    };
    if end > total {
        return E_BOUNDS;
    }
    if length == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    WindowsCreateString(hdr.str_ptr.add(start_index as usize), length, new_string)
}

pub unsafe extern "win64" fn WindowsTrimStringStart(
    string: usize,
    trim_string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() || trim_string == 0 {
        return E_INVALIDARG;
    }
    let trim_units = read_hstring_units(trim_string);
    if trim_units.is_empty() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    let mut start = 0usize;
    let total = hdr.length as usize;
    while start < total {
        let ch = std::ptr::read_unaligned(hdr.str_ptr.add(start));
        if !trim_units.contains(&ch) {
            break;
        }
        start += 1;
    }
    if start > 0 {
        WindowsCreateString(hdr.str_ptr.add(start), (total - start) as u32, new_string)
    } else {
        WindowsDuplicateString(string, new_string)
    }
}

pub unsafe extern "win64" fn WindowsTrimStringEnd(
    string: usize,
    trim_string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() || trim_string == 0 {
        return E_INVALIDARG;
    }
    let trim_units = read_hstring_units(trim_string);
    if trim_units.is_empty() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    let total = hdr.length as usize;
    let mut end = total;
    while end > 0 {
        let ch = std::ptr::read_unaligned(hdr.str_ptr.add(end - 1));
        if !trim_units.contains(&ch) {
            break;
        }
        end -= 1;
    }
    if end < total {
        WindowsCreateString(hdr.str_ptr, end as u32, new_string)
    } else {
        WindowsDuplicateString(string, new_string)
    }
}

pub unsafe extern "win64" fn WindowsReplaceString(
    string: usize,
    string_replaced: usize,
    string_replace_with: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let needle = read_hstring_units(string_replaced);
    if needle.is_empty() {
        return E_INVALIDARG;
    }
    let haystack = read_hstring_units(string);
    if haystack.is_empty() {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let replacement = read_hstring_units(string_replace_with);
    let mut result = Vec::with_capacity(haystack.len());
    let mut i = 0usize;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && haystack[i..i + needle.len()] == needle[..] {
            result.extend_from_slice(&replacement);
            i += needle.len();
        } else {
            result.push(haystack[i]);
            i += 1;
        }
    }
    WindowsCreateString(result.as_ptr(), result.len() as u32, new_string)
}

pub unsafe extern "win64" fn WindowsPreallocateStringBuffer(
    length: u32,
    mutable_buffer: *mut *mut u16,
    buffer_handle: *mut usize,
) -> HRESULT {
    if mutable_buffer.is_null() || buffer_handle.is_null() {
        return E_POINTER;
    }
    if length == 0 {
        std::ptr::write_unaligned(mutable_buffer, &EMPTY_WIDE as *const u16 as *mut u16);
        std::ptr::write_unaligned(buffer_handle, 0);
        return S_OK;
    }
    let Some((_priv_ptr, buf)) = alloc_hstring(length, HSTRING_PREALLOC_FLAG) else {
        std::ptr::write_unaligned(mutable_buffer, std::ptr::null_mut());
        std::ptr::write_unaligned(buffer_handle, 0);
        return E_OUTOFMEMORY;
    };
    std::ptr::write_unaligned(mutable_buffer, buf);
    std::ptr::write_unaligned(buffer_handle, buf as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsPromoteStringBuffer(
    buffer_handle: usize,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(string, 0);
    if buffer_handle == 0 {
        return S_OK;
    }
    if buffer_handle < HSTRING_BUF_OFFSET {
        return E_INVALIDARG;
    }
    let raw = (buffer_handle as *mut u8).sub(HSTRING_BUF_OFFSET);
    if (raw as usize) % std::mem::align_of::<HstringPrivate>() != 0 {
        return E_INVALIDARG;
    }
    let priv_ptr = raw as *mut HstringPrivate;
    let hdr = std::ptr::read_unaligned(std::ptr::addr_of!((*priv_ptr).header));
    if hdr.padding1 != HSTRING_MAGIC
        || (hdr.flags & HSTRING_REFERENCE_FLAG) != 0
        || (hdr.flags & HSTRING_PREALLOC_FLAG) == 0
        || hdr.str_ptr != buffer_handle as *const u16
        || (*priv_ptr).refcount.load(Ordering::Acquire) != 1
    {
        return E_INVALIDARG;
    }
    let buf = buffer_handle as *const u16;
    if std::ptr::read_unaligned(buf.add(hdr.length as usize)) != 0 {
        return E_INVALIDARG;
    }
    (*priv_ptr).header.flags = 0;
    std::ptr::write_unaligned(string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsDeleteStringBuffer(buffer_handle: usize) -> HRESULT {
    if buffer_handle == 0 {
        return S_OK;
    }
    if buffer_handle < HSTRING_BUF_OFFSET {
        return E_INVALIDARG;
    }
    let raw = (buffer_handle as *mut u8).sub(HSTRING_BUF_OFFSET);
    if (raw as usize) % std::mem::align_of::<HstringPrivate>() != 0 {
        return E_INVALIDARG;
    }
    let priv_ptr = raw as *mut HstringPrivate;
    let hdr = std::ptr::read_unaligned(std::ptr::addr_of!((*priv_ptr).header));
    if hdr.padding1 != HSTRING_MAGIC
        || (hdr.flags & HSTRING_REFERENCE_FLAG) != 0
        || (hdr.flags & HSTRING_PREALLOC_FLAG) == 0
        || hdr.str_ptr != buffer_handle as *const u16
    {
        return E_INVALIDARG;
    }
    WindowsDeleteString(raw as usize)
}

unsafe fn inspect_hstring_common(
    target_hstring: u64,
    machine: u16,
    callback: usize,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut u64,
    is_64bit_out: bool,
) -> HRESULT {
    if length.is_null() || target_string_address.is_null() {
        return E_POINTER;
    }
    if callback == 0 {
        return E_INVALIDARG;
    }
    let hdr_size: u32 = match machine {
        IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64 => 24,
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_ARMNT => 20,
        _ => return E_INVALIDARG,
    };
    if target_hstring == 0 {
        std::ptr::write_unaligned(length, 0);
        if is_64bit_out {
            std::ptr::write_unaligned(target_string_address, 0u64);
        } else {
            std::ptr::write_unaligned(target_string_address as *mut usize, 0usize);
        }
        return S_OK;
    }
    let mut buf = [0u8; 24];
    let hr = crate::call_guest8(
        callback,
        context as u64,
        target_hstring,
        hdr_size as u64,
        buf.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let str_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let str_addr: u64 = if hdr_size == 24 {
        u64::from_le_bytes([
            buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
        ])
    } else {
        u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as u64
    };
    std::ptr::write_unaligned(length, str_len);
    if is_64bit_out {
        std::ptr::write_unaligned(target_string_address, str_addr);
    } else {
        std::ptr::write_unaligned(target_string_address as *mut usize, str_addr as usize);
    }
    S_OK
}

pub unsafe extern "win64" fn WindowsInspectString(
    target_hstring: usize,
    machine: u16,
    callback: *const c_void,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut usize,
) -> HRESULT {
    inspect_hstring_common(
        target_hstring as u64,
        machine,
        callback as usize,
        context,
        length,
        target_string_address as *mut u64,
        false,
    )
}

pub unsafe extern "win64" fn WindowsInspectString2(
    target_hstring: u64,
    machine: u16,
    callback: *const c_void,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut u64,
) -> HRESULT {
    inspect_hstring_common(
        target_hstring,
        machine,
        callback as usize,
        context,
        length,
        target_string_address,
        true,
    )
}

// ---------------------------------------------------------------------------
// Apartment, MTA Usage, and Context Token tracking
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AptModel {
    Sta { is_main: bool },
    Mta,
}

thread_local! {
    static STA_CONTEXT_TOKEN: Arc<ContextOwner> = Arc::new(ContextOwner(new_context_obj()));
}

// Hold one native reference throughout the owner's lifetime. Another
// thread retrieving the main STA pins the owner across QueryInterface.
struct ContextOwner(usize);

impl Drop for ContextOwner {
    fn drop(&mut self) {
        unsafe { context_release(self.0 as *mut ContextObj); }
    }
}

static MAIN_STA_TOKEN: Mutex<Option<Arc<ContextOwner>>> = Mutex::new(None);
static MTA_USAGE_COOKIES: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static NEXT_COOKIE_ID: AtomicUsize = AtomicUsize::new(0x1000);

// COM apartment context object returned by CoGetContextToken.
// Dual-vtable layout matching Wine `dlls/combase/combase.c` (`struct thread_context`):
//   - Primary subobject (`vtbl_obj_context`): IObjContext / IContext (14 slots: 0..=2 IUnknown,
//     3 SetProperty, 4 RemoveProperty, 5 GetProperty, 6 EnumContextProps, 7..=13 Reserved1..7)
//   - Secondary subobject (`vtbl_callback`): IContextCallback (4 slots: 0..=2 IUnknown,
//     3 ContextCallback)
#[repr(C)]
struct ContextObj {
    vtbl_obj_context: *const usize,
    vtbl_callback: *const usize,
    refs: AtomicU32,
}

static OBJ_CONTEXT_VTBL: OnceLock<[usize; 14]> = OnceLock::new();
static CONTEXT_CALLBACK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn context_from_callback(p: *mut c_void) -> *mut ContextObj {
    let off = std::mem::offset_of!(ContextObj, vtbl_callback);
    (p as *mut u8).sub(off) as *mut ContextObj
}

unsafe extern "win64" fn obj_context_qi(
    this: *mut ContextObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || crate::kernel32::memory::inaccessible(ppv as usize, 8, true).is_some() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || crate::kernel32::memory::inaccessible(riid as usize, 16, false).is_some() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IObjContext
        || iid == IID_IContext
        || iid == IID_IAgileObject
    {
        context_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IContextCallback {
        context_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).vtbl_callback) as *mut c_void,
        );
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn context_add_ref(this: *mut ContextObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn context_release(this: *mut ContextObj) -> u32 {
    let remaining = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if remaining == 0 {
        drop(Box::from_raw(this));
    }
    remaining
}

unsafe extern "win64" fn callback_add_ref(this: *mut c_void) -> u32 {
    context_add_ref(context_from_callback(this))
}

unsafe extern "win64" fn callback_release(this: *mut c_void) -> u32 {
    context_release(context_from_callback(this))
}

unsafe extern "win64" fn obj_context_set_property(
    _this: *mut ContextObj,
    _rpolicy_id: *const Guid,
    _flags: u32,
    _p_unk: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_remove_property(
    _this: *mut ContextObj,
    _rpolicy_id: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_get_property(
    _this: *mut ContextObj,
    _rguid: *const Guid,
    p_flags: *mut u32,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if !p_flags.is_null() {
        std::ptr::write_unaligned(p_flags, 0);
    }
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_enum_props(
    _this: *mut ContextObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_reserved(_this: *mut ContextObj) {}

unsafe extern "win64" fn cb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    obj_context_qi(context_from_callback(this), riid, ppv)
}

unsafe extern "win64" fn context_callback(
    this: *mut c_void,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    _riid: *const Guid,
    _i_method: i32,
    _p_unk: *mut c_void,
) -> HRESULT {
    if pfn_callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(active) = current_context_token() else {
        return CO_E_NOTINITIALIZED;
    };
    if active != context_from_callback(this) as usize {
        log::warn!("IContextCallback cannot switch to another apartment without a COM proxy");
        return 0x8001_010eu32 as i32; // RPC_E_WRONG_THREAD
    }
    let callback = match interface::validate_function(pfn_callback as usize) {
        Ok(callback) => callback,
        Err(hr) => return hr,
    };
    crate::call_guest8(callback, p_param as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
}

fn obj_context_vtbl() -> *const usize {
    register_vtable_once(&OBJ_CONTEXT_VTBL, || {
        let rsv = obj_context_reserved as *const () as usize;
        [
            obj_context_qi as *const () as usize,
            context_add_ref as *const () as usize,
            context_release as *const () as usize,
            obj_context_set_property as *const () as usize,
            obj_context_remove_property as *const () as usize,
            obj_context_get_property as *const () as usize,
            obj_context_enum_props as *const () as usize,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
        ]
    })
}

fn context_callback_vtbl() -> *const usize {
    register_vtable_once(&CONTEXT_CALLBACK_VTBL, || {
        [
            cb_qi as *const () as usize,
            callback_add_ref as *const () as usize,
            callback_release as *const () as usize,
            context_callback as *const () as usize,
        ]
    })
}

fn new_context_obj() -> usize {
    Box::into_raw(Box::new(ContextObj {
        vtbl_obj_context: obj_context_vtbl(),
        vtbl_callback: context_callback_vtbl(),
        refs: AtomicU32::new(1),
    })) as usize
}

static MTA_CONTEXT_TOKEN: LazyLock<usize> = LazyLock::new(new_context_obj);

fn has_implicit_mta() -> bool {
    PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner()).mta_users != 0
}

pub unsafe extern "win64" fn CoIncrementMTAUsage(cookie: *mut *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let id = NEXT_COOKIE_ID.fetch_add(8, Ordering::Relaxed);
    retain_proxy_registry(true);
    MTA_USAGE_COOKIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id);
    std::ptr::write_unaligned(cookie, id as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CoDecrementMTAUsage(cookie: *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let removed = MTA_USAGE_COOKIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(cookie as usize));
    if removed {
        if let Some(id) = release_proxy_registry(true) {
            retire_apartment(id);
        }
        S_OK
    } else {
        E_INVALIDARG
    }
}

pub unsafe extern "win64" fn CoGetApartmentType(
    apt_type: *mut i32,
    qualifier: *mut i32,
) -> HRESULT {
    if apt_type.is_null() || qualifier.is_null() {
        return E_INVALIDARG;
    }
    let model = PROXY_APARTMENT.with(|p| p.borrow().as_ref().map(|a| a.model));
    match model {
        Some(AptModel::Mta) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_MTA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        Some(AptModel::Sta { is_main: true }) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_MAINSTA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        Some(AptModel::Sta { is_main: false }) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_STA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        None => {
            if has_implicit_mta() {
                std::ptr::write_unaligned(apt_type, APTTYPE_MTA);
                std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_IMPLICIT_MTA);
                S_OK
            } else {
                std::ptr::write_unaligned(apt_type, APTTYPE_CURRENT);
                std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
                CO_E_NOTINITIALIZED
            }
        }
    }
}

fn current_context_token() -> Option<usize> {
    ctx171::current_service_context_token().or_else(ctx171::default_apartment_context_token)
}

pub unsafe extern "win64" fn CoGetContextToken(token: *mut usize) -> HRESULT {
    if token.is_null() || crate::kernel32::memory::inaccessible(token as usize, 8, true).is_some() {
        return E_POINTER;
    }
    let Some(context) = current_context_token() else {
        return CO_E_NOTINITIALIZED;
    };
    token.write_unaligned(context);
    S_OK
}

// Query the active apartment's token without creating a new identity. The
// QI path owns the reference returned to the caller, the token is borrowed.
pub unsafe extern "win64" fn CoGetObjectContext(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || crate::kernel32::memory::inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    write_null_out(out);
    if let Some(hr) = ctx171::query_active_service_context(iid, out) {
        return hr;
    }
    let Some(token) = ctx171::default_apartment_context_token() else {
        return CO_E_NOTINITIALIZED;
    };
    obj_context_qi(token as *mut ContextObj, iid, out)
}

// Microsoft Learn CoGetDefaultContext (combaseapi.h) excludes APTTYPE_STA.
// An apartment's default context has no COM+ configuration services.
pub unsafe extern "win64" fn CoGetDefaultContext(
    apartment: i32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || crate::kernel32::memory::inaccessible(out as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if iid.is_null() || crate::kernel32::memory::inaccessible(iid as usize, 16, false).is_some()
        || !matches!(apartment, APTTYPE_CURRENT | APTTYPE_MTA | 2 | APTTYPE_MAINSTA)
    {
        return E_INVALIDARG;
    }
    let Some(current) = ctx171::default_apartment_context_token() else {
        return CO_E_NOTINITIALIZED;
    };
    let token = match apartment {
        APTTYPE_CURRENT => current,
        APTTYPE_MTA => *MTA_CONTEXT_TOKEN,
        APTTYPE_MAINSTA => {
            let main = MAIN_STA_TOKEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let Some(main) = main else {
                return CO_E_NOTINITIALIZED;
            };
            return obj_context_qi(main.0 as *mut ContextObj, iid, out);
        }
        _ => {
            log::warn!("CoGetDefaultContext has no neutral apartment service");
            return E_NOINTERFACE;
        }
    };
    obj_context_qi(token as *mut ContextObj, iid, out)
}

pub unsafe extern "win64" fn RoGetApartmentIdentifier(identifier: *mut u64) -> HRESULT {
    if identifier.is_null() {
        return E_INVALIDARG;
    }
    let Some(id) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    identifier.write_unaligned(id.number());
    S_OK
}

// ---------------------------------------------------------------------------
// WinRT Activation (`RoInitialize`, `RoUninitialize`, `RoGetActivationFactory`, ...)
// ---------------------------------------------------------------------------

struct RegisteredWinRtFactory {
    callback: usize,
}

static RO_REGISTERED_FACTORIES: LazyLock<Mutex<HashMap<usize, Vec<(String, RegisteredWinRtFactory)>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_RO_COOKIE: AtomicUsize = AtomicUsize::new(0x2000);

pub unsafe extern "win64" fn RoInitialize(init_type: u32) -> HRESULT {
    const COINIT_DISABLE_OLE1DDE: u32 = 4;
    match init_type {
        0 => CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE),
        1 => CoInitializeEx(std::ptr::null_mut(), 0),
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn RoUninitialize() {
    CoUninitialize();
}

pub unsafe extern "win64" fn RoRegisterActivationFactories(
    activatable_class_ids: *const usize,
    activation_factory_callbacks: *const usize,
    count: u32,
    cookie: *mut usize,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(cookie, 0);
    if count == 0 || activatable_class_ids.is_null() || activation_factory_callbacks.is_null() {
        return E_INVALIDARG;
    }
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let hstr = std::ptr::read_unaligned(activatable_class_ids.add(i));
        let cb = std::ptr::read_unaligned(activation_factory_callbacks.add(i));
        let name = hstring_to_rust(hstr);
        if name.is_empty() || cb == 0 {
            return E_INVALIDARG;
        }
        entries.push((name, RegisteredWinRtFactory { callback: cb }));
    }
    let id = NEXT_RO_COOKIE.fetch_add(8, Ordering::Relaxed);
    RO_REGISTERED_FACTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, entries);
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

pub unsafe extern "win64" fn RoRevokeActivationFactories(cookie: usize) {
    if cookie != 0 {
        RO_REGISTERED_FACTORIES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cookie);
    }
}

pub unsafe extern "win64" fn RoGetActivationFactory(
    activatable_class_id: usize,
    iid: *const u8,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    if class_name.is_empty() {
        return REGDB_E_CLASSNOTREG;
    }

    // 1. Check callbacks registered via RoRegisterActivationFactories (invoke outside lock).
    let cb_opt = {
        let map = RO_REGISTERED_FACTORIES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.values().flatten().find_map(|(name, reg)| {
            if name == &class_name {
                Some(reg.callback)
            } else {
                None
            }
        })
    };
    if let Some(cb) = cb_opt {
        let mut act_factory: *mut c_void = std::ptr::null_mut();
        let hr = crate::call_guest8(
            cb,
            activatable_class_id as u64,
            (&mut act_factory as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 || act_factory.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        let qhr = com_call_qi(act_factory, iid as *const Guid, factory);
        com_call_release(act_factory);
        return qhr;
    }

    // 2. Check built-in WinRT classes exposed by `wintypes`.
    if let Some(hr) = crate::misc::wintypes::try_get_activation_factory(
        &class_name,
        iid as *const Guid,
        factory,
    ) {
        return hr;
    }

    // Both activation surfaces share the same counted HSTRING.
    ole32::RoGetActivationFactory(activatable_class_id, iid, factory)
}

pub unsafe extern "win64" fn RoActivateInstance(
    activatable_class_id: usize,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    let mut factory: *mut c_void = std::ptr::null_mut();
    let act_iid = IID_IActivationFactory.to_bytes();
    let hr = RoGetActivationFactory(activatable_class_id, act_iid.as_ptr(), &mut factory);
    if hr < 0 || factory.is_null() {
        return if hr < 0 { hr } else { REGDB_E_CLASSNOTREG };
    }
    let vtbl = std::ptr::read_unaligned(factory as *const *const usize);
    let activate_fn = if vtbl.is_null() {
        0
    } else {
        std::ptr::read_unaligned(vtbl.add(6))
    };
    let ahr = if activate_fn == 0 {
        E_NOTIMPL
    } else {
        crate::call_guest8(activate_fn, factory as u64, instance as u64, 0, 0, 0, 0, 0, 0)
            as HRESULT
    };
    com_call_release(factory);
    ahr
}

// ---------------------------------------------------------------------------
// WinRT Error Reporting & IRestrictedErrorInfo
// ---------------------------------------------------------------------------

static RO_ERROR_FLAGS: AtomicU32 = AtomicU32::new(RO_ERROR_REPORTING_USESETERRORINFO);

struct ThreadRestrictedErrorInfo(Cell<*mut c_void>);

impl Drop for ThreadRestrictedErrorInfo {
    fn drop(&mut self) {
        let p = self.0.replace(std::ptr::null_mut());
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

thread_local! {
    static THREAD_RESTRICTED_ERROR_INFO: ThreadRestrictedErrorInfo =
        const { ThreadRestrictedErrorInfo(Cell::new(std::ptr::null_mut())) };
}

struct RestrictedErrorData {
    error: HRESULT,
    description: Vec<u16>,
    restricted_description: Vec<u16>,
    capability_sid: Vec<u16>,
    reference: Vec<u16>,
    frames: OnceLock<Box<[u64]>>,
    lang_exception: *mut c_void,
}

impl Drop for RestrictedErrorData {
    fn drop(&mut self) {
        if !self.lang_exception.is_null() {
            unsafe {
                com_call_release(self.lang_exception);
            }
            self.lang_exception = std::ptr::null_mut();
        }
    }
}

#[repr(C)]
struct RestrictedErrorObj {
    vtbl_rei: *const usize,
    vtbl_lei: *const usize,
    refs: AtomicU32,
    trace: error::Trace,
    data: RestrictedErrorData,
}

static REI_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static LEI_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn alloc_bstr_from_u16(units: &[u16]) -> *mut u16 {
    if units.is_empty() {
        return std::ptr::null_mut();
    }
    oleaut32::SysAllocStringLen(units.as_ptr(), units.len() as u32)
}

unsafe extern "win64" fn rei_qi(
    this: *mut RestrictedErrorObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IRestrictedErrorInfo || iid == IID_IAgileObject {
        rei_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ILanguageExceptionErrorInfo {
        rei_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_lei) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn rei_add_ref(this: *mut RestrictedErrorObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn rei_release(this: *mut RestrictedErrorObj) -> u32 {
    error::release(this)
}

unsafe extern "win64" fn rei_get_error_details(
    this: *mut RestrictedErrorObj,
    description: *mut *mut u16,
    error: *mut HRESULT,
    restricted_description: *mut *mut u16,
    capability_sid: *mut *mut u16,
) -> HRESULT {
    if description.is_null()
        || error.is_null()
        || restricted_description.is_null()
        || capability_sid.is_null()
    {
        return E_POINTER;
    }
    let data = &(*this).data;
    std::ptr::write_unaligned(description, alloc_bstr_from_u16(&data.description));
    std::ptr::write_unaligned(error, data.error);
    std::ptr::write_unaligned(
        restricted_description,
        alloc_bstr_from_u16(&data.restricted_description),
    );
    std::ptr::write_unaligned(capability_sid, alloc_bstr_from_u16(&data.capability_sid));
    S_OK
}

unsafe extern "win64" fn rei_get_reference(
    this: *mut RestrictedErrorObj,
    reference: *mut *mut u16,
) -> HRESULT {
    if reference.is_null() {
        return E_POINTER;
    }
    let data = &(*this).data;
    std::ptr::write_unaligned(reference, alloc_bstr_from_u16(&data.reference));
    S_OK
}

unsafe fn rei_from_lei(lei: *mut c_void) -> *mut RestrictedErrorObj {
    let offset = std::mem::offset_of!(RestrictedErrorObj, vtbl_lei);
    (lei as *mut u8).sub(offset) as *mut RestrictedErrorObj
}

unsafe extern "win64" fn lei_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    rei_qi(rei_from_lei(this), riid, ppv)
}

unsafe extern "win64" fn lei_add_ref(this: *mut c_void) -> u32 {
    rei_add_ref(rei_from_lei(this))
}

unsafe extern "win64" fn lei_release(this: *mut c_void) -> u32 {
    rei_release(rei_from_lei(this))
}

unsafe extern "win64" fn lei_get_language_exception(
    this: *mut c_void,
    language_exception: *mut *mut c_void,
) -> HRESULT {
    if language_exception.is_null() {
        return E_POINTER;
    }
    let obj = rei_from_lei(this);
    let ex = (*obj).data.lang_exception;
    if !ex.is_null() {
        com_call_add_ref(ex);
    }
    std::ptr::write_unaligned(language_exception, ex);
    S_OK
}

fn rei_vtbl() -> *const usize {
    register_vtable_once(&REI_VTBL, || {
        [
            rei_qi as *const () as usize,
            rei_add_ref as *const () as usize,
            rei_release as *const () as usize,
            rei_get_error_details as *const () as usize,
            rei_get_reference as *const () as usize,
        ]
    })
}

fn lei_vtbl() -> *const usize {
    register_vtable_once(&LEI_VTBL, || {
        [
            lei_qi as *const () as usize,
            lei_add_ref as *const () as usize,
            lei_release as *const () as usize,
            lei_get_language_exception as *const () as usize,
        ]
    })
}

unsafe fn create_restricted_error_info(
    error: HRESULT,
    message: Vec<u16>,
    language_exception: *mut c_void,
) -> *mut c_void {
    if !language_exception.is_null() {
        com_call_add_ref(language_exception);
    }
    let desc = if message.is_empty() {
        strings::to_wide(&format!("Error 0x{:08X}", error as u32))
    } else {
        message.clone()
    };
    let obj = Box::into_raw(Box::new(RestrictedErrorObj {
        vtbl_rei: rei_vtbl(),
        vtbl_lei: lei_vtbl(),
        refs: AtomicU32::new(1),
        trace: error::Trace::new(),
        data: RestrictedErrorData {
            error,
            description: desc,
            restricted_description: message,
            capability_sid: Vec::new(),
            reference: error::reference(),
            frames: OnceLock::new(),
            lang_exception: language_exception,
        },
    }));
    if !error::register(obj) {
        drop(Box::from_raw(obj));
        return std::ptr::null_mut();
    }
    obj as *mut c_void
}

unsafe fn originate_error_inner(
    error: HRESULT,
    message: Vec<u16>,
    language_exception: *mut c_void,
) -> BOOL {
    if error >= 0 {
        return FALSE;
    }
    let flags = RO_ERROR_FLAGS.load(Ordering::Acquire);
    if (flags & RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) == 0 {
        let info = create_restricted_error_info(error, message, language_exception);
        if info.is_null() {
            return FALSE;
        }
        let result = SetRestrictedErrorInfo(info);
        com_call_release(info);
        if result < 0 {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn RoOriginateError(error: HRESULT, message: usize) -> BOOL {
    let units = read_hstring_units(message);
    originate_error_inner(error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoOriginateErrorW(
    error: HRESULT,
    cch_max: u32,
    message: LPCWSTR,
) -> BOOL {
    if error >= 0 {
        return FALSE;
    }
    let mut units = Vec::new();
    if !message.is_null() {
        let limit = if cch_max == 0 { 512 } else { (cch_max as usize).min(512) };
        for i in 0..limit {
            let ch = std::ptr::read_unaligned(message.add(i));
            if ch == 0 {
                break;
            }
            units.push(ch);
        }
    }
    originate_error_inner(error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoOriginateLanguageException(
    error: HRESULT,
    message: usize,
    language_exception: *mut c_void,
) -> BOOL {
    let units = read_hstring_units(message);
    originate_error_inner(error, units, language_exception)
}

pub unsafe extern "win64" fn RoTransformError(
    old_error: HRESULT,
    new_error: HRESULT,
    message: usize,
) -> BOOL {
    if old_error == new_error || (old_error >= 0 && new_error >= 0) {
        return FALSE;
    }
    let units = read_hstring_units(message);
    originate_error_inner(new_error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoTransformErrorW(
    old_error: HRESULT,
    new_error: HRESULT,
    cch_max: u32,
    message: LPCWSTR,
) -> BOOL {
    if old_error == new_error || (old_error >= 0 && new_error >= 0) {
        return FALSE;
    }
    RoOriginateErrorW(new_error, cch_max, message)
}

pub unsafe extern "win64" fn RoClearError() {
    let _ = SetRestrictedErrorInfo(std::ptr::null_mut());
}

pub unsafe extern "win64" fn RoGetErrorReportingFlags(pflags: *mut u32) -> HRESULT {
    if pflags.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pflags, RO_ERROR_FLAGS.load(Ordering::Acquire));
    S_OK
}

pub unsafe extern "win64" fn RoSetErrorReportingFlags(flags: u32) -> HRESULT {
    if (flags & !RO_ERROR_REPORTING_VALID_MASK) != 0 {
        return E_INVALIDARG;
    }
    if (flags & RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS) != 0
        && (flags & RO_ERROR_REPORTING_FORCEEXCEPTIONS) != 0
    {
        return E_INVALIDARG;
    }
    if (flags & RO_ERROR_REPORTING_USESETERRORINFO) != 0
        && (flags & RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) != 0
    {
        return E_INVALIDARG;
    }
    RO_ERROR_FLAGS.store(flags, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn RoReportUnhandledError(info: *mut c_void) -> HRESULT {
    error::report(info)
}

pub unsafe extern "win64" fn SetRestrictedErrorInfo(info: *mut c_void) -> HRESULT {
    if !info.is_null() && super::ole32::thread_state_closing() {
        return E_UNEXPECTED;
    }
    let Ok(old) = THREAD_RESTRICTED_ERROR_INFO.try_with(|slot| {
        if !info.is_null() {
            com_call_add_ref(info);
        }
        slot.0.replace(info)
    }) else {
        return S_OK;
    };
    if error::current_system_object() != 0 {
        let mut tls = std::ptr::null_mut();
        // The independent OLE TLS view is optional for ordinary error info.
        let _ = InternalTlsAllocData(&mut tls);
    } else {
        ole_tls::refresh();
    }
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

pub unsafe extern "win64" fn GetRestrictedErrorInfo(info: *mut *mut c_void) -> HRESULT {
    if info.is_null() {
        return E_POINTER;
    }
    let cur = THREAD_RESTRICTED_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    ole_tls::refresh();
    std::ptr::write_unaligned(info, cur);
    if cur.is_null() { S_FALSE } else { S_OK }
}

// ---------------------------------------------------------------------------
// Standard COM IErrorInfo / ICreateErrorInfo / ISupportErrorInfo (errorinfo.c)
// ---------------------------------------------------------------------------

struct ErrorInfoData {
    guid: Guid,
    source: Vec<u16>,
    description: Vec<u16>,
    help_file: Vec<u16>,
    help_context: u32,
}

#[repr(C)]
struct ErrorInfoObj {
    vtbl_err: *const usize,
    vtbl_create: *const usize,
    vtbl_support: *const usize,
    refs: AtomicU32,
    data: Mutex<ErrorInfoData>,
}

static ERR_INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static CREATE_ERR_INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static SUPPORT_ERR_INFO_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn errinfo_qi(
    this: *mut ErrorInfoObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ICreateErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else if iid == IID_ISupportErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_support) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn errinfo_add_ref(this: *mut ErrorInfoObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn errinfo_release(this: *mut ErrorInfoObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn errinfo_get_guid(this: *mut ErrorInfoObj, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let g = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).guid;
    std::ptr::write_unaligned(out, g);
    S_OK
}

unsafe extern "win64" fn errinfo_get_source(this: *mut ErrorInfoObj, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).source.clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_description(
    this: *mut ErrorInfoObj,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_help_file(
    this: *mut ErrorInfoObj,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .help_file
        .clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_help_context(this: *mut ErrorInfoObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let ctx = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).help_context;
    std::ptr::write_unaligned(out, ctx);
    S_OK
}

unsafe fn errinfo_from_create(p: *mut c_void) -> *mut ErrorInfoObj {
    let off = std::mem::offset_of!(ErrorInfoObj, vtbl_create);
    (p as *mut u8).sub(off) as *mut ErrorInfoObj
}

unsafe fn errinfo_from_support(p: *mut c_void) -> *mut ErrorInfoObj {
    let off = std::mem::offset_of!(ErrorInfoObj, vtbl_support);
    (p as *mut u8).sub(off) as *mut ErrorInfoObj
}

unsafe extern "win64" fn cerrinfo_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    errinfo_qi(errinfo_from_create(p), riid, ppv)
}
unsafe extern "win64" fn cerrinfo_add_ref(p: *mut c_void) -> u32 {
    errinfo_add_ref(errinfo_from_create(p))
}
unsafe extern "win64" fn cerrinfo_release(p: *mut c_void) -> u32 {
    errinfo_release(errinfo_from_create(p))
}
unsafe extern "win64" fn cerrinfo_set_guid(p: *mut c_void, g: *const Guid) -> HRESULT {
    let Some(guid_val) = read_guid(g) else {
        return E_INVALIDARG;
    };
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).guid = guid_val;
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_source(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).source = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_description(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).description = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_help_file(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).help_file = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_help_context(p: *mut c_void, ctx: u32) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).help_context = ctx;
    S_OK
}

unsafe extern "win64" fn serrinfo_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    errinfo_qi(errinfo_from_support(p), riid, ppv)
}
unsafe extern "win64" fn serrinfo_add_ref(p: *mut c_void) -> u32 {
    errinfo_add_ref(errinfo_from_support(p))
}
unsafe extern "win64" fn serrinfo_release(p: *mut c_void) -> u32 {
    errinfo_release(errinfo_from_support(p))
}
unsafe extern "win64" fn serrinfo_supports(p: *mut c_void, riid: *const Guid) -> HRESULT {
    let Some(iid) = read_guid(riid) else {
        return S_FALSE;
    };
    let obj = errinfo_from_support(p);
    let g = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).guid;
    if g == iid { S_OK } else { S_FALSE }
}

fn errinfo_vtbl() -> *const usize {
    register_vtable_once(&ERR_INFO_VTBL, || {
        [
            errinfo_qi as *const () as usize,
            errinfo_add_ref as *const () as usize,
            errinfo_release as *const () as usize,
            errinfo_get_guid as *const () as usize,
            errinfo_get_source as *const () as usize,
            errinfo_get_description as *const () as usize,
            errinfo_get_help_file as *const () as usize,
            errinfo_get_help_context as *const () as usize,
        ]
    })
}

fn create_errinfo_vtbl() -> *const usize {
    register_vtable_once(&CREATE_ERR_INFO_VTBL, || {
        [
            cerrinfo_qi as *const () as usize,
            cerrinfo_add_ref as *const () as usize,
            cerrinfo_release as *const () as usize,
            cerrinfo_set_guid as *const () as usize,
            cerrinfo_set_source as *const () as usize,
            cerrinfo_set_description as *const () as usize,
            cerrinfo_set_help_file as *const () as usize,
            cerrinfo_set_help_context as *const () as usize,
        ]
    })
}

fn support_errinfo_vtbl() -> *const usize {
    register_vtable_once(&SUPPORT_ERR_INFO_VTBL, || {
        [
            serrinfo_qi as *const () as usize,
            serrinfo_add_ref as *const () as usize,
            serrinfo_release as *const () as usize,
            serrinfo_supports as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CreateErrorInfo(pperrinfo: *mut *mut c_void) -> HRESULT {
    if pperrinfo.is_null() {
        return E_INVALIDARG;
    }
    let obj = Box::into_raw(Box::new(ErrorInfoObj {
        vtbl_err: errinfo_vtbl(),
        vtbl_create: create_errinfo_vtbl(),
        vtbl_support: support_errinfo_vtbl(),
        refs: AtomicU32::new(1),
        data: Mutex::new(ErrorInfoData {
            guid: Guid::ZERO,
            source: Vec::new(),
            description: Vec::new(),
            help_file: Vec::new(),
            help_context: 0,
        }),
    }));
    std::ptr::write_unaligned(pperrinfo, std::ptr::addr_of_mut!((*obj).vtbl_create) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CoCreateErrorInfo(pperrinfo: *mut *mut c_void) -> HRESULT {
    CreateErrorInfo(pperrinfo)
}

pub unsafe extern "win64" fn GetErrorInfo(dw_reserved: u32, pperrinfo: *mut *mut c_void) -> HRESULT {
    oleaut32::GetErrorInfo(dw_reserved, pperrinfo)
}

pub unsafe extern "win64" fn SetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> HRESULT {
    oleaut32::SetErrorInfo(dw_reserved, perrinfo)
}

pub unsafe extern "win64" fn CoGetErrorInfo(
    dw_reserved: u32,
    pperrinfo: *mut *mut c_void,
) -> HRESULT {
    oleaut32::GetErrorInfo(dw_reserved, pperrinfo)
}

pub unsafe extern "win64" fn CoSetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> HRESULT {
    oleaut32::SetErrorInfo(dw_reserved, perrinfo)
}

// ---------------------------------------------------------------------------
// IAgileReference (`RoGetAgileReference`)
// ---------------------------------------------------------------------------

struct AgileReferenceInner {
    obj: *mut c_void,
}

impl Drop for AgileReferenceInner {
    fn drop(&mut self) {
        if !self.obj.is_null() {
            unsafe {
                com_call_release(self.obj);
            }
            self.obj = std::ptr::null_mut();
        }
    }
}

static AGILE_REF_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn agile_ref_qi(
    this: *mut ComObj<AgileReferenceInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (IID_IAgileReference, this as *mut c_void),
            (IID_IAgileObject, this as *mut c_void),
        ],
    )
}

unsafe extern "win64" fn agile_ref_resolve(
    this: *mut ComObj<AgileReferenceInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this).obj;
    if obj.is_null() {
        return E_UNEXPECTED;
    }
    com_call_qi(obj, riid, ppv)
}

fn agile_ref_vtbl() -> *const usize {
    register_vtable_once(&AGILE_REF_VTBL, || {
        [
            agile_ref_qi as *const () as usize,
            com_add_ref::<AgileReferenceInner> as *const () as usize,
            com_release::<AgileReferenceInner> as *const () as usize,
            agile_ref_resolve as *const () as usize,
        ]
    })
}

unsafe fn object_has_interface(obj: *mut c_void, iid: &Guid) -> bool {
    let mut tmp: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(obj, iid, &mut tmp);
    if hr >= 0 && !tmp.is_null() {
        com_call_release(tmp);
        true
    } else {
        false
    }
}

pub unsafe extern "win64" fn RoGetAgileReference(
    options: u32,
    riid: *const u8,
    p_unk: *mut c_void,
    pp_agile_reference: *mut *mut c_void,
) -> HRESULT {
    if pp_agile_reference.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_agile_reference);
    if options != AGILEREFERENCE_DEFAULT && options != AGILEREFERENCE_DELAYEDMARSHAL {
        return E_INVALIDARG;
    }
    if riid.is_null() || p_unk.is_null() {
        return E_INVALIDARG;
    }
    let Some(req_iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    if !object_has_interface(p_unk, &req_iid) {
        return E_NOINTERFACE;
    }
    if object_has_interface(p_unk, &IID_INoMarshal) {
        return CO_E_NOT_SUPPORTED;
    }
    com_call_add_ref(p_unk);
    let obj = ComObj::new(agile_ref_vtbl(), AgileReferenceInner { obj: p_unk });
    std::ptr::write_unaligned(pp_agile_reference, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// COM Core Forwards to `crate::misc::ole32`
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> HRESULT {
    ole32::CoInitializeEx(pv_reserved, dw_coinit)
}

pub unsafe extern "win64" fn CoUninitialize() {
    ole32::CoUninitialize();
}

pub unsafe extern "win64" fn CoCreateInstance(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ole32::CoCreateInstance(rclsid, p_unk_outer, dw_cls_context, riid, ppv)
}

pub unsafe extern "win64" fn CoCreateInstanceEx(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    p_server_info: *mut c_void,
    dw_count: u32,
    p_results: *mut u8,
) -> HRESULT {
    ole32::CoCreateInstanceEx(rclsid, p_unk_outer, dw_cls_context, p_server_info, dw_count, p_results)
}

pub unsafe extern "win64" fn CoCreateInstanceFromApp(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    reserved: *mut c_void,
    dw_count: u32,
    p_results: *mut u8,
) -> HRESULT {
    ole32::CoCreateInstanceFromApp(rclsid, p_unk_outer, dw_cls_context, reserved, dw_count, p_results)
}

pub unsafe extern "win64" fn CoGetClassObject(
    rclsid: *const u8,
    dw_cls_context: u32,
    pv_reserved: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ole32::CoGetClassObject(rclsid, dw_cls_context, pv_reserved, riid, ppv)
}

pub unsafe extern "win64" fn CoTaskMemAlloc(cb: usize) -> *mut c_void {
    ole32::CoTaskMemAlloc(cb)
}

pub unsafe extern "win64" fn CoTaskMemRealloc(pv: *mut c_void, cb: usize) -> *mut c_void {
    ole32::CoTaskMemRealloc(pv, cb)
}

pub unsafe extern "win64" fn CoTaskMemFree(pv: *mut c_void) {
    ole32::CoTaskMemFree(pv)
}

pub unsafe extern "win64" fn CoCreateGuid(pguid: *mut u8) -> HRESULT {
    ole32::CoCreateGuid(pguid)
}

pub unsafe extern "win64" fn StringFromGUID2(rguid: *const u8, lpsz: *mut u16, cch_max: i32) -> i32 {
    ole32::StringFromGUID2(rguid, lpsz, cch_max)
}

pub unsafe extern "win64" fn StringFromCLSID(rclsid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    ole32::StringFromCLSID(rclsid, lplpsz)
}

pub unsafe extern "win64" fn StringFromIID(riid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    ole32::StringFromIID(riid, lplpsz)
}

pub unsafe extern "win64" fn CLSIDFromString(lpsz: LPCWSTR, pclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromString(lpsz, pclsid)
}

pub unsafe extern "win64" fn IIDFromString(lpsz: LPCWSTR, lpiid: *mut u8) -> HRESULT {
    ole32::IIDFromString(lpsz, lpiid)
}

pub unsafe extern "win64" fn CLSIDFromProgID(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromProgID(lpsz_progid, lpclsid)
}

pub unsafe extern "win64" fn CLSIDFromProgIDEx(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromProgIDEx(lpsz_progid, lpclsid)
}

pub unsafe extern "win64" fn CreateStreamOnHGlobal(
    h_global: *mut c_void,
    f_delete_on_release: BOOL,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    ole32::CreateStreamOnHGlobal(h_global, f_delete_on_release, ppstm)
}

pub unsafe extern "win64" fn GetHGlobalFromStream(
    pstm: *mut c_void,
    phglobal: *mut *mut c_void,
) -> HRESULT {
    ole32::GetHGlobalFromStream(pstm, phglobal)
}

pub unsafe extern "win64" fn PropVariantClear(pvar: *mut u8) -> HRESULT {
    ole32::PropVariantClear(pvar)
}

pub unsafe extern "win64" fn PropVariantCopy(pvar_dest: *mut u8, pvar_src: *const u8) -> HRESULT {
    ole32::PropVariantCopy(pvar_dest, pvar_src)
}

pub unsafe extern "win64" fn FreePropVariantArray(c_variants: u32, rgvars: *mut u8) -> HRESULT {
    ole32::FreePropVariantArray(c_variants, rgvars)
}

pub unsafe extern "win64" fn CoFreeUnusedLibraries() {
    ole32::CoFreeUnusedLibraries()
}

pub unsafe extern "win64" fn CoFreeUnusedLibrariesEx(dw_unload_delay: u32, dw_reserved: u32) {
    ole32::CoFreeUnusedLibrariesEx(dw_unload_delay, dw_reserved)
}

pub unsafe extern "win64" fn CoGetMalloc(
    dw_mem_context: u32,
    pp_malloc: *mut *mut c_void,
) -> HRESULT {
    ole32::CoGetMalloc(dw_mem_context, pp_malloc)
}

pub unsafe extern "win64" fn CoCreateFreeThreadedMarshaler(
    punk_outer: *mut c_void,
    ppunk_marshal: *mut *mut c_void,
) -> HRESULT {
    ole32::CoCreateFreeThreadedMarshaler(punk_outer, ppunk_marshal)
}

pub unsafe extern "win64" fn CoInitializeSecurity(
    p_sec_desc: *mut c_void,
    c_auth_svc: i32,
    as_auth_svc: *mut c_void,
    p_reserved1: *mut c_void,
    dw_authn_level: u32,
    dw_imp_level: u32,
    p_auth_list: *mut c_void,
    dw_capabilities: u32,
    p_reserved3: *mut c_void,
) -> HRESULT {
    ole32::CoInitializeSecurity(
        p_sec_desc,
        c_auth_svc,
        as_auth_svc,
        p_reserved1,
        dw_authn_level,
        dw_imp_level,
        p_auth_list,
        dw_capabilities,
        p_reserved3,
    )
}

pub unsafe extern "win64" fn CoRegisterClassObject(
    rclsid: *const u8,
    p_unk: *mut c_void,
    dw_cls_context: u32,
    flags: u32,
    lpdw_register: *mut u32,
) -> HRESULT {
    ole32::CoRegisterClassObject(rclsid, p_unk, dw_cls_context, flags, lpdw_register)
}

pub unsafe extern "win64" fn CoRevokeClassObject(dw_register: u32) -> HRESULT {
    ole32::CoRevokeClassObject(dw_register)
}

// Wine 12.0-rc2 dlls/combase/combase.c, CoQueryProxyBlanket,
// CoSetProxyBlanket and CoCopyProxy, LGPL-2.1-or-later. Copyright 2004-2006
// Robert Shearman for CodeWeavers, 2005 Juan Lang and the Wine contributors.
// A proxy owns its IClientSecurity policy. Forward each argument verbatim,
// including optional outputs and opaque identity handles.
unsafe fn client_security_method(
    proxy: *mut c_void, slot: usize,
) -> Result<(crate::com::ComPtr, usize), HRESULT> {
    if proxy.is_null() {
        return Err(E_INVALIDARG);
    }
    interface::method(proxy, 0)?;
    let mut security = std::ptr::null_mut();
    let hr = com_call_qi(proxy, &IID_ICLIENT_SECURITY, &mut security);
    if hr < 0 {
        return Err(hr);
    }
    if security.is_null() {
        return Err(E_NOINTERFACE);
    }
    interface::method(security, 2)?;
    let client = crate::com::ComPtr::from_raw(security).ok_or(E_NOINTERFACE)?;
    Ok((client, interface::method(security, slot)?))
}

unsafe fn proxy_blanket(proxy: *mut c_void, slot: usize, args: [u64; 7]) -> HRESULT {
    let (client, method) = match client_security_method(proxy, slot) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let mut slots = [0u64; 9];
    slots[0] = client.as_ptr() as u64;
    slots[1] = proxy as u64;
    slots[2..].copy_from_slice(&args);
    crate::call_guest9(method, slots).map_or(E_NOTIMPL, |hr| hr as HRESULT)
}

pub unsafe extern "win64" fn CoQueryProxyBlanket(
    proxy: *mut c_void,
    authn_service: *mut u32,
    authz_service: *mut u32,
    principal: *mut LPWSTR,
    authn_level: *mut u32,
    imp_level: *mut u32,
    identity: *mut *mut c_void,
    capabilities: *mut u32,
) -> HRESULT {
    proxy_blanket(proxy, 3, [
        authn_service as u64, authz_service as u64, principal as u64, authn_level as u64,
        imp_level as u64, identity as u64, capabilities as u64,
    ])
}

pub unsafe extern "win64" fn CoSetProxyBlanket(
    proxy: *mut c_void,
    authn_service: u32,
    authz_service: u32,
    principal: LPCWSTR,
    authn_level: u32,
    imp_level: u32,
    identity: *mut c_void,
    capabilities: u32,
) -> HRESULT {
    proxy_blanket(proxy, 4, [
        authn_service as u64, authz_service as u64, principal as u64, authn_level as u64,
        imp_level as u64, identity as u64, capabilities as u64,
    ])
}

pub unsafe extern "win64" fn CoLockObjectExternal(
    p_unk: *mut c_void,
    f_lock: BOOL,
    f_last_unlock_releases: BOOL,
) -> HRESULT {
    ole32::CoLockObjectExternal(p_unk, f_lock, f_last_unlock_releases)
}

pub unsafe extern "win64" fn CoFileTimeNow(lp_file_time: *mut FILETIME) -> HRESULT {
    if lp_file_time.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(lp_file_time, FILETIME::from_u64(now_filetime()));
    S_OK
}

pub unsafe extern "win64" fn CoGetCurrentLogicalThreadId(pguid: *mut u8) -> HRESULT {
    if pguid.is_null() {
        return E_INVALIDARG;
    }
    thread_local! {
        static LOGICAL_TID: [u8; 16] = crate::misc::new_guid();
    }
    LOGICAL_TID.with(|g| {
        std::ptr::copy_nonoverlapping(g.as_ptr(), pguid, 16);
    });
    S_OK
}


// COM TLS and registry helpers adapted from Wine 12.0-rc2 dlls/combase/combase.c.
// Copyright 2005 Juan Lang, 2005-2006 Robert Shearman (for CodeWeavers).
// HRESULT streaming adapted from dlls/combase/marshal.c, copyright 2002 Juergen
// Schmied and Marcus Meissner, 2004 Mike Hearn and Rob Shearman. LGPL-2.1-or-later.
const RPC_E_CALL_COMPLETE: HRESULT = 0x8001_0117u32 as i32;
const CO_E_CANCEL_DISABLED: HRESULT = 0x8001_0140u32 as i32;

static COM_SERVER_REFS: AtomicU32 = AtomicU32::new(0);
static NEXT_COM_THREAD_ID: AtomicU32 = AtomicU32::new(1);

thread_local! {
    // The caller retains ownership of the context across a switch.
    static CALL_CONTEXT: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    static CALL_CANCEL_DEPTH: Cell<u32> = const { Cell::new(0) };
    // Wine allocates a sequence ID from RPCSS. There is no out-of-process
    // COM server here, so issue the same stable per-thread IDs process-locally.
    static COM_THREAD_ID: u32 = loop {
        let id = NEXT_COM_THREAD_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            break id;
        }
    };
}

pub unsafe extern "win64" fn CoGetCurrentProcess() -> u32 {
    let sequence = COM_THREAD_ID.with(|id| *id);
    ole_tls::record_sequence(sequence);
    sequence
}

pub unsafe extern "win64" fn CoAddRefServerProcess() -> u32 {
    COM_SERVER_REFS.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
}

pub unsafe extern "win64" fn CoReleaseServerProcess() -> u32 {
    let refs = COM_SERVER_REFS.fetch_sub(1, Ordering::AcqRel).wrapping_sub(1);
    if refs == 0 {
        ole32::suspend_class_objects(true);
    }
    refs
}

pub unsafe extern "win64" fn CoEnableCallCancellation(reserved: *mut c_void) -> HRESULT {
    if !reserved.is_null() {
        return E_INVALIDARG;
    }
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    CALL_CANCEL_DEPTH.with(|depth| {
        let Some(next) = depth.get().checked_add(1) else {
            return E_UNEXPECTED;
        };
        depth.set(next);
        ole_tls::refresh();
        S_OK
    })
}

pub unsafe extern "win64" fn CoDisableCallCancellation(reserved: *mut c_void) -> HRESULT {
    if !reserved.is_null() {
        return E_INVALIDARG;
    }
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    CALL_CANCEL_DEPTH.with(|depth| {
        let Some(next) = depth.get().checked_sub(1) else {
            return CO_E_CANCEL_DISABLED;
        };
        depth.set(next);
        ole_tls::refresh();
        S_OK
    })
}

pub unsafe extern "win64" fn CoSwitchCallContext(
    context: *mut c_void,
    previous: *mut *mut c_void,
) -> HRESULT {
    if previous.is_null()
        || crate::kernel32::memory::inaccessible(previous as usize, 8, true).is_some()
    {
        return E_POINTER;
    }
    let old = CALL_CONTEXT.with(|state| state.replace(context));
    ole_tls::refresh();
    previous.write_unaligned(old);
    S_OK
}

pub unsafe extern "win64" fn CoGetCallContext(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let context = CALL_CONTEXT.with(Cell::get);
    if context.is_null() {
        return RPC_E_CALL_COMPLETE;
    }
    if iid.is_null() || out.is_null()
        || crate::kernel32::memory::inaccessible(iid as usize, 16, false).is_some()
        || crate::kernel32::memory::inaccessible(out as usize, 8, true).is_some()
        || interface::method(context, 0).is_err()
    {
        return E_POINTER;
    }
    com_call_qi(context, iid, out)
}

pub unsafe extern "win64" fn CoMarshalHresult(stream: *mut c_void, result: HRESULT) -> HRESULT {
    crate::com::com_call_slot(stream, 4, std::ptr::addr_of!(result) as u64, 4, 0)
}

pub unsafe extern "win64" fn CoUnmarshalHresult(
    stream: *mut c_void,
    result: *mut HRESULT,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    crate::com::com_call_slot(stream, 3, result as u64, 4, 0)
}

// Proxy/stub registration and class substitution follow Wine 12.0-rc2
// dlls/combase/combase.c. As with ProgIDFromCLSID below, the runtime has a
// single merged HKCR view. Process registrations shadow registry entries and
// cease to exist once the last COM apartment or MTA usage cookie is gone.
const REGDB_E_IIDNOTREG: HRESULT = 0x8004_0155u32 as i32;
const REGDB_E_WRITEREGDB: HRESULT = 0x8004_0151u32 as i32;
const IID_ICLIENT_SECURITY: Guid = guid("0000013d-0000-0000-c000-000000000046");

#[derive(Default)]
struct ProxyRegistry {
    users: usize,
    mta_users: usize,
    mta_id: u64,
    mta_context_id: Option<Guid>,
    classes: HashMap<Guid, Guid>,
}

static PROXY_REGISTRY: LazyLock<Mutex<ProxyRegistry>> = LazyLock::new(Default::default);

// OLE32 owns the initialization depth for both DLLs. Each STA lifetime
// and each shared MTA lifetime gets a distinct identity. Reusing a thread
// ID after CoUninitialize must not revive a stale interface or ROT cookie.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum ApartmentId {
    Sta(u64),
    Mta(u64),
}

impl ApartmentId {
    fn number(self) -> u64 {
        match self {
            Self::Sta(n) | Self::Mta(n) => n,
        }
    }
}

struct ProxyApartment {
    id: Option<ApartmentId>,
    model: AptModel,
    sta_context_id: std::cell::OnceCell<Guid>,
}

impl ProxyApartment {
    fn new(mta: bool) -> Self {
        let model = if mta {
            AptModel::Mta
        } else {
            let token = STA_CONTEXT_TOKEN.with(Arc::clone);
            let mut main = MAIN_STA_TOKEN.lock().unwrap_or_else(|e| e.into_inner());
            let is_main = main.is_none();
            if is_main {
                *main = Some(token);
            }
            AptModel::Sta { is_main }
        };
        Self { id: Some(retain_proxy_registry(mta)), model, sta_context_id: Default::default() }
    }

    fn release(&mut self) -> Option<ApartmentId> {
        let id = self.id.take()?;
        if matches!(self.model, AptModel::Sta { is_main: true }) {
            drop(MAIN_STA_TOKEN.lock().unwrap_or_else(|e| e.into_inner()).take());
        }
        let last_mta = release_proxy_registry(matches!(id, ApartmentId::Mta(_)));
        last_mta.or_else(|| matches!(id, ApartmentId::Sta(_)).then_some(id))
    }
}

impl Drop for ProxyApartment {
    fn drop(&mut self) {
        // Unbalanced host thread exit: no guest callbacks in a late TLS destructor.
        if let Some(id) = self.release() {
            ext485::request_host_shutdown(id);
        }
    }
}

thread_local! {
    static PROXY_APARTMENT: std::cell::RefCell<Option<ProxyApartment>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn set_proxy_apartment(mta: Option<bool>) {
    let previous = PROXY_APARTMENT.with(|current| current.replace(mta.map(ProxyApartment::new)));
    let retired = previous.and_then(|mut apartment| apartment.release());
    if mta.is_none() {
        surrogate500::clear();
        ctx171::uninitialize_thread();
    }
    if let Some(id) = retired {
        retire_apartment(id);
    }
}

fn retire_apartment(id: ApartmentId) {
    ext485::stop_last_host(id);
    // Drop guest references only after releasing registry locks and TLS borrows.
    ctx171::uninitialize_apartment(id);
    light187::uninitialize_apartment(id);
    unsafe { comwin110::uninitialize(id) };
    objref124::uninitialize(id);
    lifecycle::uninitialize(id);
    if com150::rot_cleanup_enabled() {
        ole32::moniker::uninitialize(id);
    }
    super::mf::retire_streams(id);
    ole32::builtin::uninitialize(id);
    interface::uninitialize(id);
    cleanup58::uninitialize(id);
    wait::uninitialize(id);
    ole32::libraries::uninitialize(id);
    // A Release above may already have started another COM apartment.
    // Serialize the final detach with initialization, then release the
    // detached objects after unlocking so callbacks can enter COM again.
    let detached = {
        let registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        (registry.users == 0).then(com150::on_process_uninitialize)
    };
    drop(detached);
}

fn retain_proxy_registry(mta: bool) -> ApartmentId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.users += 1;
    if !mta {
        return ApartmentId::Sta(NEXT.fetch_add(1, Ordering::Relaxed));
    }
    if registry.mta_users == 0 {
        registry.mta_id = NEXT.fetch_add(1, Ordering::Relaxed);
        registry.mta_context_id = None;
    }
    registry.mta_users += 1;
    ApartmentId::Mta(registry.mta_id)
}

fn release_proxy_registry(mta: bool) -> Option<ApartmentId> {
    let mut registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.users -= 1;
    registry.mta_users -= usize::from(mta);
    if registry.users == 0 {
        registry.classes.clear();
    }
    (mta && registry.mta_users == 0).then_some(ApartmentId::Mta(registry.mta_id))
}

pub(super) fn current_apartment_id() -> Option<ApartmentId> {
    let explicit = PROXY_APARTMENT.with(|current| current.borrow().as_ref().and_then(|a| a.id));
    explicit.or_else(|| {
        let registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        (registry.mta_users != 0).then_some(ApartmentId::Mta(registry.mta_id))
    })
}

// Context tokens can outlive CoUninitialize. Bind verifier identity instead
// to the explicit STA or shared MTA lifetime, including MTA usage cookies.
fn default_context_id() -> Option<Guid> {
    let fresh = || Guid::from_bytes(crate::misc::new_guid());
    PROXY_APARTMENT.with(|current| {
        let current = current.borrow();
        let apt = current.as_ref()?;
        match apt.id? {
            ApartmentId::Sta(_) => Some(*apt.sta_context_id.get_or_init(fresh)),
            ApartmentId::Mta(id) => {
                let mut registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
                (registry.mta_users != 0 && registry.mta_id == id)
                    .then(|| *registry.mta_context_id.get_or_insert_with(fresh))
            }
        }
    })
}

pub unsafe extern "win64" fn InternalIsProcessInitialized() -> BOOL {
    current_apartment_id().is_some() as BOOL
}

unsafe fn registry_guid(key: &str, out: *mut Guid) -> Option<HRESULT> {
    let name = strings::to_wide_z(key);
    let mut text = [0u16; 40];
    let mut bytes = 78; // braced GUID plus terminator
    if crate::advapi32::RegGetValueW(
        0x8000_0000usize as HANDLE, name.as_ptr(), std::ptr::null(), 2,
        std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut bytes,
    ) != 0 || bytes < 2 || bytes & 1 != 0 {
        return None;
    }
    Some(CLSIDFromString(text.as_ptr(), out.cast()))
}

pub unsafe extern "win64" fn CoRegisterPSClsid(iid: *const Guid, clsid: *const Guid) -> HRESULT {
    if InternalIsProcessInitialized() == FALSE {
        return CO_E_NOTINITIALIZED;
    }
    let (Some(iid), Some(clsid)) = (read_guid(iid), read_guid(clsid)) else {
        return E_INVALIDARG;
    };
    let mut registry = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    if registry.users == 0 {
        // The implicit MTA may have disappeared since the initial check.
        return CO_E_NOTINITIALIZED;
    }
    registry.classes.insert(iid, clsid);
    S_OK
}

pub unsafe extern "win64" fn CoGetPSClsid(iid: *const Guid, out: *mut Guid) -> HRESULT {
    if InternalIsProcessInitialized() == FALSE {
        return CO_E_NOTINITIALIZED;
    }
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let clsid = PROXY_REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
        .classes.get(&iid.read_unaligned()).copied();
    if let Some(clsid) = clsid {
        out.write_unaligned(clsid);
        return S_OK;
    }
    let id = crate::misc::guid_string(iid.cast());
    let mut clsid = Guid::default();
    if registry_guid(&format!(r"Interface\{id}\ProxyStubClsid32"), &mut clsid) != Some(S_OK) {
        return REGDB_E_IIDNOTREG;
    }
    out.write_unaligned(clsid);
    S_OK
}

pub unsafe extern "win64" fn CoGetTreatAsClass(old: *const Guid, out: *mut Guid) -> HRESULT {
    if old.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let id = crate::misc::guid_string(old.cast());
    out.write_unaligned(old.read_unaligned());
    registry_guid(&format!(r"CLSID\{id}\TreatAs"), out).unwrap_or(S_FALSE)
}

pub unsafe extern "win64" fn CoTreatAsClass(old: *const Guid, new: *const Guid) -> HRESULT {
    use crate::advapi32::{RegCloseKey, RegDeleteKeyW, RegOpenKeyExW, RegSetValueW};
    let (Some(original), Some(mut replacement)) = (read_guid(old), read_guid(new)) else {
        return E_INVALIDARG;
    };
    let id = crate::misc::guid_string(old.cast());
    let key = strings::to_wide_z(&format!(r"CLSID\{id}"));
    let mut handle = std::ptr::null_mut();
    if RegOpenKeyExW(0x8000_0000usize as HANDLE, key.as_ptr(), 0, 0x0002_001f, &mut handle) != 0 {
        return REGDB_E_CLASSNOTREG;
    }
    let target = strings::to_wide_z("TreatAs");
    let reset = original == replacement;
    let remove = if reset {
        registry_guid(&format!(r"CLSID\{id}\AutoTreatAs"), &mut replacement) != Some(S_OK)
    } else {
        replacement == Guid::default()
    };
    let result = if remove {
        let status = RegDeleteKeyW(handle, target.as_ptr());
        if reset { status } else { 0 }
    } else {
        let name = strings::to_wide_z(&crate::misc::guid_string(replacement.to_bytes().as_ptr()));
        RegSetValueW(handle, target.as_ptr(), 1, name.as_ptr(), (name.len() * 2) as u32)
    };
    RegCloseKey(handle);
    if result == 0 { S_OK } else { REGDB_E_WRITEREGDB }
}

pub unsafe extern "win64" fn CoCopyProxy(proxy: *mut c_void, copy: *mut *mut c_void) -> HRESULT {
    if proxy.is_null() || copy.is_null() {
        return E_POINTER;
    }
    copy.write_unaligned(std::ptr::null_mut());
    let (client, method) = match client_security_method(proxy, 5) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    crate::call_guest8(method, client.as_ptr() as u64, proxy as u64, copy as u64, 0, 0, 0, 0, 0) as HRESULT
}

/// Look up the default REG_SZ value of HKCR\CLSID\{...}\ProgID. The runtime
/// registry presents one merged view to both 32-bit and 64-bit callers.
pub unsafe extern "win64" fn ProgIDFromCLSID(clsid: *const Guid, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(std::ptr::null_mut());
    if clsid.is_null() {
        return E_INVALIDARG;
    }
    let clsid = crate::misc::guid_string(clsid.cast());
    let key = strings::to_wide_z(&format!(r"CLSID\{clsid}\ProgID"));
    let query = |data: *mut c_void, bytes: &mut u32| {
        crate::advapi32::RegGetValueW(
            0x8000_0000usize as HANDLE, // HKEY_CLASSES_ROOT
            key.as_ptr(),
            std::ptr::null(),
            2, // RRF_RT_REG_SZ
            std::ptr::null_mut(),
            data,
            bytes,
        )
    };
    let mut bytes = 0;
    if query(std::ptr::null_mut(), &mut bytes) != 0 || bytes < 2 || bytes & 1 != 0 {
        return REGDB_E_CLASSNOTREG;
    }
    let data = CoTaskMemAlloc(bytes as usize + 2);
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    if query(data, &mut bytes) != 0 || bytes < 2 || bytes & 1 != 0 {
        CoTaskMemFree(data);
        return REGDB_E_CLASSNOTREG;
    }
    let text = data.cast::<u16>();
    text.add(bytes as usize / 2).write_unaligned(0);
    out.write_unaligned(text);
    S_OK
}

// User marshalling adapted from Wine 12.0-rc2 dlls/combase/usrmarshal.c
// and include/wtypes.idl. Copyright 2005 Robert Shearman, 2009 Huw Davies.
// LGPL-2.1-or-later. Wine's RPC user callbacks all receive a pointer to the
// first ULONG of USER_MARSHAL_CB, whose low word holds the marshal context.
const MSHCTX_DIFFERENTMACHINE: u16 = 2;
const MSHCTX_INPROC: u16 = 3;
const WDT_INPROC_CALL: u32 = 0x4874_6457;
const WDT_REMOTE_CALL: u32 = 0x5274_6457;
const WDT_INPROC64_CALL: u32 = 0x5074_6457;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_INVALID_TAG: u32 = 1733;
const RPC_S_INVALID_BOUND: u32 = 1734;
const RPC_X_BAD_STUB_DATA: u32 = 1783;
const DV_E_CLIPFORMAT: u32 = 0x8004_006a;

// Exception dispatch needs the active export's own address so the guest
// unwinder can identify its callout. Never raise with live locks or owners.
macro_rules! marshal_error {
    ($entry:ident, $code:expr, $fallback:expr) => {{
        crate::unwind::raise_export_exception(
            $entry as *const () as usize,
            "combase.dll",
            stringify!($entry),
            $code,
            &[],
        );
        return $fallback;
    }};
}

fn wire_size(start: u32, alignment: u32, bytes: u32) -> Option<u32> {
    let mask = alignment - 1;
    (start.checked_add(mask)? & !mask).checked_add(bytes)
}

fn wire_align(buffer: *mut u8, alignment: usize) -> *mut u8 {
    buffer.wrapping_add(buffer.align_offset(alignment))
}

fn wire_range(buffer: *mut u8, len: usize, write: bool) -> bool {
    !buffer.is_null() && crate::kernel32::memory::inaccessible(buffer as usize, len, write).is_none()
}

// RemotableHandle is two LONGs even under Win64. User handles have signed
// 32-bit wire values and remain borrowed in every supported context.
macro_rules! local_handle {
    ($size:ident, $marshal:ident, $unmarshal:ident, $free:ident) => {
        pub unsafe extern "win64" fn $size(
            flags: *const u32,
            start: u32,
            _handle: *const usize,
        ) -> u32 {
            if flags.is_null() || flags.read_unaligned() as u16 == MSHCTX_DIFFERENTMACHINE {
                marshal_error!($size, RPC_S_INVALID_TAG, start);
            }
            let Some(end) = wire_size(start, 4, 8) else {
                marshal_error!($size, RPC_S_INVALID_BOUND, start);
            };
            end
        }

        pub unsafe extern "win64" fn $marshal(
            flags: *const u32,
            buffer: *mut u8,
            handle: *const usize,
        ) -> *mut u8 {
            if flags.is_null() || flags.read_unaligned() as u16 == MSHCTX_DIFFERENTMACHINE {
                marshal_error!($marshal, RPC_S_INVALID_TAG, buffer);
            }
            if buffer.is_null() || handle.is_null() {
                marshal_error!($marshal, RPC_X_BAD_STUB_DATA, buffer);
            }
            let value = handle.read_unaligned() as i32;
            let wire = wire_align(buffer, 4);
            if !wire_range(wire, 8, true) {
                marshal_error!($marshal, RPC_X_BAD_STUB_DATA, buffer);
            }
            wire.cast::<u32>().write_unaligned(WDT_INPROC_CALL);
            wire.add(4).cast::<i32>().write_unaligned(value);
            wire.add(8)
        }

        pub unsafe extern "win64" fn $unmarshal(
            _flags: *const u32,
            buffer: *mut u8,
            handle: *mut usize,
        ) -> *mut u8 {
            let wire = wire_align(buffer, 4);
            if handle.is_null() || !wire_range(wire, 8, false)
                || wire.cast::<u32>().read_unaligned() != WDT_INPROC_CALL
            {
                marshal_error!($unmarshal, RPC_X_BAD_STUB_DATA, buffer);
            }
            handle.write_unaligned(wire.add(4).cast::<i32>().read_unaligned() as isize as usize);
            wire.add(8)
        }

        pub unsafe extern "win64" fn $free(_flags: *const u32, _handle: *mut usize) {
            // No ownership transfer for a local USER or GDI handle.
        }
    };
}

// @exports HACCEL_UserSize HACCEL_UserMarshal HACCEL_UserUnmarshal HACCEL_UserFree
local_handle!(HACCEL_UserSize, HACCEL_UserMarshal, HACCEL_UserUnmarshal, HACCEL_UserFree);
// @exports HBRUSH_UserSize HBRUSH_UserMarshal HBRUSH_UserUnmarshal HBRUSH_UserFree
local_handle!(HBRUSH_UserSize, HBRUSH_UserMarshal, HBRUSH_UserUnmarshal, HBRUSH_UserFree);
// @exports HDC_UserSize HDC_UserMarshal HDC_UserUnmarshal HDC_UserFree
local_handle!(HDC_UserSize, HDC_UserMarshal, HDC_UserUnmarshal, HDC_UserFree);
// @exports HICON_UserSize HICON_UserMarshal HICON_UserUnmarshal HICON_UserFree
local_handle!(HICON_UserSize, HICON_UserMarshal, HICON_UserUnmarshal, HICON_UserFree);
// @exports HMENU_UserSize HMENU_UserMarshal HMENU_UserUnmarshal HMENU_UserFree
local_handle!(HMENU_UserSize, HMENU_UserMarshal, HMENU_UserUnmarshal, HMENU_UserFree);
// @exports HWND_UserSize HWND_UserMarshal HWND_UserUnmarshal HWND_UserFree
local_handle!(HWND_UserSize, HWND_UserMarshal, HWND_UserUnmarshal, HWND_UserFree);

mod hstring_wire;

pub unsafe extern "win64" fn HSTRING_UserSize(
    flags: *const u32,
    start: u32,
    value: *const usize,
) -> u32 {
    match hstring_wire::size(flags, start, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserSize, code, start),
    }
}

pub unsafe extern "win64" fn HSTRING_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const usize,
) -> *mut u8 {
    match hstring_wire::marshal(flags, buffer, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserMarshal, code, buffer),
    }
}

pub unsafe extern "win64" fn HSTRING_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut usize,
) -> *mut u8 {
    match hstring_wire::unmarshal(flags, buffer, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserUnmarshal, code, buffer),
    }
}

pub unsafe extern "win64" fn HSTRING_UserFree(
    flags: *const u32,
    value: *mut usize,
) {
    match hstring_wire::free(flags, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserFree, code, ()),
    }
}

pub unsafe extern "win64" fn HSTRING_UserSize64(
    flags: *const u32,
    start: u32,
    value: *const usize,
) -> u32 {
    match hstring_wire::size(flags, start, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserSize64, code, start),
    }
}

pub unsafe extern "win64" fn HSTRING_UserMarshal64(
    flags: *const u32,
    buffer: *mut u8,
    value: *const usize,
) -> *mut u8 {
    match hstring_wire::marshal(flags, buffer, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserMarshal64, code, buffer),
    }
}

pub unsafe extern "win64" fn HSTRING_UserUnmarshal64(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut usize,
) -> *mut u8 {
    match hstring_wire::unmarshal(flags, buffer, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserUnmarshal64, code, buffer),
    }
}

pub unsafe extern "win64" fn HSTRING_UserFree64(
    flags: *const u32,
    value: *mut usize,
) {
    match hstring_wire::free(flags, value) {
        Ok(result) => result,
        Err(code) => marshal_error!(HSTRING_UserFree64, code, ()),
    }
}

unsafe fn clip_format_name(flags: u32, format: u16, name: &mut [u16; 255]) -> Option<u32> {
    if format < 0xc000 || flags as u16 != MSHCTX_DIFFERENTMACHINE {
        return Some(0);
    }
    let len = crate::user32::misc::GetClipboardFormatNameW(format as u32, name.as_mut_ptr(), 254);
    (len > 0).then_some(len as u32 + 1)
}

pub unsafe extern "win64" fn CLIPFORMAT_UserSize(
    flags: *const u32,
    start: u32,
    value: *const u16,
) -> u32 {
    if flags.is_null() || value.is_null() {
        marshal_error!(CLIPFORMAT_UserSize, RPC_X_BAD_STUB_DATA, start);
    }
    let Some(len) = clip_format_name(flags.read_unaligned(), value.read_unaligned(), &mut [0; 255]) else {
        marshal_error!(CLIPFORMAT_UserSize, DV_E_CLIPFORMAT, start);
    };
    let Some(end) = wire_size(start, 4, if len == 0 { 8 } else { 20 + len * 2 }) else {
        marshal_error!(CLIPFORMAT_UserSize, RPC_S_INVALID_BOUND, start);
    };
    end
}

pub unsafe extern "win64" fn CLIPFORMAT_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const u16,
) -> *mut u8 {
    if flags.is_null() || buffer.is_null() || value.is_null() {
        marshal_error!(CLIPFORMAT_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let mut name = [0u16; 255];
    let format = value.read_unaligned();
    let Some(len) = clip_format_name(flags.read_unaligned(), format, &mut name) else {
        marshal_error!(CLIPFORMAT_UserMarshal, DV_E_CLIPFORMAT, buffer);
    };
    let wire = wire_align(buffer, 4);
    let size = if len == 0 { 8 } else { 20 + len as usize * 2 };
    if !wire_range(wire, size, true) {
        marshal_error!(CLIPFORMAT_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    wire.add(4).cast::<u32>().write_unaligned(format as u32);
    if len == 0 {
        wire.cast::<u32>().write_unaligned(WDT_INPROC_CALL);
        wire.add(8)
    } else {
        wire.cast::<u32>().write_unaligned(WDT_REMOTE_CALL);
        wire.add(8).cast::<u32>().write_unaligned(len);
        wire.add(12).cast::<u32>().write_unaligned(0);
        wire.add(16).cast::<u32>().write_unaligned(len);
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), wire.add(20), len as usize * 2);
        wire.add(20 + len as usize * 2)
    }
}

pub unsafe extern "win64" fn CLIPFORMAT_UserUnmarshal(
    _flags: *const u32,
    buffer: *mut u8,
    value: *mut u16,
) -> *mut u8 {
    if buffer.is_null() || value.is_null() {
        marshal_error!(CLIPFORMAT_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let wire = wire_align(buffer, 4);
    if !wire_range(wire, 8, false) {
        marshal_error!(CLIPFORMAT_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let id = wire.add(4).cast::<u32>().read_unaligned();
    match wire.cast::<u32>().read_unaligned() {
        WDT_INPROC_CALL => {
            value.write_unaligned(id as u16);
            wire.add(8)
        }
        WDT_REMOTE_CALL => {
            if !wire_range(wire, 20, false) {
                marshal_error!(CLIPFORMAT_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
            }
            let len = wire.add(8).cast::<u32>().read_unaligned();
            if id == 0 || !(1..=255).contains(&len)
                || wire.add(12).cast::<u32>().read_unaligned() != 0
                || wire.add(16).cast::<u32>().read_unaligned() != len
                || !wire_range(wire, 20 + len as usize * 2, false)
                || wire.add(20 + (len as usize - 1) * 2).cast::<u16>().read_unaligned() != 0
            {
                marshal_error!(CLIPFORMAT_UserUnmarshal, RPC_S_INVALID_BOUND, buffer);
            }
            let format = crate::user32::misc::RegisterClipboardFormatW(wire.add(20).cast());
            if format == 0 {
                marshal_error!(CLIPFORMAT_UserUnmarshal, DV_E_CLIPFORMAT, buffer);
            }
            value.write_unaligned(format as u16);
            wire.add(20 + len as usize * 2)
        }
        _ => marshal_error!(CLIPFORMAT_UserUnmarshal, RPC_S_INVALID_TAG, buffer),
    }
}

pub unsafe extern "win64" fn CLIPFORMAT_UserFree(_flags: *const u32, _value: *mut u16) {
    // Registered format IDs are owned by the clipboard registry.
}

pub unsafe extern "win64" fn HGLOBAL_UserSize(
    flags: *const u32,
    start: u32,
    value: *const HANDLE,
) -> u32 {
    if flags.is_null() || value.is_null() {
        marshal_error!(HGLOBAL_UserSize, RPC_X_BAD_STUB_DATA, start);
    }
    let handle = value.read_unaligned();
    let bytes = if flags.read_unaligned() as u16 == MSHCTX_INPROC {
        Some(12)
    } else if handle.is_null() {
        Some(8)
    } else {
        u32::try_from(crate::kernel32::memory::GlobalSize(handle)).ok().and_then(|n| n.checked_add(20))
    };
    let Some(end) = bytes.and_then(|n| wire_size(start, 4, n)) else {
        marshal_error!(HGLOBAL_UserSize, RPC_S_INVALID_BOUND, start);
    };
    end
}

pub unsafe extern "win64" fn HGLOBAL_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const HANDLE,
) -> *mut u8 {
    use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
    if flags.is_null() || value.is_null() || buffer.is_null() {
        marshal_error!(HGLOBAL_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let handle = value.read_unaligned();
    let wire = wire_align(buffer, 4);
    if flags.read_unaligned() as u16 == MSHCTX_INPROC {
        if !wire_range(wire, 12, true) {
            marshal_error!(HGLOBAL_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
        }
        wire.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
        wire.add(4).cast::<HANDLE>().write_unaligned(handle);
        return wire.add(12);
    }
    if handle.is_null() {
        if !wire_range(wire, 8, true) {
            marshal_error!(HGLOBAL_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
        }
        wire.cast::<u32>().write_unaligned(WDT_REMOTE_CALL);
        wire.add(4).cast::<u32>().write_unaligned(0);
        return wire.add(8);
    }
    let len = GlobalSize(handle);
    if len > (u32::MAX - 20) as usize || !wire_range(wire, 20 + len, true) {
        marshal_error!(HGLOBAL_UserMarshal, RPC_S_INVALID_BOUND, buffer);
    }
    wire.cast::<u32>().write_unaligned(WDT_REMOTE_CALL);
    // This field is a nonzero wire referent, never a dereferenceable pointer.
    let id = (handle as usize as u32).max(1);
    wire.add(4).cast::<u32>().write_unaligned(id);
    wire.add(8).cast::<u32>().write_unaligned(len as u32);
    wire.add(12).cast::<u32>().write_unaligned(id);
    wire.add(16).cast::<u32>().write_unaligned(len as u32);
    if len != 0 {
        let src = GlobalLock(handle);
        if src.is_null() {
            marshal_error!(HGLOBAL_UserMarshal, RPC_X_BAD_STUB_DATA, buffer);
        }
        std::ptr::copy(src.cast::<u8>(), wire.add(20), len);
        GlobalUnlock(handle);
    }
    wire.add(20 + len)
}

pub unsafe extern "win64" fn HGLOBAL_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut HANDLE,
) -> *mut u8 {
    use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
    if flags.is_null() || value.is_null() || buffer.is_null() {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let wire = wire_align(buffer, 4);
    if !wire_range(wire, 8, false) {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let tag = wire.cast::<u32>().read_unaligned();
    let inproc = flags.read_unaligned() as u16 == MSHCTX_INPROC;
    // The caller's context also selects UserFree ownership. Never accept a
    // borrowed pointer in a context which will subsequently free a copy.
    if tag == WDT_INPROC64_CALL && inproc {
        if !wire_range(wire, 12, false) {
            marshal_error!(HGLOBAL_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
        }
        value.write_unaligned(wire.add(4).cast::<HANDLE>().read_unaligned());
        return wire.add(12);
    }
    if tag != WDT_REMOTE_CALL || inproc {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_S_INVALID_TAG, buffer);
    }
    let id = wire.add(4).cast::<u32>().read_unaligned();
    if id == 0 {
        value.write_unaligned(std::ptr::null_mut());
        return wire.add(8);
    }
    if !wire_range(wire, 20, false) {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let len = wire.add(8).cast::<u32>().read_unaligned();
    if id != wire.add(12).cast::<u32>().read_unaligned()
        || len != wire.add(16).cast::<u32>().read_unaligned()
        || len > u32::MAX - 20
        || !wire_range(wire, 20 + len as usize, false)
    {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_X_BAD_STUB_DATA, buffer);
    }
    let copy = GlobalAlloc(2, len as usize); // GMEM_MOVEABLE
    if copy.is_null() {
        marshal_error!(HGLOBAL_UserUnmarshal, RPC_S_OUT_OF_MEMORY, buffer);
    }
    if len != 0 {
        let dest = GlobalLock(copy);
        if dest.is_null() {
            GlobalFree(copy);
            marshal_error!(HGLOBAL_UserUnmarshal, RPC_S_OUT_OF_MEMORY, buffer);
        }
        std::ptr::copy_nonoverlapping(wire.add(20), dest.cast::<u8>(), len as usize);
        GlobalUnlock(copy);
    }
    value.write_unaligned(copy);
    wire.add(20 + len as usize)
}

pub unsafe extern "win64" fn HGLOBAL_UserFree(flags: *const u32, value: *mut HANDLE) {
    if !flags.is_null() && !value.is_null() && flags.read_unaligned() as u16 != MSHCTX_INPROC {
        let handle = value.read_unaligned();
        if !handle.is_null() {
            crate::kernel32::memory::GlobalFree(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn call_com_args(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        let method = std::ptr::read_unaligned(vtbl.add(slot));
        let a = |i: usize| args.get(i).copied().unwrap_or(0);
        crate::call_guest8(method, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6)) as HRESULT
    }

    #[test]
    fn object_context_owns_a_reference_to_the_current_token() {
        std::thread::spawn(|| unsafe {
            let mut slot = [0xccu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(CoGetObjectContext(&IID_IUnknown, std::ptr::null_mut()), E_POINTER);
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut token = 0;
            assert_eq!(CoGetContextToken(&mut token), S_OK);
            assert_eq!(CoGetObjectContext(&Guid::ZERO, out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(CoGetObjectContext(&IID_IUnknown, out), S_OK);
            assert_eq!(out.read_unaligned() as usize, token);
            com_call_release(out.read_unaligned());
            assert_eq!(CoGetObjectContext(&IID_IContextCallback, out), S_OK);
            assert_ne!(out.read_unaligned() as usize, token);
            com_call_release(out.read_unaligned());
            assert_eq!((slot[0], slot[9]), (0xcc, 0xcc));
            CoUninitialize();
        }).join().unwrap();
    }

    #[test]
    fn marshal_headers_must_fit_before_noaccess_boundary() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        use crate::misc::oleaut32::{BSTR_UserMarshal, BSTR_UserUnmarshal};
        unsafe {
            let base = VirtualAlloc(std::ptr::null_mut(), 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!base.is_null());
            let end = base.cast::<u8>().add(0x4000);
            let mut old = 0;
            assert_ne!(VirtualProtect(end.cast(), 0x4000, PAGE_NOACCESS, &mut old), 0);
            // Each wire header begins in writable memory but ends outside it.
            // On a native call the exception bridge returns the original
            // buffer. No prefix, output pointer or refcount may be modified.
            let four = end.sub(4);
            let eight = end.sub(8);
            let mut handle = 0x1234usize;
            let mut text = std::ptr::null_mut();
            let mut clip = 42u16;
            let mut global: HANDLE = std::ptr::null_mut();
            eight.cast::<u64>().write_unaligned(0xfeedface_deadbeef);
            assert_eq!(HWND_UserMarshal(&0, four, &handle), four);
            assert_eq!(HWND_UserUnmarshal(&0, four, &mut handle), four);
            assert_eq!(CLIPFORMAT_UserMarshal(&0, four, &clip), four);
            assert_eq!(CLIPFORMAT_UserUnmarshal(&0, four, &mut clip), four);
            assert_eq!(HGLOBAL_UserMarshal(&3, eight, &global), eight);
            assert_eq!(BSTR_UserMarshal(&0, eight, &text), eight);
            assert_eq!(BSTR_UserUnmarshal(&0, eight, &mut text), eight);
            let mut string = 0;
            let data = [65u16, 0];
            assert_eq!(WindowsCreateString(data.as_ptr(), 1, &mut string), S_OK);
            assert_eq!(HSTRING_UserMarshal(&3, eight, &string), eight);
            assert_eq!(HSTRING_UserUnmarshal(&3, eight, &mut handle), eight);
            assert_eq!(WindowsDeleteString(string), S_OK);
            assert_eq!(eight.cast::<u64>().read_unaligned(), 0xfeedface_deadbeef);
            eight.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
            assert_eq!(HGLOBAL_UserUnmarshal(&3, eight, &mut global), eight);
            eight.cast::<u32>().write_unaligned(WDT_REMOTE_CALL);
            assert_eq!(HGLOBAL_UserUnmarshal(&0, eight, &mut global), eight);
            assert_eq!(CLIPFORMAT_UserUnmarshal(&0, eight, &mut clip), eight);
            assert_eq!((handle, clip), (0x1234, 42));
            assert!(text.is_null() && global.is_null());
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn local_handle_wire_alignment_sign_extension_and_errors() {
        unsafe {
            for kind in ["HWND", "HACCEL", "HICON", "HMENU", "HDC", "HBRUSH", "HGLOBAL", "CLIPFORMAT"] {
                for op in ["UserSize", "UserMarshal", "UserUnmarshal", "UserFree"] {
                    let name = format!("{kind}_{op}");
                    assert_eq!(
                        crate::lookup("ole32.dll", &name).unwrap(),
                        crate::lookup("combase.dll", &name).unwrap(),
                    );
                }
            }
            let mut wire = [0xcccc_ccccu32; 8];
            let buffer = wire.as_mut_ptr().cast::<u8>().add(1);
            let flags = 0x0010_0000u32;
            let mut odd = [0u8; 10];
            let handle = odd.as_mut_ptr().add(1).cast::<usize>();
            handle.write_unaligned(0x1234_5678_ffff_fff0);
            assert_eq!(HWND_UserSize(&flags, 1, handle), 12);
            assert_eq!(HWND_UserMarshal(&flags, buffer, handle), buffer.add(11));
            assert_eq!(wire[..3], [0xcccc_cccc, WDT_INPROC_CALL, 0xffff_fff0]);
            assert_eq!(HWND_UserUnmarshal(&flags, buffer, handle), buffer.add(11));
            assert_eq!(handle.read_unaligned(), -16isize as usize);
            HWND_UserFree(&flags, handle);
            assert_eq!(handle.read_unaligned(), -16isize as usize);
            wire[1] = WDT_REMOTE_CALL;
            assert_eq!(HWND_UserUnmarshal(&flags, buffer, handle), buffer);
            assert_eq!(HWND_UserMarshal(&2, buffer, handle), buffer);
            assert_eq!(wire[1], WDT_REMOTE_CALL);
            assert_eq!(HWND_UserSize(&flags, u32::MAX, handle), u32::MAX);
        }
    }

    #[test]
    fn hstring_inproc_duplicate_and_local_binary_copy() {
        unsafe {
            let text = [0x41u16, 0, 0xd83c, 0xdf70, 0x5a, 0];
            let mut header = [0u8; 25];
            let mut reference = 0usize;
            assert_eq!(WindowsCreateStringReference(
                text.as_ptr(), 5, header.as_mut_ptr().add(1), &mut reference,
            ), S_OK);
            for flags in [3u32, 0] {
                let mut storage = [0xcccc_cccc_cccc_ccccu64; 7];
                let start = storage.as_mut_ptr().cast::<u8>();
                let buffer = start.add(1);
                let mut result = 0;
                let size = HSTRING_UserSize(&flags, 1, &reference);
                assert_eq!(size, if flags == 3 { 24 } else { 26 });
                let end = start.add(size as usize);
                assert_eq!(HSTRING_UserMarshal(&flags, buffer, &reference), end);
                assert_eq!(start.add(8).cast::<u32>().read_unaligned(), WDT_INPROC64_CALL);
                start.add(8).cast::<u32>().write_unaligned(0xdead_beef);
                assert_eq!(HSTRING_UserUnmarshal(&flags, buffer, &mut result), end);
                assert_ne!(result, reference);
                assert_eq!(read_hstring_units(result), text[..5]);
                HSTRING_UserFree(&flags, &mut result);
                if flags == 0 {
                    assert_eq!(WindowsDeleteString(result), S_OK);
                }
                assert_eq!(end.read(), 0xcc);
            }
            assert_eq!(WindowsDeleteString(reference), S_OK);
        }
    }

    #[test]
    fn clipboard_wire_builtin_and_registered_format_names() {
        unsafe {
            let name = strings::to_wide_z("Factory-wire-Ω");
            let custom = crate::user32::misc::RegisterClipboardFormatW(name.as_ptr()) as u16;
            assert!(custom >= 0xc000);
            for (flags, format) in [(2u32, custom), (0, custom), (2, 13)] {
                let mut words = [0xcccc_ccccu32; 64];
                let start = words.as_mut_ptr().cast::<u8>();
                let buffer = start.add(1);
                let size = CLIPFORMAT_UserSize(&flags, 1, &format);
                let remote = flags == 2 && format == custom;
                let expected = if remote { 24 + name.len() * 2 } else { 12 };
                assert_eq!(size as usize, expected);
                let end = start.add(expected);
                assert_eq!(CLIPFORMAT_UserMarshal(&flags, buffer, &format), end);
                assert_eq!(words[1], if remote { WDT_REMOTE_CALL } else { WDT_INPROC_CALL });
                let mut result = 0;
                assert_eq!(CLIPFORMAT_UserUnmarshal(&flags, buffer, &mut result), end);
                assert_eq!(result, format);
                assert_eq!(end.read(), 0xcc);
                if remote {
                    words[5] += 1;
                    assert_eq!(CLIPFORMAT_UserUnmarshal(&flags, buffer, &mut result), buffer);
                    assert_eq!(words[5], name.len() as u32 + 1);
                }
            }
        }
    }

    #[test]
    fn hglobal_wire_copy_alias_and_redundant_fields() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};
        unsafe {
            let input = GlobalAlloc(2, 7);
            assert!(!input.is_null());
            let src = GlobalLock(input);
            assert!(!src.is_null());
            std::ptr::copy_nonoverlapping(b"abc\0XYZ".as_ptr(), src.cast(), 7);
            GlobalUnlock(input);
            for flags in [0u32, 3] {
                let mut words = [0xcccc_ccccu32; 12];
                let start = words.as_mut_ptr().cast::<u8>();
                let buffer = start.add(1);
                let size = HGLOBAL_UserSize(&flags, 1, &input);
                assert_eq!(size, if flags == 3 { 16 } else { 31 });
                let end = start.add(size as usize);
                assert_eq!(HGLOBAL_UserMarshal(&flags, buffer, &input), end);
                let mut output = std::ptr::null_mut();
                assert_eq!(HGLOBAL_UserUnmarshal(&flags, buffer, &mut output), end);
                assert_eq!(input == output, flags == 3);
                assert_eq!(GlobalSize(output), 7);
                let data = GlobalLock(output);
                assert!(!data.is_null());
                assert_eq!(std::slice::from_raw_parts(data.cast::<u8>(), 7), b"abc\0XYZ");
                GlobalUnlock(output);
                HGLOBAL_UserFree(&flags, &mut output);
                assert_eq!(GlobalSize(input), 7);
                if flags == 0 {
                    words[5] = 8;
                    output = std::ptr::null_mut();
                    assert_eq!(HGLOBAL_UserUnmarshal(&flags, buffer, &mut output), buffer);
                    assert!(output.is_null());
                    assert_eq!(words[5], 8);
                }
            }
            assert!(GlobalFree(input).is_null());
        }
    }

    #[test]
    fn com_call_context_cancellation_and_server_refcounts() {
        unsafe {
            let null = std::ptr::null_mut();
            let mut previous = 1usize as *mut c_void;
            let mut object = null;
            let mut out = null;
            assert_eq!(CoGetCallContext(&IID_IUnknown, &mut out), RPC_E_CALL_COMPLETE);
            assert_eq!(CreateErrorInfo(&mut object), S_OK);
            assert_eq!(CoSwitchCallContext(object, &mut previous), S_OK);
            assert!(previous.is_null());
            assert_eq!(CoGetCallContext(&IID_ICreateErrorInfo, &mut out), S_OK);
            assert_eq!(out, object);
            assert_eq!(com_call_release(out), 1);
            assert_eq!(CoDisableCallCancellation(null), CO_E_CANCEL_DISABLED);
            assert_eq!(CoEnableCallCancellation(null), S_OK);
            assert_eq!(CoEnableCallCancellation(null), S_OK);
            assert_eq!(CoDisableCallCancellation(null), S_OK);

            let id = CoGetCurrentProcess();
            let other_id = std::thread::spawn(|| {
                let mut result = std::ptr::null_mut();
                assert_eq!(CoGetCallContext(&IID_IUnknown, &mut result), RPC_E_CALL_COMPLETE);
                assert_eq!(CoDisableCallCancellation(std::ptr::null_mut()), CO_E_CANCEL_DISABLED);
                CoGetCurrentProcess()
            }).join().unwrap();
            assert_ne!(id, 0);
            assert_ne!(other_id, id);
            assert_eq!(CoGetCurrentProcess(), id);
            assert_eq!(CoDisableCallCancellation(null), S_OK);
            assert_eq!(CoDisableCallCancellation(null), CO_E_CANCEL_DISABLED);

            let mut odd = [0u8; 10];
            let previous = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(CoSwitchCallContext(null, previous), S_OK);
            assert_eq!(previous.read_unaligned(), object);
            assert_eq!(com_call_release(object), 0);
            assert_eq!(CoGetCallContext(&IID_IUnknown, &mut out), RPC_E_CALL_COMPLETE);

            let first = CoAddRefServerProcess();
            assert_eq!(CoAddRefServerProcess(), first + 1);
            assert_eq!(CoReleaseServerProcess(), first);
            assert_eq!(CoReleaseServerProcess(), first - 1);
        }
    }

    #[test]
    fn hresult_streaming_and_ole32_forwarders() {
        unsafe {
            for name in [
                "CoSwitchCallContext", "CoGetCallContext", "CoMarshalHresult",
                "CoUnmarshalHresult", "CoFileTimeNow", "CreateErrorInfo",
                "GetErrorInfo", "SetErrorInfo", "ProgIDFromCLSID",
            ] {
                let actual = crate::lookup("ole32.dll", name).unwrap();
                assert_eq!(Some(actual), crate::lookup("combase.dll", name), "{name}");
            }
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", 202), Some(CreateErrorInfo as *const ()));
            assert_eq!(CoMarshalHresult(std::ptr::null_mut(), E_POINTER), E_POINTER);
            let mut stream = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stream), S_OK);
            for value in [E_INVALIDARG, S_FALSE, S_OK] {
                assert_eq!(CoMarshalHresult(stream, value), S_OK);
            }
            assert_eq!(crate::com::com_call_slot(stream, 5, 0, 0, 0), S_OK);
            let mut bytes = [0xabu8; 6];
            let result = bytes.as_mut_ptr().add(1).cast::<HRESULT>();
            for expected in [E_INVALIDARG, S_FALSE, S_OK] {
                assert_eq!(CoUnmarshalHresult(stream, result), S_OK);
                assert_eq!(result.read_unaligned(), expected);
            }
            assert_eq!(CoUnmarshalHresult(stream, result), S_FALSE);
            assert_eq!([bytes[0], bytes[5]], [0xab; 2]);
            assert_eq!(com_call_release(stream), 0);
        }
    }

    #[test]
    fn proxy_class_registration_and_implicit_mta_lifetime() {
        unsafe {
            let iid = Guid::from_bytes(crate::misc::new_guid());
            let registry = Guid::from_bytes(crate::misc::new_guid());
            let first = Guid::from_bytes(crate::misc::new_guid());
            let second = Guid::from_bytes(crate::misc::new_guid());
            let mut bytes = [0x55u8; 18];
            let out = bytes.as_mut_ptr().add(1).cast::<Guid>();
            assert_eq!(InternalIsProcessInitialized(), FALSE);
            assert_eq!(CoRegisterPSClsid(&iid, &first), CO_E_NOTINITIALIZED);
            assert_eq!(CoGetPSClsid(&iid, out), CO_E_NOTINITIALIZED);
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            assert_eq!(InternalIsProcessInitialized(), TRUE);
            assert_eq!(CoGetPSClsid(&iid, out), REGDB_E_IIDNOTREG);
            let root = 0x8000_0000usize as HANDLE;
            let key = strings::to_wide_z(&format!(
                r"Interface\{}\ProxyStubClsid32", crate::misc::guid_string(iid.to_bytes().as_ptr()),
            ));
            let value = strings::to_wide_z(&crate::misc::guid_string(registry.to_bytes().as_ptr()));
            assert_eq!(crate::advapi32::RegSetValueW(root, key.as_ptr(), 1, value.as_ptr(), 78), 0);
            assert_eq!(CoGetPSClsid(&iid, out), S_OK);
            assert!(out.read_unaligned() == registry);
            assert_eq!(CoRegisterPSClsid(&iid, &first), S_OK);
            std::thread::spawn(move || {
                let mut copy = Guid::default();
                assert_eq!(InternalIsProcessInitialized(), TRUE);
                assert_eq!(CoGetPSClsid(&iid, &mut copy), S_OK);
                assert!(copy == first);
                assert_eq!(CoRegisterPSClsid(&iid, &second), S_OK);
            }).join().unwrap();
            assert_eq!(CoGetPSClsid(&iid, out), S_OK);
            assert!(out.read_unaligned() == second);
            let mut cookie = std::ptr::null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut cookie), S_OK);
            CoUninitialize();
            assert_eq!(CoGetPSClsid(&iid, out), S_OK);
            assert!(out.read_unaligned() == second);
            assert_eq!(CoDecrementMTAUsage(cookie), S_OK);
            assert_eq!(InternalIsProcessInitialized(), FALSE);
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 2), S_OK);
            assert_eq!(CoGetPSClsid(&iid, out), S_OK);
            assert!(out.read_unaligned() == registry);
            assert_eq!(crate::advapi32::RegDeleteKeyW(root, key.as_ptr()), 0);
            assert_eq!((bytes[0], bytes[17]), (0x55, 0x55));
            CoUninitialize();
        }
    }

    #[test]
    fn proxy_registry_tracks_direct_ole_calls_and_thread_exit() {
        unsafe {
            let iid = Guid::from_bytes(crate::misc::new_guid());
            let clsid = Guid::from_bytes(crate::misc::new_guid());
            let null = std::ptr::null_mut();
            assert_eq!(ole32::CoInitialize(null), S_OK);
            assert_eq!(ole32::CoInitialize(null), S_FALSE);
            assert_eq!(ole32::CoInitializeEx(null, 0), 0x8001_0106u32 as i32);
            assert_eq!(CoRegisterPSClsid(&iid, &clsid), S_OK);
            ole32::CoUninitialize();
            std::thread::spawn(move || {
                // The parent STA does not grant this worker implicit access.
                assert_eq!(InternalIsProcessInitialized(), FALSE);
                assert_eq!(ole32::CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
                let mut copy = Guid::default();
                assert_eq!(CoGetPSClsid(&iid, &mut copy), S_OK);
                assert!(copy == clsid);
                // Exercise the registration guard on unbalanced thread exit.
            }).join().unwrap();
            let mut copy = Guid::default();
            assert_eq!(CoGetPSClsid(&iid, &mut copy), S_OK);
            assert!(copy == clsid);
            ole32::CoUninitialize();
            assert_eq!(InternalIsProcessInitialized(), FALSE);
            assert_eq!(ole32::CoInitialize(null), S_OK);
            assert_eq!(CoGetPSClsid(&iid, &mut copy), REGDB_E_IIDNOTREG);
            ole32::CoUninitialize();
        }
    }

    #[test]
    fn class_substitution_changes_activation_and_restores_default() {
        unsafe {
            let original = Guid::from_bytes(crate::misc::new_guid());
            let target = crate::misc::olepro32::CLSID_StdPicture;
            let mut output = Guid::default();
            assert_eq!(CoGetTreatAsClass(&original, &mut output), S_FALSE);
            assert!(output == original);
            assert_eq!(CoTreatAsClass(&original, &target), REGDB_E_CLASSNOTREG);
            let root = 0x8000_0000usize as HANDLE;
            let key = strings::to_wide_z(&format!(
                r"CLSID\{}", crate::misc::guid_string(original.to_bytes().as_ptr()),
            ));
            let mut hkey = std::ptr::null_mut();
            assert_eq!(crate::advapi32::RegCreateKeyExW(
                root, key.as_ptr(), 0, std::ptr::null_mut(), 0, 0x000f_003f,
                std::ptr::null_mut(), &mut hkey, std::ptr::null_mut(),
            ), 0);
            assert_eq!(CoTreatAsClass(&original, &target), S_OK);
            assert_eq!(CoGetTreatAsClass(&original, &mut output), S_OK);
            assert!(output == target);
            let mut obj = std::ptr::null_mut();
            let activate = |ctx, out| ole32::CoCreateInstance(
                original.to_bytes().as_ptr(), std::ptr::null_mut(), ctx,
                IID_IUnknown.to_bytes().as_ptr(), out,
            );
            assert_eq!(activate(1, &mut obj), S_OK);
            assert!(!obj.is_null());
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(activate(0x0040_0001, &mut obj), REGDB_E_CLASSNOTREG);
            assert_eq!(CoTreatAsClass(&original, &Guid::default()), S_OK);
            assert_eq!(activate(1, &mut obj), REGDB_E_CLASSNOTREG);
            let auto = strings::to_wide_z("AutoTreatAs");
            let name = strings::to_wide_z(&crate::misc::guid_string(target.to_bytes().as_ptr()));
            assert_eq!(crate::advapi32::RegSetValueW(hkey, auto.as_ptr(), 1, name.as_ptr(), 78), 0);
            assert_eq!(CoTreatAsClass(&original, &original), S_OK);
            assert_eq!(CoGetTreatAsClass(&original, &mut output), S_OK);
            assert!(output == target);
            assert_eq!(crate::advapi32::RegDeleteKeyW(hkey, auto.as_ptr()), 0);
            assert_eq!(CoTreatAsClass(&original, &original), S_OK);
            assert_eq!(CoGetTreatAsClass(&original, &mut output), S_FALSE);
            assert!(output == original);
            crate::advapi32::RegCloseKey(hkey);
            assert_eq!(crate::advapi32::RegDeleteKeyW(root, key.as_ptr()), 0);
        }
    }

    #[test]
    fn copy_proxy_dispatch_and_temporary_interface_ownership() {
        use crate::com::{qi_helper, ComObj};
        type Proxy = ComObj<()>;
        unsafe extern "win64" fn qi(
            this: *mut Proxy, iid: *const Guid, out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_ICLIENT_SECURITY])
        }
        unsafe extern "win64" fn query(
            this: *mut Proxy, proxy: *mut c_void, authn: *mut u32, authz: *mut u32,
            name: *mut LPWSTR, level: *mut u32, imp: *mut u32,
            identity: *mut *mut c_void, capabilities: *mut u32,
        ) -> HRESULT {
            if this.cast::<c_void>() != proxy || capabilities.is_null() {
                return E_INVALIDARG;
            }
            for (out, value) in [(authn, 10), (authz, 11), (level, 5), (imp, 3)] {
                if !out.is_null() { out.write_unaligned(value); }
            }
            if !name.is_null() { name.write_unaligned(std::ptr::null_mut()); }
            if !identity.is_null() { identity.write_unaligned(proxy); }
            capabilities.write_unaligned(0x8000_0007);
            S_FALSE
        }
        unsafe extern "win64" fn set(
            this: *mut Proxy, proxy: *mut c_void, authn: u32, authz: u32,
            name: LPCWSTR, level: u32, imp: u32, identity: *mut c_void, capabilities: u32,
        ) -> HRESULT {
            if this.cast::<c_void>() == proxy && name.is_null() && identity == proxy
                && (authn, authz, level, imp, capabilities) == (10, 11, 5, 3, 0x8000_0007)
            {
                S_OK
            } else {
                E_INVALIDARG
            }
        }
        unsafe extern "win64" fn copy(
            this: *mut Proxy, proxy: *mut c_void, out: *mut *mut c_void,
        ) -> HRESULT {
            if this.cast::<c_void>() != proxy {
                return E_INVALIDARG;
            }
            CreateErrorInfo(out)
        }
        unsafe {
            let vtable = [
                qi as *const () as usize, com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize, query as *const () as usize,
                set as *const () as usize, copy as *const () as usize,
            ];
            for &entry in &vtable {
                if entry != 0 { crate::register_native_va(entry as u64, entry); }
            }
            let original = ComObj::new(vtable.as_ptr(), ()).cast::<c_void>();
            let (mut authn, mut authz, mut level, mut imp) = (0, 0, 0, 0);
            let mut name = 1usize as LPWSTR;
            let mut identity = std::ptr::null_mut();
            let mut odd = [0xa5u8; 6];
            let caps = odd.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(CoQueryProxyBlanket(
                original, &mut authn, &mut authz, &mut name, &mut level, &mut imp,
                &mut identity, caps,
            ), S_FALSE);
            assert!(name.is_null());
            assert_eq!(identity, original);
            assert_eq!(odd, [0xa5, 7, 0, 0, 0x80, 0xa5]);
            assert_eq!(ole32::CoSetProxyBlanket(
                original, authn, authz, name, level, imp, identity, caps.read_unaligned(),
            ), S_OK);
            assert_eq!(CoSetProxyBlanket(
                original, authn, authz, name, level, imp, identity, 0,
            ), E_INVALIDARG);
            assert_eq!(ComObj::ref_count(original.cast::<Proxy>()), 1);
            let mut other = std::ptr::null_mut();
            assert_eq!(CoCopyProxy(original, &mut other), S_OK);
            assert_ne!(original, other);
            assert_eq!(com_call_release(original), 0);
            let mut bad_copy = 1usize as *mut c_void;
            assert_eq!(CoCopyProxy(other, &mut bad_copy), E_NOINTERFACE);
            assert!(bad_copy.is_null());
            assert_eq!(com_call_release(other), 0);
        }
    }

    #[test]
    fn progid_from_clsid_reads_virtual_hkcr_and_owns_result() {
        unsafe {
            let id = Guid::from_bytes(crate::misc::new_guid());
            let key = strings::to_wide_z(&format!(
                r"CLSID\{}\ProgID", crate::misc::guid_string(id.to_bytes().as_ptr())
            ));
            let mut output = 1usize as LPWSTR;
            assert_eq!(ProgIDFromCLSID(&id, &mut output), REGDB_E_CLASSNOTREG);
            assert!(output.is_null());
            let root = 0x8000_0000usize as HANDLE;
            let mut hkey = std::ptr::null_mut();
            assert_eq!(crate::advapi32::RegCreateKeyExW(
                root, key.as_ptr(), 0, std::ptr::null_mut(), 0, 0x000f_003f,
                std::ptr::null_mut(), &mut hkey, std::ptr::null_mut(),
            ), 0);
            let name = strings::to_wide_z("Factory.Ω.Component.12");
            assert_eq!(crate::advapi32::RegSetValueExW(
                hkey, std::ptr::null(), 0, 1, name.as_ptr().cast(), (name.len() * 2) as u32,
            ), 0);
            crate::advapi32::RegCloseKey(hkey);
            assert_eq!(ProgIDFromCLSID(&id, &mut output), S_OK);
            assert_eq!(strings::from_wide(output), "Factory.Ω.Component.12");
            CoTaskMemFree(output.cast());
            assert_eq!(crate::advapi32::RegDeleteKeyW(root, key.as_ptr()), 0);
        }
    }

    #[test]
    fn hstring_lifecycle_and_operations() {
        unsafe {
            let hello = strings::to_wide_z("Hello");
            let world = strings::to_wide_z(" World");
            let mut h1: usize = 0;
            let mut h2: usize = 0;

            assert_eq!(WindowsCreateString(hello.as_ptr(), 5, &mut h1), S_OK);
            assert_eq!(WindowsCreateString(world.as_ptr(), 6, &mut h2), S_OK);
            assert_eq!(WindowsGetStringLen(h1), 5);
            assert_eq!(WindowsIsStringEmpty(h1), FALSE);
            assert_eq!(WindowsIsStringEmpty(0), TRUE);
            assert_eq!(WindowsGetStringLen(0), 0);

            // Duplicate increases refcount on heap string.
            let mut h1_dup: usize = 0;
            assert_eq!(WindowsDuplicateString(h1, &mut h1_dup), S_OK);
            assert_eq!(h1_dup, h1);

            // Compare
            let mut cmp = 99;
            assert_eq!(WindowsCompareStringOrdinal(h1, h1_dup, &mut cmp), S_OK);
            assert_eq!(cmp, 0);
            assert_eq!(WindowsCompareStringOrdinal(h1, h2, &mut cmp), S_OK);
            assert!(cmp > 0); // 'H' (0x48) > ' ' (0x20)

            // Concat
            let mut cat: usize = 0;
            assert_eq!(WindowsConcatString(h1, h2, &mut cat), S_OK);
            assert_eq!(hstring_to_rust(cat), "Hello World");

            // Substring
            let mut sub1: usize = 0;
            assert_eq!(WindowsSubstring(cat, 6, &mut sub1), S_OK);
            assert_eq!(hstring_to_rust(sub1), "World");
            assert_eq!(WindowsSubstring(cat, 100, &mut sub1), E_BOUNDS);

            let mut sub2: usize = 0;
            assert_eq!(WindowsSubstringWithSpecifiedLength(cat, 0, 5, &mut sub2), S_OK);
            assert_eq!(hstring_to_rust(sub2), "Hello");
            assert_eq!(WindowsSubstringWithSpecifiedLength(cat, 9, 5, &mut sub2), E_BOUNDS);

            // Trim
            let pad = strings::to_wide_z("  abc  ");
            let sp = strings::to_wide_z(" ");
            let mut hpad: usize = 0;
            let mut hsp: usize = 0;
            let mut t1: usize = 0;
            let mut t2: usize = 0;
            assert_eq!(WindowsCreateString(pad.as_ptr(), 7, &mut hpad), S_OK);
            assert_eq!(WindowsCreateString(sp.as_ptr(), 1, &mut hsp), S_OK);
            assert_eq!(WindowsTrimStringStart(hpad, hsp, &mut t1), S_OK);
            assert_eq!(hstring_to_rust(t1), "abc  ");
            assert_eq!(WindowsTrimStringEnd(t1, hsp, &mut t2), S_OK);
            assert_eq!(hstring_to_rust(t2), "abc");

            // Embedded NUL
            let emb: [u16; 4] = [b'a' as u16, 0, b'b' as u16, 0];
            let mut hemb: usize = 0;
            let mut has_nul: BOOL = FALSE;
            assert_eq!(WindowsCreateString(emb.as_ptr(), 3, &mut hemb), S_OK);
            assert_eq!(WindowsStringHasEmbeddedNull(hemb, &mut has_nul), S_OK);
            assert_eq!(has_nul, TRUE);
            assert_eq!(WindowsStringHasEmbeddedNull(h1, &mut has_nul), S_OK);
            assert_eq!(has_nul, FALSE);

            for h in [h1, h1_dup, h2, cat, sub1, sub2, hpad, hsp, t1, t2, hemb] {
                assert_eq!(WindowsDeleteString(h), S_OK);
            }
        }
    }

    #[test]
    fn hstring_reference_and_preallocate_buffer() {
        unsafe {
            let wide = strings::to_wide_z("FastPass");
            let mut hdr = [0u8; 24];
            let mut href: usize = 0;
            assert_eq!(
                WindowsCreateStringReference(wide.as_ptr(), 8, hdr.as_mut_ptr(), &mut href),
                S_OK
            );
            assert_eq!(hstring_to_rust(href), "FastPass");

            // Non-NUL terminated slice must fail with E_INVALIDARG.
            let mut bad_ref: usize = 0;
            assert_eq!(
                WindowsCreateStringReference(wide.as_ptr(), 4, hdr.as_mut_ptr(), &mut bad_ref),
                E_INVALIDARG
            );

            // Duplicating a fast-pass reference creates an independent heap HSTRING.
            let mut hcopy: usize = 0;
            assert_eq!(WindowsDuplicateString(href, &mut hcopy), S_OK);
            assert_ne!(hcopy, href);
            assert_eq!(hstring_to_rust(hcopy), "FastPass");
            assert_eq!(WindowsDeleteString(href), S_OK); // no-op
            assert_eq!(WindowsDeleteString(hcopy), S_OK);

            // Preallocate + promote
            let mut mut_buf: *mut u16 = std::ptr::null_mut();
            let mut buf_handle: usize = 0;
            assert_eq!(WindowsPreallocateStringBuffer(3, &mut mut_buf, &mut buf_handle), S_OK);
            std::ptr::write_unaligned(mut_buf.add(0), b'X' as u16);
            std::ptr::write_unaligned(mut_buf.add(1), b'Y' as u16);
            std::ptr::write_unaligned(mut_buf.add(2), b'Z' as u16);
            let mut promoted: usize = 0;
            assert_eq!(WindowsPromoteStringBuffer(buf_handle, &mut promoted), S_OK);
            assert_eq!(hstring_to_rust(promoted), "XYZ");
            assert_eq!(WindowsDeleteString(promoted), S_OK);

            // Preallocate + delete without promoting
            let mut mut_buf2: *mut u16 = std::ptr::null_mut();
            let mut buf_handle2: usize = 0;
            assert_eq!(WindowsPreallocateStringBuffer(4, &mut mut_buf2, &mut buf_handle2), S_OK);
            assert_eq!(WindowsDeleteStringBuffer(buf_handle2), S_OK);
        }
    }

    #[test]
    fn hstring_inspect_string_and_inspect2() {
        unsafe extern "win64" fn mem_reader(
            _ctx: *mut c_void,
            read_addr: u64,
            length: u32,
            buffer: *mut u8,
        ) -> HRESULT {
            std::ptr::copy_nonoverlapping(read_addr as *const u8, buffer, length as usize);
            S_OK
        }

        unsafe {
            crate::register_native_va(mem_reader as *const () as u64, mem_reader as *const () as usize);
            let s = strings::to_wide_z("InspectMe");
            let mut h: usize = 0;
            assert_eq!(WindowsCreateString(s.as_ptr(), 9, &mut h), S_OK);

            let mut out_len: u32 = 0;
            let mut out_addr: usize = 0;
            assert_eq!(
                WindowsInspectString(
                    h,
                    IMAGE_FILE_MACHINE_AMD64,
                    mem_reader as *const c_void,
                    std::ptr::null_mut(),
                    &mut out_len,
                    &mut out_addr,
                ),
                S_OK
            );
            assert_eq!(out_len, 9);
            assert_eq!(out_addr as *const u16, WindowsGetStringRawBuffer(h, std::ptr::null_mut()));

            let mut out_len2: u32 = 0;
            let mut out_addr2: u64 = 0;
            assert_eq!(
                WindowsInspectString2(
                    h as u64,
                    IMAGE_FILE_MACHINE_ARM64,
                    mem_reader as *const c_void,
                    std::ptr::null_mut(),
                    &mut out_len2,
                    &mut out_addr2,
                ),
                S_OK
            );
            assert_eq!(out_len2, 9);
            assert_eq!(out_addr2 as usize, out_addr);
            assert_eq!(WindowsDeleteString(h), S_OK);
        }
    }

    #[test]
    fn restricted_error_info_and_originate() {
        unsafe {
            let mut flags: u32 = 0;
            assert_eq!(RoGetErrorReportingFlags(&mut flags), S_OK);
            assert_eq!(flags, RO_ERROR_REPORTING_USESETERRORINFO);
            assert_eq!(
                RoSetErrorReportingFlags(
                    RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS | RO_ERROR_REPORTING_FORCEEXCEPTIONS
                ),
                E_INVALIDARG
            );

            // S_OK does not originate an error.
            let msg = rust_to_hstring("boom").unwrap();
            assert_eq!(RoOriginateError(S_OK, msg), FALSE);
            assert_eq!(RoOriginateError(E_FAIL, msg), TRUE);

            let mut rei: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei), S_OK);
            assert!(!rei.is_null());

            let mut desc: *mut u16 = std::ptr::null_mut();
            let mut err_hr: HRESULT = 0;
            let mut rdesc: *mut u16 = std::ptr::null_mut();
            let mut sid: *mut u16 = std::ptr::null_mut();
            let hr = call_com_args(
                rei,
                3, // IRestrictedErrorInfo::GetErrorDetails
                &[
                    (&mut desc as *mut *mut u16) as u64,
                    (&mut err_hr as *mut HRESULT) as u64,
                    (&mut rdesc as *mut *mut u16) as u64,
                    (&mut sid as *mut *mut u16) as u64,
                ],
            );
            assert_eq!(hr, S_OK);
            assert_eq!(err_hr, E_FAIL);
            assert_eq!(strings::from_wide(rdesc), "boom");
            oleaut32::SysFreeString(desc);
            oleaut32::SysFreeString(rdesc);
            oleaut32::SysFreeString(sid);
            com_call_release(rei);

            // Subsequent GetRestrictedErrorInfo returns S_FALSE (slot was cleared).
            let mut rei2: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei2), S_FALSE);
            assert!(rei2.is_null());
            assert_eq!(WindowsDeleteString(msg), S_OK);
        }
    }

    #[test]
    fn apartment_mta_usage_and_agile_reference() {
        unsafe {
            let mut cookie: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut cookie), S_OK);
            assert!(!cookie.is_null());

            let mut apt_type: i32 = -99;
            let mut qual: i32 = -99;
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert_eq!(apt_type, APTTYPE_MTA);

            let mut tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut tok), S_OK);
            assert_ne!(tok, 0);

            // Test RoGetAgileReference with a real CreateErrorInfo COM object.
            let mut cei: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateErrorInfo(&mut cei), S_OK);
            let mut agile: *mut c_void = std::ptr::null_mut();
            let iid_cei = IID_ICreateErrorInfo.to_bytes();
            assert_eq!(
                RoGetAgileReference(AGILEREFERENCE_DEFAULT, iid_cei.as_ptr(), cei, &mut agile),
                S_OK
            );
            let mut resolved: *mut c_void = std::ptr::null_mut();
            let iid_ei = IID_IErrorInfo;
            let rhr = call_com_args(
                agile,
                3, // IAgileReference::Resolve
                &[(&iid_ei as *const Guid) as u64, (&mut resolved as *mut *mut c_void) as u64],
            );
            assert_eq!(rhr, S_OK);
            assert!(!resolved.is_null());
            com_call_release(resolved);
            com_call_release(agile);
            com_call_release(cei);

            assert_eq!(CoDecrementMTAUsage(cookie), S_OK);
        }
    }

    #[test]
    fn ro_activation_and_ole32_forwards() {
        unsafe {
            let pv_name = rust_to_hstring("Windows.Foundation.PropertyValue").unwrap();
            let mut pvs: *mut c_void = std::ptr::null_mut();
            let iid = crate::com::IID_IPropertyValueStatics.to_bytes();
            assert_eq!(RoGetActivationFactory(pv_name, iid.as_ptr(), &mut pvs), S_OK);
            assert!(!pvs.is_null());
            com_call_release(pvs);
            assert_eq!(WindowsDeleteString(pv_name), S_OK);

            // Test CoCreateGuid + StringFromGUID2 + IIDFromString roundtrip.
            let mut g1 = [0u8; 16];
            assert_eq!(CoCreateGuid(g1.as_mut_ptr()), S_OK);
            let mut wbuf = [0u16; 64];
            let n = StringFromGUID2(g1.as_ptr(), wbuf.as_mut_ptr(), 64);
            assert_eq!(n, 39);
            let mut g2 = [0u8; 16];
            assert_eq!(IIDFromString(wbuf.as_ptr(), g2.as_mut_ptr()), S_OK);
            assert_eq!(g1, g2);
        }
    }

    #[test]
    fn combase_exports_and_trim_replace() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "combase.dll")
            .expect("combase.dll registered");
        for req in [
            "WindowsCreateString",
            "WindowsCreateStringReference",
            "WindowsDeleteString",
            "WindowsInspectString2",
            "RoInitialize",
            "RoGetActivationFactory",
            "RoOriginateError",
            "GetRestrictedErrorInfo",
            "RoGetAgileReference",
            "CoIncrementMTAUsage",
            "CoGetApartmentType",
            "CoGetContextToken",
            "CoCreateInstanceEx",
            "PropVariantCopy",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "combase.dll missing export {req}"
            );
        }

        unsafe {
            let src = rust_to_hstring("...hello world...").unwrap();
            let trim = rust_to_hstring(".").unwrap();
            let mut ts: usize = 0;
            let mut te: usize = 0;
            assert_eq!(WindowsTrimStringStart(src, trim, &mut ts), S_OK);
            assert_eq!(hstring_to_rust(ts), "hello world...");
            assert_eq!(WindowsTrimStringEnd(ts, trim, &mut te), S_OK);
            assert_eq!(hstring_to_rust(te), "hello world");

            let needle = rust_to_hstring("world").unwrap();
            let repl = rust_to_hstring("WinRT").unwrap();
            let mut out: usize = 0;
            assert_eq!(WindowsReplaceString(te, needle, repl, &mut out), S_OK);
            assert_eq!(hstring_to_rust(out), "hello WinRT");

            for h in [src, trim, ts, te, needle, repl, out] {
                assert_eq!(WindowsDeleteString(h), S_OK);
            }
        }
    }

    #[test]
    fn default_context_pins_main_sta_and_rejects_cross_apartment_callback() {
        unsafe {
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(CoGetDefaultContext(APTTYPE_CURRENT, &IID_IUnknown, &mut out), CO_E_NOTINITIALIZED);
            assert!(out.is_null());
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(CoGetDefaultContext(APTTYPE_STA, &IID_IUnknown, &mut out), E_INVALIDARG);
            assert_eq!(CoGetDefaultContext(2, &IID_IUnknown, &mut out), E_NOINTERFACE);
            assert_eq!(CoGetDefaultContext(APTTYPE_CURRENT, &Guid::ZERO, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            let mut token = 0usize;
            assert_eq!(CoGetContextToken(&mut token), S_OK);
            assert_eq!(CoGetDefaultContext(APTTYPE_CURRENT, &IID_IObjContext, &mut out), S_OK);
            assert_eq!(out as usize, token);
            com_call_release(out);
            let retained = std::thread::spawn(move || {
                assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
                let mut mta = std::ptr::null_mut();
                let mut main = std::ptr::null_mut();
                let mut callback = std::ptr::null_mut();
                assert_eq!(CoGetDefaultContext(APTTYPE_MTA, &IID_IUnknown, &mut mta), S_OK);
                assert_ne!(mta as usize, token);
                assert_eq!(CoGetDefaultContext(APTTYPE_MAINSTA, &IID_IUnknown, &mut main), S_OK);
                assert_eq!(main as usize, token);
                assert_eq!(com_call_qi(main, &IID_IContextCallback, &mut callback), S_OK);
                assert_eq!(call_com_args(callback, 3, &[1, 0, 0, 0, 0]), 0x8001_010eu32 as i32);
                com_call_release(callback);
                com_call_release(mta);
                CoUninitialize();
                main as usize
            }).join().unwrap();
            CoUninitialize();
            assert_eq!(com_call_qi(retained as *mut c_void, &IID_IContext, &mut out), S_OK);
            assert_eq!(out as usize, token);
            com_call_release(out);
            com_call_release(retained as *mut c_void);
        }
    }

    #[test]
    fn context_token_obj_context_and_callback_subobjects() {
        unsafe extern "win64" fn test_ctx_cb(param: *mut c_void) -> HRESULT {
            let hit = param as *mut u32;
            std::ptr::write_unaligned(hit, 0xCAFE_BABE);
            S_OK
        }

        unsafe {
            let mut cookie: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut cookie), S_OK);

            let mut tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut tok), S_OK);
            assert_ne!(tok, 0);
            let ctx_ptr = tok as *mut c_void;

            // QI for IObjContext and IContextCallback must yield distinct subobject pointers.
            let mut obj_ctx: *mut c_void = std::ptr::null_mut();
            let mut cb_iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ctx_ptr, &IID_IObjContext, &mut obj_ctx), S_OK);
            assert_eq!(com_call_qi(ctx_ptr, &IID_IContextCallback, &mut cb_iface), S_OK);
            assert_eq!(obj_ctx, ctx_ptr);
            assert_ne!(cb_iface, obj_ctx);

            // IObjContext slots 3..=6 return E_NOTIMPL; slots 7..=13 (Reserved1..7) execute safely.
            let dummy_guid = Guid::ZERO;
            let mut flags: u32 = 99;
            let mut unk_out: *mut c_void = 1 as *mut c_void;
            let mut enum_out: *mut c_void = 1 as *mut c_void;
            assert_eq!(
                call_com_args(obj_ctx, 3, &[(&dummy_guid as *const Guid) as u64, 0, 0]),
                E_NOTIMPL
            );
            assert_eq!(
                call_com_args(obj_ctx, 4, &[(&dummy_guid as *const Guid) as u64]),
                E_NOTIMPL
            );
            assert_eq!(
                call_com_args(
                    obj_ctx,
                    5,
                    &[
                        (&dummy_guid as *const Guid) as u64,
                        (&mut flags as *mut u32) as u64,
                        (&mut unk_out as *mut *mut c_void) as u64,
                    ],
                ),
                E_NOTIMPL
            );
            assert_eq!(flags, 0);
            assert!(unk_out.is_null());
            assert_eq!(
                call_com_args(obj_ctx, 6, &[(&mut enum_out as *mut *mut c_void) as u64]),
                E_NOTIMPL
            );
            assert!(enum_out.is_null());
            for slot in 7..=13 {
                let _ = call_com_args(obj_ctx, slot, &[]);
            }

            // QI back from IContextCallback to IObjContext returns the primary subobject.
            let mut back: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cb_iface, &IID_IObjContext, &mut back), S_OK);
            assert_eq!(back, obj_ctx);

            // IContextCallback::ContextCallback (slot 3) invokes the callback with param.
            let mut marker: u32 = 0;
            let callback = test_ctx_cb as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            assert_eq!(
                call_com_args(
                    cb_iface,
                    3,
                    &[
                        test_ctx_cb as *const () as usize as u64,
                        (&mut marker as *mut u32) as u64,
                        (&IID_IContextCallback as *const Guid) as u64,
                        5,
                        0,
                    ],
                ),
                S_OK
            );
            assert_eq!(marker, 0xCAFE_BABE);

            com_call_release(back);
            com_call_release(cb_iface);
            com_call_release(obj_ctx);
            assert_eq!(CoDecrementMTAUsage(cookie), S_OK);
        }
    }

    #[test]
    fn apartment_mta_uninit_then_sta_gets_distinct_context_token() {
        std::thread::spawn(|| unsafe {
            // 1. Initialize MTA on a fresh thread.
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            let mut apt_type: i32 = -99;
            let mut qual: i32 = -99;
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert_eq!(apt_type, APTTYPE_MTA);

            let mut mta_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut mta_tok), S_OK);
            assert_ne!(mta_tok, 0);
            assert_eq!(mta_tok, *MTA_CONTEXT_TOKEN);

            // 2. Uninitialize MTA.
            CoUninitialize();
            let mut uninit_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut uninit_tok), CO_E_NOTINITIALIZED);

            // 3. Re-initialize as STA: must get a dedicated STA context token, NOT *MTA_CONTEXT_TOKEN.
            assert_eq!(
                CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert!(apt_type == APTTYPE_STA || apt_type == APTTYPE_MAINSTA);

            let mut sta_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut sta_tok), S_OK);
            assert_ne!(sta_tok, 0);
            assert_ne!(sta_tok, mta_tok);

            let mut obj_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(sta_tok as *mut c_void, &IID_IObjContext, &mut obj_ctx),
                S_OK
            );
            assert_eq!(obj_ctx as usize, sta_tok);
            com_call_release(obj_ctx);

            // 4. Transition STA -> uninit -> MTA -> uninit -> STA preserves distinct tokens.
            CoUninitialize();
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            let mut mta_tok2: usize = 0;
            assert_eq!(CoGetContextToken(&mut mta_tok2), S_OK);
            assert_eq!(mta_tok2, mta_tok);

            CoUninitialize();
            assert_eq!(
                CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut sta_tok2: usize = 0;
            assert_eq!(CoGetContextToken(&mut sta_tok2), S_OK);
            assert_eq!(sta_tok2, sta_tok);
            assert_ne!(sta_tok2, mta_tok);

            CoUninitialize();
        })
        .join()
        .expect("apartment transition thread panicked");
    }

    #[test]
    fn hstring_buffer_validation_rejects_double_promote_and_regular_hstring() {
        unsafe {
            // 1. Preallocate + promote once succeeds; promoting a second time or deleting
            // the already-promoted buffer handle must return E_INVALIDARG.
            let mut mut_buf: *mut u16 = std::ptr::null_mut();
            let mut buf_handle: usize = 0;
            assert_eq!(
                WindowsPreallocateStringBuffer(3, &mut mut_buf, &mut buf_handle),
                S_OK
            );
            std::ptr::write_unaligned(mut_buf.add(0), b'A' as u16);
            std::ptr::write_unaligned(mut_buf.add(1), b'B' as u16);
            std::ptr::write_unaligned(mut_buf.add(2), b'C' as u16);

            let mut promoted: usize = 0;
            assert_eq!(WindowsPromoteStringBuffer(buf_handle, &mut promoted), S_OK);
            assert_eq!(hstring_to_rust(promoted), "ABC");

            let mut promoted_twice: usize = 0xDEAD;
            assert_eq!(
                WindowsPromoteStringBuffer(buf_handle, &mut promoted_twice),
                E_INVALIDARG
            );
            assert_eq!(promoted_twice, 0);
            assert_eq!(WindowsDeleteStringBuffer(buf_handle), E_INVALIDARG);
            // Promoted HSTRING must remain valid and intact after rejected calls.
            assert_eq!(hstring_to_rust(promoted), "ABC");
            assert_eq!(WindowsDeleteString(promoted), S_OK);

            // 2. Regular HSTRING raw buffer must be rejected by both promote and delete-buffer.
            let regular = rust_to_hstring("Regular").unwrap();
            let raw_buf = WindowsGetStringRawBuffer(regular, std::ptr::null_mut()) as usize;
            let mut bad_promoted: usize = 0xBEEF;
            assert_eq!(
                WindowsPromoteStringBuffer(raw_buf, &mut bad_promoted),
                E_INVALIDARG
            );
            assert_eq!(bad_promoted, 0);
            assert_eq!(WindowsDeleteStringBuffer(raw_buf), E_INVALIDARG);
            assert_eq!(hstring_to_rust(regular), "Regular");
            assert_eq!(WindowsDeleteString(regular), S_OK);

            // 3. Buffer lacking HSTRING_MAGIC must be rejected by both promote and delete-buffer.
            #[repr(C, align(8))]
            struct FakeBuf([u8; HSTRING_BUF_OFFSET + 8]);
            let fake = FakeBuf([0u8; HSTRING_BUF_OFFSET + 8]);
            let fake_handle = fake.0.as_ptr().add(HSTRING_BUF_OFFSET) as usize;
            let mut fake_out: usize = 0x1234;
            assert_eq!(
                WindowsPromoteStringBuffer(fake_handle, &mut fake_out),
                E_INVALIDARG
            );
            assert_eq!(fake_out, 0);
            assert_eq!(WindowsDeleteStringBuffer(fake_handle), E_INVALIDARG);
        }
    }
}
