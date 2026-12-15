// Ported from Wine 11.23 dlls/propsys/ (LGPL-2.1-or-later)
// Updated against Wine 12.0-rc2, dlls/propsys/{propsys.spec,propsys_main.c,
// propvar.c,propstore.c,propsys_store.idl,tests/propsys.c} and include/{rpcproxy.h,propsys.idl}.
// propstore.c copyright 2012 Vincent Povirk for CodeWeavers.
// Tests copyright 2006 Paul Vriens, 2010 Andrew Nguyen, 2012 Vincent Povirk.
// Copyright 1997, 2002 Alexandre Julliard, 2008 James Hawkins for CodeWeavers,
// 2001 Ove Kaaven, 2009 Maarten Lankhorst, 2026 Alistair Leslie-Hughes.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! propsys.dll: Windows Property System (`PSStringFromPropertyKey`,
//! `PSPropertyKeyFromString`, `PSCreateMemoryPropertyStore` / `IPropertyStore` /
//! `IPropertyStoreCache` / `INamedPropertyStore`, `IPropertyDescription`,
//! `IPropertySystem`, `PropVariantTo*`, `InitPropVariantFrom*`,
//! `PropVariantCompare`/`PropVariantCompareEx`, `PropVariantChangeType`,
//! and `PSCoerceToCanonicalValue`).

use crate::com::{
    com_add_ref, com_call_qi, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::ole32::{
    CoTaskMemAlloc, CoTaskMemFree, PropVariantClear, PropVariantCopy, StringFromGUID2,
};
use crate::misc::oleaut32::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetDim,
    SafeArrayUnaccessData, SysAllocString, SysAllocStringLen, SysStringLen, VariantInit,
};
use crate::strings;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod schema;
use schema::Description as SystemPropDesc;

mod proxy;
pub use proxy::GetProxyDllInfo;
// @exports GetProxyDllInfo

mod canonical;
mod coercion;
mod conversion;
mod collections;
pub use collections::*;
// @exports InitPropVariantFromBooleanVector InitPropVariantFromDoubleVector InitPropVariantFromFileTimeVector
// @exports InitPropVariantFromInt16Vector InitPropVariantFromInt32Vector InitPropVariantFromInt64Vector
// @exports InitPropVariantFromPropVariantVectorElem InitPropVariantFromStringAsVector
// @exports InitPropVariantFromUInt16Vector InitPropVariantFromUInt32Vector InitPropVariantFromUInt64Vector
// @exports InitPropVariantVectorFromPropVariant InitVariantFromBooleanArray InitVariantFromDoubleArray
// @exports InitVariantFromFileTimeArray InitVariantFromInt16Array InitVariantFromInt32Array
// @exports InitVariantFromInt64Array InitVariantFromStringArray InitVariantFromUInt16Array
// @exports InitVariantFromUInt32Array InitVariantFromUInt64Array InitVariantFromVariantArrayElem
// @exports PropVariantGetBooleanElem PropVariantGetDoubleElem PropVariantGetElementCount
// @exports PropVariantGetFileTimeElem PropVariantGetInt16Elem PropVariantGetInt32Elem PropVariantGetInt64Elem
// @exports PropVariantGetStringElem PropVariantGetUInt16Elem PropVariantGetUInt32Elem
// @exports PropVariantGetUInt64Elem PropVariantToBooleanVector PropVariantToBooleanVectorAlloc
// @exports PropVariantToDoubleVector PropVariantToDoubleVectorAlloc PropVariantToFileTimeVector
// @exports PropVariantToFileTimeVectorAlloc PropVariantToInt16Vector PropVariantToInt16VectorAlloc
// @exports PropVariantToInt32Vector PropVariantToInt32VectorAlloc PropVariantToInt64Vector
// @exports PropVariantToInt64VectorAlloc PropVariantToStringVector PropVariantToStringVectorAlloc
// @exports PropVariantToUInt16Vector PropVariantToUInt16VectorAlloc PropVariantToUInt32Vector
// @exports PropVariantToUInt32VectorAlloc PropVariantToUInt64Vector PropVariantToUInt64VectorAlloc
// @exports VariantGetBooleanElem VariantGetDoubleElem VariantGetElementCount VariantGetInt16Elem
// @exports VariantGetInt32Elem VariantGetInt64Elem VariantGetStringElem VariantGetUInt16Elem
// @exports VariantGetUInt32Elem VariantGetUInt64Elem VariantToBooleanArray VariantToBooleanArrayAlloc
// @exports VariantToBuffer VariantToDoubleArray VariantToDoubleArrayAlloc VariantToInt16Array
// @exports VariantToInt16ArrayAlloc VariantToInt32Array VariantToInt32ArrayAlloc VariantToInt64Array
// @exports VariantToInt64ArrayAlloc VariantToStringArray VariantToStringArrayAlloc VariantToUInt16Array
// @exports VariantToUInt16ArrayAlloc VariantToUInt32Array VariantToUInt32ArrayAlloc VariantToUInt64Array
// @exports VariantToUInt64ArrayAlloc

mod retail;
mod props163;
mod ord315;
mod storage;
pub use storage::*;
// @exports PSGetNamedPropertyFromPropertyStorage PSGetPropertyFromPropertyStorage

mod serialization;

// Shared by Ole32's caller-allocated conversion API and the propsys
// task-allocator API. The caller owns a valid Win64 PROPVARIANT.
pub(in crate::misc) unsafe fn encode_property(value: *const u8) -> Result<Vec<u8>, HRESULT> {
    if value.is_null() { return Err(E_POINTER); }
    let mut packet = serialization::Packet::default();
    packet.property(value)?;
    Ok(packet.0)
}

pub use serialization::*;
// @exports StgSerializePropVariant StgDeserializePropVariant

mod changes;
pub use changes::*;
// @exports PSCreateSimplePropertyChange PSCreatePropertyChangeArray

mod multiplex;
pub use multiplex::*;
// @exports PSCreateMultiplexPropertyStore PSCreateDelayedMultiplexPropertyStore

mod handlers;
pub use handlers::*;
// @exports PSGetItemPropertyHandler PSGetItemPropertyHandlerWithCreateObject PSLookupPropertyHandlerCLSID

mod adapter;
pub use adapter::PSCreateAdapterFromPropertyStore;
// @exports PSCreateAdapterFromPropertyStore

mod structured;
pub use structured::PSCreatePropertyStoreFromPropertySetStorage;
// @exports PSCreatePropertyStoreFromPropertySetStorage

mod properties;
pub use properties::*;
// @exports PSGetPropertyDescriptionListFromString PSEnumeratePropertyDescriptions
// @exports PSGetPropertyValue PSSetPropertyValue PSFormatPropertyValue PSFormatForDisplay PSFormatForDisplayAlloc

mod scalars;
pub use scalars::*;
// @exports InitPropVariantFromStrRet InitVariantFromStrRet PropVariantToStrRet VariantToStrRet
// @exports VariantToDosDateTime VariantToFileTime
// @exports ClearPropVariantArray ClearVariantArray InitPropVariantFromResource InitVariantFromResource
// @exports VariantToBoolean VariantToDouble VariantToInt16 VariantToUInt16 VariantToInt32 VariantToUInt32
// @exports VariantToInt64 VariantToUInt64 VariantToStringAlloc
// @exports VariantToInt16WithDefault VariantToUInt16WithDefault VariantToInt32WithDefault
// @exports VariantToUInt32WithDefault VariantToInt64WithDefault VariantToUInt64WithDefault VariantToBooleanWithDefault

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#400", ptr: crate::Ptr(props163::PropsysOrdinal400 as *const ()) },
    crate::Export { name: "#402", ptr: crate::Ptr(retail::InitPropVariantFromDateVector as *const ()) },
    crate::Export { name: "#403", ptr: crate::Ptr(retail::PropsysOrdinal403 as *const ()) },
    crate::Export { name: "#404", ptr: crate::Ptr(retail::PropVariantToSystemTime as *const ()) },
    crate::Export { name: "#405", ptr: crate::Ptr(retail::PropsysOrdinal405 as *const ()) },
    crate::Export { name: "#406", ptr: crate::Ptr(retail::PropsysOrdinal406 as *const ()) },
    crate::Export { name: "#407", ptr: crate::Ptr(retail::PropsysOrdinal407 as *const ()) },
    crate::Export { name: "#408", ptr: crate::Ptr(retail::PropsysOrdinal408 as *const ()) },
    crate::Export { name: "#411", ptr: crate::Ptr(retail::PropsysOrdinal411 as *const ()) },
    crate::Export { name: "#412", ptr: crate::Ptr(retail::PropsysOrdinal412 as *const ()) },
    crate::Export { name: "#413", ptr: crate::Ptr(retail::PropsysOrdinal413 as *const ()) },
    crate::Export { name: "#414", ptr: crate::Ptr(retail::PropsysOrdinal414 as *const ()) },
    crate::Export { name: "#415", ptr: crate::Ptr(props163::PropsysOrdinal415 as *const ()) },
    crate::Export { name: "#416", ptr: crate::Ptr(props163::PropsysOrdinal416 as *const ()) },
    crate::Export { name: "#417", ptr: crate::Ptr(ord315::PropsysOrdinal417 as *const ()) },
    crate::Export { name: "#418", ptr: crate::Ptr(retail::PropsysOrdinal418 as *const ()) },
    crate::Export { name: "#420", ptr: crate::Ptr(retail::PropsysOrdinal420 as *const ()) },
    crate::Export { name: "#421", ptr: crate::Ptr(retail::PropsysOrdinal421 as *const ()) },
    crate::Export { name: "#422", ptr: crate::Ptr(retail::PropsysOrdinal422 as *const ()) },
    crate::Export {
        name: "InitPropVariantFromDouble",
        ptr: crate::Ptr(crate::bridge_entry!(init_prop_variant_from_double_impl)),
    },
    crate::Export {
        name: "VariantToDoubleWithDefault",
        ptr: crate::Ptr(crate::bridge_entry!(variant_to_double_with_default_impl)),
    },
    crate::Export {
        name: "PropVariantToDoubleWithDefault",
        ptr: crate::Ptr(crate::bridge_entry!(prop_variant_to_double_with_default_impl)),
    },
    // Windows propsys.dll exports these documented propsys.h functions both by
    // name and on anonymous ordinals 409 and 410 (Wine 12.0-rc2 propsys.spec).
    crate::Export {
        name: "#409",
        ptr: crate::Ptr(PSGetNamedPropertyFromPropertyStorage as *const ()),
    },
    crate::Export {
        name: "#410",
        ptr: crate::Ptr(PSGetPropertyFromPropertyStorage as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (3, "GetProxyDllInfo"),
    (400, "#400"),
    (402, "#402"),
    (403, "#403"),
    (404, "#404"),
    (405, "#405"),
    (406, "#406"),
    (407, "#407"),
    (408, "#408"),
    (409, "#409"),
    (410, "#410"),
    (411, "#411"),
    (412, "#412"),
    (413, "#413"),
    (414, "#414"),
    (415, "#415"),
    (416, "#416"),
    (417, "#417"),
    (418, "#418"),
    (420, "#420"),
    (421, "#421"),
    (422, "#422"),
];

// ---------------------------------------------------------------------------
// Constants, IIDs, CLSIDs, and VARTYPE definitions
// ---------------------------------------------------------------------------

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as i32;
const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008u32 as i32;
const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802Bu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const GUIDSTRING_MAX: usize = 39; // "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}\0"
const GUID_STR_LEN: usize = 38;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_VOID: u16 = 24;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_RECORD: u16 = 36;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_RESERVED: u16 = 0x8000;
const VT_TYPEMASK: u16 = 0x0FFF;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

// PROPVAR_COMPARE_FLAGS
const PVCF_TREATEMPTYASGREATERTHAN: i32 = 0x0000_0001;
const PVCF_USESTRCMPI: i32 = 0x0000_0008;
const PVCF_USESTRCMPIC: i32 = 0x0000_0010;

// PROPDESC_TYPE_FLAGS
const PDTF_MULTIPLEVALUES: u32 = 0x0001;
const PDTF_ISINNATE: u32 = 0x0002;
const PDTF_ISSYSTEMPROPERTY: u32 = 0x8000_0000;

// PSC_STATE
const PSC_NORMAL: u32 = 0;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;

pub(crate) const CLSID_InMemoryPropertyStore: Guid =
    guid("9a02e012-6303-4e1e-b9a1-630f802592c5");
pub(crate) const CLSID_PropertySystem: Guid = guid("b8967f85-58ae-4f46-9fb2-5d7904798f4b");

const IID_IPropertyStore: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const IID_IPropertyStoreCache: Guid = guid("3017056d-9a91-4e90-937d-746c72abbf4f");
const IID_INamedPropertyStore: Guid = guid("71604b0f-97b0-4764-8577-2f13e98a1422");
const IID_IPropertyStoreCapabilities: Guid = guid("c8e2d566-186e-4d49-bf41-6909ead56acc");
const IID_IPropertyDescription: Guid = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");
const IID_IPropertySystem: Guid = guid("ca724e8a-c3e6-442b-88a4-6fb0db8035a3");
const FMTID_NAMED_PROPERTIES: Guid = guid("d5cdd505-2e9c-101b-9397-08002b2cf9ae");

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

#[inline]
unsafe fn read_pkey(p: *const u8) -> Option<PropertyKey> {
    if p.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(p as *const PropertyKey))
    }
}

#[inline]
unsafe fn write_pkey(p: *mut u8, pk: PropertyKey) {
    if !p.is_null() {
        std::ptr::write_unaligned(p as *mut PropertyKey, pk);
    }
}

#[inline]
unsafe fn pv_init(pv: *mut u8) {
    if !pv.is_null() {
        std::ptr::write_bytes(pv, 0, 24);
    }
}

#[inline]
unsafe fn pv_vt(pv: *const u8) -> u16 {
    std::ptr::read_unaligned(pv as *const u16)
}

#[inline]
unsafe fn pv_set_vt(pv: *mut u8, vt: u16) {
    std::ptr::write_unaligned(pv as *mut u16, vt);
}

#[inline]
unsafe fn alloc_cotask_wide(s: &str) -> *mut u16 {
    let w = strings::to_wide_z(s);
    let mem = CoTaskMemAlloc(w.len() * 2) as *mut u16;
    if !mem.is_null() {
        std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, mem as *mut u8, w.len() * 2);
    }
    mem
}

#[inline]
unsafe fn alloc_cotask_wide_units(units: &[u16]) -> *mut u16 {
    let mem = CoTaskMemAlloc((units.len() + 1) * 2) as *mut u16;
    if !mem.is_null() {
        if !units.is_empty() {
            std::ptr::copy_nonoverlapping(
                units.as_ptr() as *const u8,
                mem as *mut u8,
                units.len() * 2,
            );
        }
        std::ptr::write_unaligned(mem.add(units.len()), 0u16);
    }
    mem
}

// ---------------------------------------------------------------------------
// System property keys checked against Wine 12.0-rc2 include/propkey.h.
// Copyright 2010 Maarten Lankhorst for CodeWeavers. Types and search
// metadata come from the corresponding Microsoft property descriptions.
// ---------------------------------------------------------------------------

struct BuiltinProperty {
    canonical_name: &'static str,
    fmtid: Guid,
    pid: u32,
    vt: u16,
}

const FMTID_STORAGE: Guid = guid("b725f130-47ef-101a-a5f1-02608c9eebac");
const FMTID_DEVICE_PROP: Guid = guid("a45c254e-df1c-4efd-8020-67d146a850e0");
const FMTID_DEV_CONTAINER: Guid = guid("8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c");
const FMTID_DEV_INSTANCE: Guid = guid("78c34fc8-104a-4aca-9ea4-524d52996e57");
const FMTID_DEV_IFACE: Guid = guid("026e516e-b814-414b-83cd-856d6fef4822");
const FMTID_DEV_STATUS: Guid = guid("540b947e-8b40-45bc-a8a2-6a0b894cbda2");
const FMTID_DEV_OBJECT: Guid = guid("13673f42-a3d6-49f6-b4da-ae46e0c5237c");
const FMTID_DEV_PROBLEM: Guid = guid("4340a6c5-93fa-4706-972c-7b648008a5a7");
const FMTID_DEV_EXTRA: Guid = guid("51236583-0c4a-4fe8-b81f-166aec13f510");
const FMTID_BT_IFACE: Guid = guid("2bd67d8b-8beb-48d5-87e0-6cda3428040a");
const FMTID_AEP_ID: Guid = guid("3b2ce006-5e61-4fde-bab8-9b8aac9b26df");
const FMTID_AEP: Guid = guid("a35996ab-11cf-4935-8b61-a6761081ecdf");
const FMTID_AEP_BLE: Guid = guid("995ef0b0-7eb3-4a8b-b9ce-068bb3f4af69");
const FMTID_AEP_CONTAINER: Guid = guid("0bba1ede-7566-4f47-90ec-25fc567ced2a");
const FMTID_AEP_SERVICE: Guid = guid("c9c141a9-1b4c-4f17-a9d1-f298538cadb8");
const FMTID_DEV_MODEL: Guid = guid("656a3bb3-ecc0-43fd-8477-4ae0404a96cd");
const FMTID_SUMMARY_INFO: Guid = guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9");
const FMTID_FILE_NAME: Guid = guid("41cf5ae0-f75a-4806-bd87-59c7d9248eb9");
const FMTID_FILE_EXT: Guid = guid("e4f10a3c-49e6-405d-8288-a23bd4eeaa6c");
const FMTID_ITEM_PATH: Guid = guid("e3e0584c-b788-4a5a-bb20-7f5a44c9acdd");
// Microsoft WinSDK propkey.h and the System.Audio.* schema specify
// 8B70 for both SampleRate and SampleSize. Wine 12.0-rc2's header has
// 8B80 for those two IDs, which would miss Windows-created properties.
const FMTID_AUDIO: Guid = guid("64440490-4c8b-11d1-8b70-080036b11a03");
const FMTID_VIDEO: Guid = guid("64440491-4c8b-11d1-8b70-080036b11a03");
const FMTID_IMAGE: Guid = guid("6444048f-4c8b-11d1-8b70-080036b11a03");
const FMTID_VOLUME: Guid = guid("9b174b35-40ff-11d2-a27e-00c04fc30871");
// AppUserModel and PropList identities from WinSDK propkey.h and
// Wine 12.0-rc2 include/propkey.h. The NonPersonal and XPDetailsPanel
// entries use separate format IDs despite sharing the PropList prefix.
const FMTID_APP_USER_MODEL: Guid = guid("9f4c2855-9f79-4b39-a8d0-e1d42de1d5f3");
const FMTID_PROP_LIST: Guid = guid("c9944a21-a406-48fe-8225-aec7e24c211b");
const FMTID_NON_PERSONAL: Guid = guid("49d1091f-082e-493f-b23f-d2308aa9668c");
const FMTID_XP_PANEL: Guid = guid("f2275480-f782-4291-bd94-f13693513aec");
const FMTID_PRIORITY: Guid = guid("9c1fcf74-2d97-41ba-b4ae-cb2e3661a6e4");
const FMTID_MEDIA_SUMMARY: Guid = guid("64440492-4c8b-11d1-8b70-080036b11a03");
const FMTID_VERSION: Guid = guid("0cef7d53-fa64-11d1-a203-0000f81fedee");
const FMTID_DOCUMENT_SUMMARY: Guid = guid("d5cdd502-2e9c-101b-9397-08002b2cf9ae");
const FMTID_PARSING_NAME: Guid = guid("28636aa6-953d-11d2-b5d6-00c04fd918d0");

const SYSTEM_PROPERTIES: &[BuiltinProperty] = &[
    BuiltinProperty { canonical_name: "System.Devices.ContainerId", fmtid: FMTID_DEV_CONTAINER, pid: 2, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.Devices.InterfaceClassGuid", fmtid: FMTID_DEV_IFACE, pid: 4, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.Devices.DeviceInstanceId", fmtid: FMTID_DEV_INSTANCE, pid: 256, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.InterfaceEnabled", fmtid: FMTID_DEV_IFACE, pid: 3, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.ClassGuid", fmtid: FMTID_DEVICE_PROP, pid: 10, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.Devices.CompatibleIds", fmtid: FMTID_DEVICE_PROP, pid: 4, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.DeviceCapabilities", fmtid: FMTID_DEVICE_PROP, pid: 17, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Devices.DeviceHasProblem", fmtid: FMTID_DEV_STATUS, pid: 6, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.DeviceManufacturer", fmtid: FMTID_DEVICE_PROP, pid: 13, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.HardwareIds", fmtid: FMTID_DEVICE_PROP, pid: 3, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Parent", fmtid: FMTID_DEV_PROBLEM, pid: 8, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.FriendlyName", fmtid: FMTID_DEV_MODEL, pid: 12288, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.DeviceDescription1", fmtid: FMTID_DEV_INSTANCE, pid: 81, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.DeviceDescription2", fmtid: FMTID_DEV_INSTANCE, pid: 82, vt: VT_LPWSTR },
    // Keep the pre-existing DEVPKEY_Device_DeviceDesc lookup separate from
    // the similarly named PKEY_Devices_DeviceDescription1 and 2.
    BuiltinProperty { canonical_name: "System.Devices.DeviceDesc", fmtid: FMTID_DEVICE_PROP, pid: 2, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.ItemTypeText", fmtid: FMTID_STORAGE, pid: 4, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.ItemNameDisplay", fmtid: FMTID_STORAGE, pid: 10, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Size", fmtid: FMTID_STORAGE, pid: 12, vt: VT_UI8 },
    BuiltinProperty { canonical_name: "System.FileAttributes", fmtid: FMTID_STORAGE, pid: 13, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.DateModified", fmtid: FMTID_STORAGE, pid: 14, vt: VT_FILETIME },
    BuiltinProperty { canonical_name: "System.DateCreated", fmtid: FMTID_STORAGE, pid: 15, vt: VT_FILETIME },
    BuiltinProperty { canonical_name: "System.DateAccessed", fmtid: FMTID_STORAGE, pid: 16, vt: VT_FILETIME },
    BuiltinProperty { canonical_name: "System.FileName", fmtid: FMTID_FILE_NAME, pid: 100, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.FileExtension", fmtid: FMTID_FILE_EXT, pid: 100, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.ItemPathDisplay", fmtid: FMTID_ITEM_PATH, pid: 7, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.ParsingName", fmtid: FMTID_PARSING_NAME, pid: 24, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.RelaunchCommand", fmtid: FMTID_APP_USER_MODEL, pid: 2, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.RelaunchIconResource", fmtid: FMTID_APP_USER_MODEL, pid: 3, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.RelaunchDisplayNameResource", fmtid: FMTID_APP_USER_MODEL, pid: 4, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.ID", fmtid: FMTID_APP_USER_MODEL, pid: 5, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.IsDestListSeparator", fmtid: FMTID_APP_USER_MODEL, pid: 6, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.AppUserModel.ExcludeFromShowInNewInstall", fmtid: FMTID_APP_USER_MODEL, pid: 8, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.AppUserModel.PreventPinning", fmtid: FMTID_APP_USER_MODEL, pid: 9, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.AppUserModel.IsDualMode", fmtid: FMTID_APP_USER_MODEL, pid: 11, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.AppUserModel.StartPinOption", fmtid: FMTID_APP_USER_MODEL, pid: 12, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.AppUserModel.ToastActivatorCLSID", fmtid: FMTID_APP_USER_MODEL, pid: 26, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.AppUserModel.VisualElementsManifestHintPath", fmtid: FMTID_APP_USER_MODEL, pid: 31, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.UninstallCommand", fmtid: FMTID_APP_USER_MODEL, pid: 37, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.AppUserModel.SettingsCommand", fmtid: FMTID_APP_USER_MODEL, pid: 38, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.FullDetails", fmtid: FMTID_PROP_LIST, pid: 2, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.TileInfo", fmtid: FMTID_PROP_LIST, pid: 3, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.InfoTip", fmtid: FMTID_PROP_LIST, pid: 4, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.QuickTip", fmtid: FMTID_PROP_LIST, pid: 5, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.PreviewTitle", fmtid: FMTID_PROP_LIST, pid: 6, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.PreviewDetails", fmtid: FMTID_PROP_LIST, pid: 8, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.ExtendedTileInfo", fmtid: FMTID_PROP_LIST, pid: 9, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.FileOperationPrompt", fmtid: FMTID_PROP_LIST, pid: 10, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.ConflictPrompt", fmtid: FMTID_PROP_LIST, pid: 11, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.ContentViewModeForBrowse", fmtid: FMTID_PROP_LIST, pid: 13, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.ContentViewModeForSearch", fmtid: FMTID_PROP_LIST, pid: 14, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.NonPersonal", fmtid: FMTID_NON_PERSONAL, pid: 100, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.PropList.XPDetailsPanel", fmtid: FMTID_XP_PANEL, pid: 0, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Media.Duration", fmtid: FMTID_AUDIO, pid: 3, vt: VT_UI8 },
    BuiltinProperty { canonical_name: "System.Audio.EncodingBitrate", fmtid: FMTID_AUDIO, pid: 4, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Audio.SampleRate", fmtid: FMTID_AUDIO, pid: 5, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Audio.SampleSize", fmtid: FMTID_AUDIO, pid: 6, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Video.FrameWidth", fmtid: FMTID_VIDEO, pid: 3, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Video.FrameHeight", fmtid: FMTID_VIDEO, pid: 4, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Video.FrameRate", fmtid: FMTID_VIDEO, pid: 6, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Image.HorizontalSize", fmtid: FMTID_IMAGE, pid: 3, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Image.VerticalSize", fmtid: FMTID_IMAGE, pid: 4, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.PercentFull", fmtid: FMTID_VOLUME, pid: 5, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.Priority", fmtid: FMTID_PRIORITY, pid: 5, vt: VT_UI2 },
    BuiltinProperty { canonical_name: "System.FlagStatus", fmtid: FMTID_ITEM_PATH, pid: 12, vt: VT_I4 },
    BuiltinProperty { canonical_name: "System.Importance", fmtid: FMTID_ITEM_PATH, pid: 11, vt: VT_I4 },
    BuiltinProperty { canonical_name: "System.Rating", fmtid: FMTID_MEDIA_SUMMARY, pid: 9, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.FileDescription", fmtid: FMTID_VERSION, pid: 3, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.FileVersion", fmtid: FMTID_VERSION, pid: 4, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.InternalName", fmtid: FMTID_VERSION, pid: 5, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.OriginalFileName", fmtid: FMTID_VERSION, pid: 6, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Software.ProductName", fmtid: FMTID_VERSION, pid: 7, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Trademarks", fmtid: FMTID_VERSION, pid: 9, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Company", fmtid: FMTID_DOCUMENT_SUMMARY, pid: 15, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Copyright", fmtid: FMTID_MEDIA_SUMMARY, pid: 11, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Title", fmtid: FMTID_SUMMARY_INFO, pid: 2, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Author", fmtid: FMTID_SUMMARY_INFO, pid: 4, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Keywords", fmtid: FMTID_SUMMARY_INFO, pid: 5, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Comment", fmtid: FMTID_SUMMARY_INFO, pid: 6, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Category", fmtid: FMTID_DEV_INSTANCE, pid: 91, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.CategoryIds", fmtid: FMTID_DEV_INSTANCE, pid: 90, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.CategoryPlural", fmtid: FMTID_DEV_INSTANCE, pid: 92, vt: VT_VECTOR | VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Connected", fmtid: FMTID_DEV_INSTANCE, pid: 55, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.GlyphIcon", fmtid: FMTID_DEV_EXTRA, pid: 123, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.DevObjectType", fmtid: FMTID_DEV_OBJECT, pid: 2, vt: VT_UI4 },
    BuiltinProperty { canonical_name: "System.DeviceInterface.Bluetooth.DeviceAddress", fmtid: FMTID_BT_IFACE, pid: 1, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Aep.AepId", fmtid: FMTID_AEP_ID, pid: 8, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Aep.ProtocolId", fmtid: FMTID_AEP_ID, pid: 5, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.Devices.Aep.IsPaired", fmtid: FMTID_AEP, pid: 16, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.Aep.IsConnected", fmtid: FMTID_AEP, pid: 7, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.Aep.Bluetooth.Le.AddressType", fmtid: FMTID_AEP_BLE, pid: 4, vt: VT_UI1 },
    BuiltinProperty { canonical_name: "System.Devices.Aep.DeviceAddress", fmtid: FMTID_AEP, pid: 12, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.AepContainer.IsPaired", fmtid: FMTID_AEP_CONTAINER, pid: 4, vt: VT_BOOL },
    BuiltinProperty { canonical_name: "System.Devices.AepService.ProtocolId", fmtid: FMTID_AEP_SERVICE, pid: 5, vt: VT_CLSID },
    BuiltinProperty { canonical_name: "System.Devices.ModelName", fmtid: FMTID_DEV_MODEL, pid: 8194, vt: VT_LPWSTR },
    BuiltinProperty { canonical_name: "System.Devices.Manufacturer", fmtid: FMTID_DEV_MODEL, pid: 8192, vt: VT_LPWSTR },
];

// IShellItem2::GetPropertyDescriptionList uses the registered value
// named by the PropList suffix. XPDetailsPanel is an obsolete WebView
// property and has no supported registration in this shell.
pub(in crate::misc) fn property_list_registration_name(
    fmtid: [u8; 16],
    pid: u32,
) -> Option<&'static str> {
    if fmtid != FMTID_PROP_LIST.to_bytes() && fmtid != FMTID_NON_PERSONAL.to_bytes() {
        return None;
    }
    SYSTEM_PROPERTIES.iter()
        .find(|entry| entry.pid == pid && entry.fmtid.to_bytes() == fmtid)?
        .canonical_name.strip_prefix("System.PropList.")
}

fn find_system_prop_by_name(name: &str) -> Option<SystemPropDesc> {
    SYSTEM_PROPERTIES
        .iter()
        .find(|p| p.canonical_name.eq_ignore_ascii_case(name))
        .map(SystemPropDesc::builtin)
        .or_else(|| schema::find(|p| p.canonical_name.eq_ignore_ascii_case(name)))
}

fn find_system_prop_by_key(pk: PropertyKey) -> Option<SystemPropDesc> {
    SYSTEM_PROPERTIES
        .iter()
        .find(|p| p.fmtid == pk.fmtid && p.pid == pk.pid)
        .map(SystemPropDesc::builtin)
        .or_else(|| schema::find(|p| p.fmtid == pk.fmtid && p.pid == pk.pid))
}

// ---------------------------------------------------------------------------
// PSStringFromPropertyKey & PSPropertyKeyFromString (Wine 12.0-rc2 propsys_main.c)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn PSStringFromPropertyKey(
    pkey: *const u8,
    psz: *mut u16,
    cch: u32,
) -> HRESULT {
    if psz.is_null() {
        return E_POINTER;
    }
    let cap = cch as usize;
    if cap <= GUIDSTRING_MAX + 1 {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    let Some(pk) = read_pkey(pkey) else {
        std::ptr::write_unaligned(psz, 0);
        return E_NOT_SUFFICIENT_BUFFER;
    };
    let g = pk.fmtid;
    let formatted = format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}} {}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7],
        pk.pid
    );
    let wide = strings::to_wide_z(&formatted);
    if cap >= wide.len() {
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, psz as *mut u8, wide.len() * 2);
        S_OK
    } else {
        // The native short-buffer case leaves the staged GUID and space,
        // clears the initial and first PID characters, then writes the PID
        // backwards starting with the penultimate digit.
        std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), psz.cast::<u8>(), GUIDSTRING_MAX * 2);
        psz.write_unaligned(0);
        psz.add(GUIDSTRING_MAX).write_unaligned(0);
        let digits = &wide[GUIDSTRING_MAX..wide.len() - 1];
        for (i, &ch) in digits.iter().rev().skip(1).take(cap - GUIDSTRING_MAX - 1).enumerate() {
            psz.add(GUIDSTRING_MAX + 1 + i).write_unaligned(ch);
        }
        E_NOT_SUFFICIENT_BUFFER
    }
}

fn hex_nibble(ch: u16) -> Option<u8> {
    match ch {
        0x30..=0x39 => Some((ch - 0x30) as u8),
        0x41..=0x46 => Some((ch - 0x41 + 10) as u8),
        0x61..=0x66 => Some((ch - 0x61 + 10) as u8),
        _ => None,
    }
}

// The PROPERTYKEY parser publishes each validated GUID field even on
// failure. Delimiters after Data2, Data3, Data4[1] and Data4[7] belong
// to the validation of the preceding field.
fn parse_guid_fields(units: &[u16], guid: &mut Guid) -> Option<()> {
    let hex = |start: usize, n: usize| {
        units.get(start..start + n)?.iter().try_fold(0u32, |v, &ch| {
            Some((v << 4) | u32::from(hex_nibble(ch)?))
        })
    };
    if *units.first()? != b'{' as u16 {
        return None;
    }
    guid.d1 = hex(1, 8)?;
    if *units.get(9)? != b'-' as u16 || *units.get(14)? != b'-' as u16 {
        return None;
    }
    guid.d2 = hex(10, 4)? as u16;
    if *units.get(19)? != b'-' as u16 {
        return None;
    }
    guid.d3 = hex(15, 4)? as u16;
    guid.d4[0] = hex(20, 2)? as u8;
    if *units.get(24)? != b'-' as u16 {
        return None;
    }
    guid.d4[1] = hex(22, 2)? as u8;
    for i in 2..7 {
        guid.d4[i] = hex(25 + (i - 2) * 2, 2)? as u8;
    }
    if *units.get(37)? != b'}' as u16 {
        return None;
    }
    guid.d4[7] = hex(35, 2)? as u8;
    Some(())
}

fn parse_braced_guid_u16(units: &[u16]) -> Option<Guid> {
    let mut guid = Guid::default();
    parse_guid_fields(units, &mut guid)?;
    Some(guid)
}

pub unsafe extern "win64" fn PSPropertyKeyFromString(
    psz_string: LPCWSTR,
    pkey: *mut u8,
) -> HRESULT {
    if psz_string.is_null() || pkey.is_null() {
        return E_POINTER;
    }
    let units = strings::wide_vec_unaligned(psz_string);
    let mut fmtid = Guid::default();
    let valid = parse_guid_fields(&units, &mut fmtid).is_some();
    write_pkey(pkey, PropertyKey { fmtid, pid: 0 });
    if !valid {
        return E_INVALIDARG;
    }

    let mut pos = GUID_STR_LEN;
    if pos >= units.len() {
        return E_INVALIDARG;
    }

    let mut has_comma = false;
    while pos < units.len() && (units[pos] == b' ' as u16 || units[pos] == b',' as u16) {
        if units[pos] == b',' as u16 {
            if has_comma {
                write_pkey(pkey, PropertyKey { fmtid, pid: 0 });
                return S_OK;
            }
            has_comma = true;
        }
        pos += 1;
    }
    if pos >= units.len() {
        return E_INVALIDARG;
    }

    let mut has_minus = false;
    if has_comma {
        if units[pos] == b'-' as u16 {
            has_minus = true;
            pos += 1;
        }
    } else {
        if units[pos] == b'-' as u16 {
            pos += 1;
        }
        while pos < units.len() && units[pos] == b' ' as u16 {
            pos += 1;
        }
        if pos < units.len() && units[pos] == b'-' as u16 {
            has_minus = true;
            pos += 1;
        }
        while pos < units.len() && units[pos] == b' ' as u16 {
            pos += 1;
        }
    }

    let mut pid: u32 = 0;
    while pos < units.len() && units[pos] >= b'0' as u16 && units[pos] <= b'9' as u16 {
        pid = pid.wrapping_mul(10).wrapping_add((units[pos] - b'0' as u16) as u32);
        pos += 1;
    }
    if has_minus {
        pid = pid.wrapping_neg();
    }

    write_pkey(pkey, PropertyKey { fmtid, pid });
    S_OK
}

// ---------------------------------------------------------------------------
// IPropertyStore / IPropertyStoreCache / INamedPropertyStore (propstore.c)
// ---------------------------------------------------------------------------

/// Immutable owned PROPVARIANT snapshot stored behind an `Arc` so getters can
/// clone the `Arc`, release the store `Mutex`, and run `PropVariantCopy` strictly
/// outside the lock (preventing deadlocks when `AddRef` on a guest `VT_UNKNOWN` /
/// `VT_DISPATCH` / `VT_STREAM` re-enters the property store, while remaining safe
/// against concurrent `SetValue` overwrites).
struct OwnedPropVariant {
    raw: [u8; 24],
}

unsafe impl Send for OwnedPropVariant {}
unsafe impl Sync for OwnedPropVariant {}

impl Drop for OwnedPropVariant {
    fn drop(&mut self) {
        unsafe {
            let _ = PropVariantClear(self.raw.as_mut_ptr());
        }
    }
}

#[derive(Clone)]
struct StoredProp {
    val: Arc<OwnedPropVariant>,
    state: u32,
}

#[derive(Default, Clone)]
struct MemoryPropertyStoreInner {
    readonly: bool,
    dirty_new_values: bool,
    dirty: bool,
    revision: u64,
    entries: Vec<(PropertyKey, StoredProp)>,
    named: Vec<(String, StoredProp)>,
}

impl MemoryPropertyStoreInner {
    // Wine 12 propstore.c enumerates formats in first-seen order, then
    // values in insertion order. Keep each section contiguous so GetAt
    // order also survives IPersistSerializedPropStorage save and reload.
    fn insert(&mut self, key: PropertyKey, value: StoredProp) {
        let pos = self.entries.iter()
            .rposition(|(k, _)| k.fmtid == key.fmtid)
            .map_or(self.entries.len(), |index| index + 1);
        self.entries.insert(pos, (key, value));
    }
}

#[repr(C)]
struct MemoryPropertyStoreObj {
    vtbl_store: *const usize, // IPropertyStore / IPropertyStoreCache (12 slots)
    vtbl_named: *const usize, // INamedPropertyStore (7 slots)
    vtbl_caps: *const usize,  // IPropertyStoreCapabilities (4 slots)
    vtbl_persist: *const usize, // IPersistSerializedPropStorage[2] (8 slots)
    vtbl_stream: *const usize, // IPersistStream (8 slots)
    vtbl_bag: *const usize, // IPropertyBag (5 slots)
    refs: AtomicU32,
    inner: Mutex<MemoryPropertyStoreInner>,
    // Nondelegating IUnknown of the aggregated free-threaded marshaler.
    // IMarshal references count against this outer object.
    marshaler: OnceLock<crate::com::ComPtr>,
}

static PROP_STORE_VTBL: OnceLock<[usize; 12]> = OnceLock::new();
static NAMED_PROP_STORE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PROP_CAPS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn propstore_qi(
    this: *mut MemoryPropertyStoreObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IPropertyStore || iid == IID_IPropertyStoreCache {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == crate::com::IID_IMarshal {
        let inner = &(*this).marshaler;
        if inner.get().is_none() {
            let mut raw = std::ptr::null_mut();
            let hr = crate::misc::ole32::CoCreateFreeThreadedMarshaler(this.cast(), &mut raw);
            if hr < 0 {
                return hr;
            }
            let Some(owned) = crate::com::ComPtr::from_raw(raw) else {
                return E_NOINTERFACE;
            };
            // A concurrent first query can win. Drop the spare inner
            // IUnknown and always query the one retained by the store.
            let _ = inner.set(owned);
        }
        let Some(marshaler) = inner.get() else {
            return E_NOINTERFACE;
        };
        com_call_qi(marshaler.as_ptr(), riid, ppv)
    } else if iid == IID_INamedPropertyStore {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_named) as *mut c_void);
        S_OK
    } else if iid == storage::IID_PERSIST || iid == storage::IID_PERSIST2 {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_persist).cast());
        S_OK
    } else if iid == storage::bag::IID {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_bag).cast());
        S_OK
    } else if iid == crate::com::IID_IPersist || iid == crate::misc::olepro32::IID_IPersistStream {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_stream).cast());
        S_OK
    } else if iid == IID_IPropertyStoreCapabilities {
        propstore_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_caps) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn propstore_add_ref(this: *mut MemoryPropertyStoreObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn propstore_release(this: *mut MemoryPropertyStoreObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn propstore_get_count(
    this: *mut MemoryPropertyStoreObj,
    c_props: *mut u32,
) -> HRESULT {
    if c_props.is_null() {
        return E_POINTER;
    }
    let guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(c_props, guard.entries.len() as u32);
    S_OK
}

unsafe extern "win64" fn propstore_get_at(
    this: *mut MemoryPropertyStoreObj,
    i_prop: u32,
    pkey: *mut u8,
) -> HRESULT {
    if pkey.is_null() {
        return E_POINTER;
    }
    let guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let Some((pk, _)) = guard.entries.get(i_prop as usize) else {
        return E_INVALIDARG;
    };
    write_pkey(pkey, *pk);
    S_OK
}

// Wine 12 PropertyStore_LookupValue rejects the string-keyed SPS1
// section on every numeric property and cache method. Named entries
// remain accessible through INamedPropertyStore.
unsafe fn numeric_store_key(key: *const u8) -> Result<PropertyKey, HRESULT> {
    let pk = read_pkey(key).ok_or(E_POINTER)?;
    if pk.fmtid == FMTID_NAMED_PROPERTIES {
        return Err(E_FAIL);
    }
    Ok(pk)
}

unsafe extern "win64" fn propstore_get_value(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    pv: *mut u8,
) -> HRESULT {
    if pv.is_null() {
        return E_POINTER;
    }
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => return hr,
    };
    let found = {
        let guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .find(|(k, _)| *k == pk)
            .map(|(_, val)| Arc::clone(&val.val))
    };
    if let Some(arc) = found {
        PropVariantCopy(pv, arc.raw.as_ptr())
    } else {
        pv_init(pv);
        S_OK
    }
}

unsafe extern "win64" fn propstore_set_value(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    propvar: *const u8,
) -> HRESULT {
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => return hr,
    };
    if propvar.is_null() {
        return E_POINTER;
    }
    // This implementation is also a cache. Wine 12 test_propertystore
    // observes that a VT_EMPTY replacement keeps the key enumerable
    // after Commit, unlike a file-backed property's deletion.
    let mut copied = [0u8; 24];
    let hr = PropVariantCopy(copied.as_mut_ptr(), propvar);
    if hr < 0 {
        return hr;
    }
    let new_val = Arc::new(OwnedPropVariant { raw: copied });
    let old_val = {
        let mut guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.readonly {
            return STG_E_ACCESSDENIED;
        }
        guard.revision = guard.revision.wrapping_add(1);
        if let Some((_, existing)) = guard.entries.iter_mut().find(|(k, _)| *k == pk) {
            let old = std::mem::replace(&mut existing.val, new_val);
            guard.dirty = true;
            Some(old)
        } else {
            if guard.dirty_new_values {
                guard.dirty = true;
            }
            guard.insert(pk, StoredProp { val: new_val, state: PSC_NORMAL });
            None
        }
    };
    drop(old_val);
    S_OK
}

unsafe extern "win64" fn propstore_commit(this: *mut MemoryPropertyStoreObj) -> HRESULT {
    if (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).readonly {
        return STG_E_ACCESSDENIED;
    }
    // The in-memory store commits changes immediately.
    S_OK
}

unsafe extern "win64" fn propstore_get_state(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    pstate: *mut u32,
) -> HRESULT {
    if pstate.is_null() {
        return E_POINTER;
    }
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => {
            std::ptr::write_unaligned(pstate, PSC_NORMAL);
            return hr;
        }
    };
    let guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, val)) = guard.entries.iter().find(|(k, _)| *k == pk) {
        std::ptr::write_unaligned(pstate, val.state);
        S_OK
    } else {
        std::ptr::write_unaligned(pstate, PSC_NORMAL);
        TYPE_E_ELEMENTNOTFOUND
    }
}

unsafe extern "win64" fn propstore_get_value_and_state(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    pv: *mut u8,
    pstate: *mut u32,
) -> HRESULT {
    if pv.is_null() || pstate.is_null() {
        return E_POINTER;
    }
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => {
            pv_init(pv);
            std::ptr::write_unaligned(pstate, PSC_NORMAL);
            return hr;
        }
    };
    let found = {
        let guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .find(|(k, _)| *k == pk)
            .map(|(_, val)| (Arc::clone(&val.val), val.state))
    };
    if let Some((arc, state)) = found {
        let hr = PropVariantCopy(pv, arc.raw.as_ptr());
        if hr >= 0 {
            std::ptr::write_unaligned(pstate, state);
            return S_OK;
        }
        pv_init(pv);
        std::ptr::write_unaligned(pstate, PSC_NORMAL);
        hr
    } else {
        pv_init(pv);
        std::ptr::write_unaligned(pstate, PSC_NORMAL);
        TYPE_E_ELEMENTNOTFOUND
    }
}

unsafe extern "win64" fn propstore_set_state(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    state: u32,
) -> HRESULT {
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => return hr,
    };
    let mut guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if guard.readonly {
        return STG_E_ACCESSDENIED;
    }
    if let Some((_, val)) = guard.entries.iter_mut().find(|(k, _)| *k == pk) {
        val.state = state;
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

unsafe extern "win64" fn propstore_set_value_and_state(
    this: *mut MemoryPropertyStoreObj,
    key: *const u8,
    propvar: *const u8,
    state: u32,
) -> HRESULT {
    let pk = match numeric_store_key(key) {
        Ok(pk) => pk,
        Err(hr) => return hr,
    };
    let mut copied = [0u8; 24];
    if !propvar.is_null() {
        let hr = PropVariantCopy(copied.as_mut_ptr(), propvar);
        if hr < 0 {
            return hr;
        }
    }
    let new_val = Arc::new(OwnedPropVariant { raw: copied });
    let old_val = {
        let mut guard = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.readonly {
            return STG_E_ACCESSDENIED;
        }
        guard.revision = guard.revision.wrapping_add(1);
        if state == 2 { // PSC_DIRTY
            guard.dirty = true;
        }
        if let Some((_, existing)) = guard.entries.iter_mut().find(|(k, _)| *k == pk) {
            existing.state = state;
            Some(std::mem::replace(&mut existing.val, new_val))
        } else {
            guard.insert(pk, StoredProp { val: new_val, state });
            None
        }
    };
    drop(old_val);
    S_OK
}

unsafe fn store_from_named(p: *mut c_void) -> *mut MemoryPropertyStoreObj {
    let off = std::mem::offset_of!(MemoryPropertyStoreObj, vtbl_named);
    (p as *mut u8).sub(off) as *mut MemoryPropertyStoreObj
}

unsafe fn store_from_caps(p: *mut c_void) -> *mut MemoryPropertyStoreObj {
    let off = std::mem::offset_of!(MemoryPropertyStoreObj, vtbl_caps);
    (p as *mut u8).sub(off) as *mut MemoryPropertyStoreObj
}

unsafe extern "win64" fn named_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    propstore_qi(store_from_named(p), riid, ppv)
}
unsafe extern "win64" fn named_add_ref(p: *mut c_void) -> u32 {
    propstore_add_ref(store_from_named(p))
}
unsafe extern "win64" fn named_release(p: *mut c_void) -> u32 {
    propstore_release(store_from_named(p))
}
// Match property names with the same one-to-one UTF-16 uppercase
// mapping used by CompareStringOrdinal. Retain original spelling in
// the store and when serializing or enumerating the keys.
fn folded_name(name: &str) -> impl Iterator<Item = u16> + '_ {
    name.encode_utf16().map(strings::wupper)
}

unsafe extern "win64" fn named_get_value(
    p: *mut c_void,
    name: LPCWSTR,
    pv: *mut u8,
) -> HRESULT {
    if pv.is_null() || name.is_null() {
        return E_POINTER;
    }
    let key = strings::from_wide(name);
    let obj = store_from_named(p);
    let found = {
        let guard = (*obj).inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .named
            .iter()
            .find(|(k, _)| folded_name(k).eq(folded_name(&key)))
            .map(|(_, val)| Arc::clone(&val.val))
    };
    if let Some(arc) = found {
        PropVariantCopy(pv, arc.raw.as_ptr())
    } else {
        pv_init(pv);
        S_OK
    }
}
unsafe extern "win64" fn named_set_value(
    p: *mut c_void,
    name: LPCWSTR,
    pv: *const u8,
) -> HRESULT {
    if name.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let key = strings::from_wide(name);
    let mut copied = [0u8; 24];
    let hr = PropVariantCopy(copied.as_mut_ptr(), pv);
    if hr < 0 {
        return hr;
    }
    let new_val = Arc::new(OwnedPropVariant { raw: copied });
    let obj = store_from_named(p);
    let old_val = {
        let mut guard = (*obj).inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.readonly {
            return STG_E_ACCESSDENIED;
        }
        guard.revision = guard.revision.wrapping_add(1);
        if let Some((_, existing)) =
            guard.named.iter_mut().find(|(k, _)| folded_name(k).eq(folded_name(&key)))
        {
            let old = std::mem::replace(&mut existing.val, new_val);
            guard.dirty = true;
            Some(old)
        } else {
            if guard.dirty_new_values {
                guard.dirty = true;
            }
            guard.named.push((key, StoredProp { val: new_val, state: PSC_NORMAL }));
            None
        }
    };
    drop(old_val);
    S_OK
}
unsafe extern "win64" fn named_get_count(p: *mut c_void, count: *mut u32) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    let obj = store_from_named(p);
    let guard = (*obj).inner.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(count, guard.named.len() as u32);
    S_OK
}
unsafe extern "win64" fn named_get_at(p: *mut c_void, idx: u32, name: *mut *mut u16) -> HRESULT {
    if name.is_null() {
        return E_POINTER;
    }
    let obj = store_from_named(p);
    let guard = (*obj).inner.lock().unwrap_or_else(|e| e.into_inner());
    let Some((k, _)) = guard.named.get(idx as usize) else {
        std::ptr::write_unaligned(name, std::ptr::null_mut());
        return E_INVALIDARG;
    };
    let w = strings::to_wide_z(k);
    drop(guard);
    let allocated = SysAllocString(w.as_ptr());
    std::ptr::write_unaligned(name, allocated);
    if allocated.is_null() { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "win64" fn caps_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    propstore_qi(store_from_caps(p), riid, ppv)
}
unsafe extern "win64" fn caps_add_ref(p: *mut c_void) -> u32 {
    propstore_add_ref(store_from_caps(p))
}
unsafe extern "win64" fn caps_release(p: *mut c_void) -> u32 {
    propstore_release(store_from_caps(p))
}
unsafe extern "win64" fn caps_is_writable(p: *mut c_void, key: *const u8) -> HRESULT {
    let Some(pk) = read_pkey(key) else {
        return E_POINTER;
    };
    if pk.fmtid == FMTID_NAMED_PROPERTIES {
        return S_FALSE;
    }
    let obj = store_from_caps(p);
    if (*obj).inner.lock().unwrap_or_else(|e| e.into_inner()).readonly {
        S_FALSE
    } else {
        S_OK
    }
}

fn prop_store_vtbl() -> *const usize {
    register_vtable_once(&PROP_STORE_VTBL, || {
        [
            propstore_qi as *const () as usize,
            propstore_add_ref as *const () as usize,
            propstore_release as *const () as usize,
            propstore_get_count as *const () as usize,
            propstore_get_at as *const () as usize,
            propstore_get_value as *const () as usize,
            propstore_set_value as *const () as usize,
            propstore_commit as *const () as usize,
            propstore_get_state as *const () as usize,
            propstore_get_value_and_state as *const () as usize,
            propstore_set_state as *const () as usize,
            propstore_set_value_and_state as *const () as usize,
        ]
    })
}

fn named_prop_store_vtbl() -> *const usize {
    register_vtable_once(&NAMED_PROP_STORE_VTBL, || {
        [
            named_qi as *const () as usize,
            named_add_ref as *const () as usize,
            named_release as *const () as usize,
            named_get_value as *const () as usize,
            named_set_value as *const () as usize,
            named_get_count as *const () as usize,
            named_get_at as *const () as usize,
        ]
    })
}

fn prop_caps_vtbl() -> *const usize {
    register_vtable_once(&PROP_CAPS_VTBL, || {
        [
            caps_qi as *const () as usize,
            caps_add_ref as *const () as usize,
            caps_release as *const () as usize,
            caps_is_writable as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_memory_property_store(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let obj = Box::into_raw(Box::new(MemoryPropertyStoreObj {
        vtbl_store: prop_store_vtbl(),
        vtbl_named: named_prop_store_vtbl(),
        vtbl_caps: prop_caps_vtbl(),
        vtbl_persist: storage::vtable(),
        vtbl_stream: storage::stream::vtable(),
        vtbl_bag: storage::bag::vtable(),
        refs: AtomicU32::new(1),
        inner: Mutex::new(MemoryPropertyStoreInner::default()),
        marshaler: OnceLock::new(),
    }));
    let hr = propstore_qi(obj, riid, ppv);
    propstore_release(obj);
    hr
}

pub unsafe extern "win64" fn PSCreateMemoryPropertyStore(
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_memory_property_store(riid as *const Guid, ppv)
}

pub unsafe extern "win64" fn PSCreatePropertyStoreFromObject(
    obj: *mut c_void,
    access: u32,
    riid: *const u8,
    ret: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ret);
    if obj.is_null() || ret.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let mut ptr = std::ptr::null_mut::<c_void>();
    let hr = com_call_qi(obj, &IID_IPropertyStore, &mut ptr);
    if hr >= 0 {
        let Some(store) = crate::com::ComPtr::from_raw(ptr) else {
            return E_NOINTERFACE;
        };
        // Wine's test_PSCreatePropertyStoreFromObject observes a distinct
        // controlling unknown for IID_IUnknown but the original pointer
        // when querying IPropertyStore directly.
        if read_guid(riid.cast()) == Some(IID_IUnknown) {
            return PSCreateAdapterFromPropertyStore(store.as_ptr(), riid, ret);
        }
        return com_call_qi(store.as_ptr(), riid.cast(), ret);
    }
    if hr != E_NOINTERFACE {
        return hr;
    }
    let hr = com_call_qi(obj, &structured::IID_SETS, &mut ptr);
    if hr < 0 {
        return hr;
    }
    let Some(sets) = crate::com::ComPtr::from_raw(ptr) else {
        return E_NOINTERFACE;
    };
    PSCreatePropertyStoreFromPropertySetStorage(sets.as_ptr(), access, riid, ret)
}

// ---------------------------------------------------------------------------
// IPropertyDescription & IPropertySystem (propsys_main.c)
// ---------------------------------------------------------------------------

struct PropertyDescInner {
    desc: SystemPropDesc,
    view_flags: u32,
    primary: Option<crate::com::ComPtr>,
}

static PROP_DESC_VTBL: OnceLock<[usize; 28]> = OnceLock::new();

unsafe extern "win64" fn propdesc_qi(
    this: *mut ComObj<PropertyDescInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    properties::related::query(this, riid, ppv)
}

unsafe extern "win64" fn propdesc_get_key(
    this: *mut ComObj<PropertyDescInner>,
    pkey: *mut u8,
) -> HRESULT {
    if pkey.is_null() {
        return E_POINTER;
    }
    let d = &ComObj::inner(this).desc;
    write_pkey(pkey, PropertyKey { fmtid: d.fmtid, pid: d.pid });
    S_OK
}

unsafe extern "win64" fn propdesc_get_canonical_name(
    this: *mut ComObj<PropertyDescInner>,
    name: *mut *mut u16,
) -> HRESULT {
    if name.is_null() {
        return E_POINTER;
    }
    let mem = alloc_cotask_wide(&ComObj::inner(this).desc.canonical_name);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(name, mem);
    S_OK
}

unsafe extern "win64" fn propdesc_get_type(
    this: *mut ComObj<PropertyDescInner>,
    vt: *mut u16,
) -> HRESULT {
    if vt.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(vt, ComObj::inner(this).desc.vt);
    S_OK
}

unsafe extern "win64" fn propdesc_get_type_flags(
    this: *mut ComObj<PropertyDescInner>,
    mask: u32,
    flags: *mut u32,
) -> HRESULT {
    if flags.is_null() {
        return E_POINTER;
    }
    let tf = properties::type_flags(&ComObj::inner(this).desc);
    std::ptr::write_unaligned(flags, mask & tf);
    S_OK
}

unsafe extern "win64" fn propdesc_get_view_flags(
    this: *mut ComObj<PropertyDescInner>,
    flags: *mut u32,
) -> HRESULT {
    if flags.is_null() {
        return E_POINTER;
    }
    flags.write_unaligned(ComObj::inner(this).view_flags);
    S_OK
}

unsafe extern "win64" fn propdesc_coerce(
    this: *mut ComObj<PropertyDescInner>,
    propvar: *mut u8,
) -> HRESULT {
    canonical::coerce(Ok(&ComObj::inner(this).desc), propvar)
}

unsafe extern "win64" fn propdesc_format_for_display(
    this: *mut ComObj<PropertyDescInner>,
    propvar: *const u8,
    flags: i32,
    display: *mut *mut u16,
) -> HRESULT {
    let entry = ComObj::inner(this);
    let flags = if entry.view_flags & 0x0200 != 0 { flags & !1 } else { flags };
    properties::format_alloc(Some(&entry.desc), propvar, flags, display)
}

unsafe extern "win64" fn propdesc_is_canonical(
    this: *mut ComObj<PropertyDescInner>,
    propvar: *const u8,
) -> HRESULT {
    canonical::check(&ComObj::inner(this).desc, propvar)
}

fn prop_desc_vtbl() -> *const usize {
    use properties::metadata;
    register_vtable_once(&PROP_DESC_VTBL, || {
        [
            propdesc_qi as *const () as usize,
            com_add_ref::<PropertyDescInner> as *const () as usize,
            com_release::<PropertyDescInner> as *const () as usize,
            propdesc_get_key as *const () as usize,
            propdesc_get_canonical_name as *const () as usize,
            propdesc_get_type as *const () as usize,
            properties::display_name as *const () as usize,
            metadata::edit_invitation as *const () as usize,
            propdesc_get_type_flags as *const () as usize,
            propdesc_get_view_flags as *const () as usize,
            metadata::column_width as *const () as usize,
            properties::display_type as *const () as usize,
            metadata::column_state as *const () as usize,
            metadata::grouping_range as *const () as usize,
            metadata::relative_type as *const () as usize,
            metadata::relative_description as *const () as usize,
            metadata::sort_description as *const () as usize,
            metadata::sort_label as *const () as usize,
            metadata::aggregation as *const () as usize,
            metadata::condition as *const () as usize,
            properties::ranges::enum_types as *const () as usize,
            propdesc_coerce as *const () as usize,
            propdesc_format_for_display as *const () as usize,
            propdesc_is_canonical as *const () as usize,
            // IPropertyDescriptionSearchInfo extends IPropertyDescription.
            metadata::search_info as *const () as usize,
            metadata::column_index as *const () as usize,
            propdesc_get_canonical_name as *const () as usize, // GetProjectionString
            metadata::max_size as *const () as usize,
        ]
    })
}

unsafe fn create_propdesc(
    desc: SystemPropDesc,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let flags = desc.view_flags();
    create_propdesc_with_flags(desc, flags, riid, ppv)
}

unsafe fn create_propdesc_with_flags(
    desc: SystemPropDesc,
    view_flags: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(prop_desc_vtbl(), PropertyDescInner { desc, view_flags, primary: None });
    let hr = propdesc_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

// IPropertySystem
struct PropertySystemInner;

static PROP_SYS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe extern "win64" fn propsys_qi(
    this: *mut ComObj<PropertySystemInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertySystem])
}

unsafe extern "win64" fn propsys_get_desc(
    _this: *mut ComObj<PropertySystemInner>,
    propkey: *const u8,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PSGetPropertyDescription(propkey, riid as *const u8, ppv)
}

unsafe extern "win64" fn propsys_get_desc_by_name(
    _this: *mut ComObj<PropertySystemInner>,
    name: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PSGetPropertyDescriptionByName(name, riid as *const u8, ppv)
}

unsafe extern "win64" fn propsys_format_display(
    _this: *mut ComObj<PropertySystemInner>,
    key: *const u8,
    propvar: *const u8,
    flags: i32,
    dest: *mut u16,
    dest_len: u32,
) -> HRESULT {
    PSFormatForDisplay(key, propvar, flags, dest, dest_len)
}

unsafe extern "win64" fn propsys_format_display_alloc(
    _this: *mut ComObj<PropertySystemInner>,
    key: *const u8,
    propvar: *const u8,
    flags: i32,
    text: *mut *mut u16,
) -> HRESULT {
    PSFormatForDisplayAlloc(key, propvar, flags, text)
}

unsafe extern "win64" fn propsys_register_schema(
    _this: *mut ComObj<PropertySystemInner>,
    path: LPCWSTR,
) -> HRESULT {
    PSRegisterPropertySchema(path)
}

unsafe extern "win64" fn propsys_unregister_schema(
    _this: *mut ComObj<PropertySystemInner>,
    path: LPCWSTR,
) -> HRESULT {
    PSUnregisterPropertySchema(path)
}

unsafe extern "win64" fn propsys_refresh_schema(_this: *mut ComObj<PropertySystemInner>) -> HRESULT {
    PSRefreshPropertySchema()
}

fn prop_sys_vtbl() -> *const usize {
    register_vtable_once(&PROP_SYS_VTBL, || {
        [
            propsys_qi as *const () as usize,
            com_add_ref::<PropertySystemInner> as *const () as usize,
            com_release::<PropertySystemInner> as *const () as usize,
            propsys_get_desc as *const () as usize,
            propsys_get_desc_by_name as *const () as usize,
            properties::get_list as *const () as usize,
            properties::enumerate as *const () as usize,
            propsys_format_display as *const () as usize,
            propsys_format_display_alloc as *const () as usize,
            propsys_register_schema as *const () as usize,
            propsys_unregister_schema as *const () as usize,
            propsys_refresh_schema as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_property_system(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(prop_sys_vtbl(), PropertySystemInner);
    let hr = propsys_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn PSGetPropertySystem(
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_property_system(riid as *const Guid, ppv)
}

pub unsafe extern "win64" fn PSGetPropertyDescription(
    propkey: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(pk) = read_pkey(propkey) else {
        return E_INVALIDARG;
    };
    let Some(desc) = find_system_prop_by_key(pk) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    create_propdesc(desc, riid as *const Guid, ppv)
}

pub unsafe extern "win64" fn PSGetPropertyDescriptionByName(
    canonical_name: LPCWSTR,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if canonical_name.is_null() {
        return E_INVALIDARG;
    }
    let name = strings::from_wide(canonical_name);
    let Some(desc) = find_system_prop_by_name(&name) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    create_propdesc(desc, riid as *const Guid, ppv)
}

pub unsafe extern "win64" fn PSGetPropertyKeyFromName(
    psz_name: LPCWSTR,
    ppropkey: *mut u8,
) -> HRESULT {
    if psz_name.is_null() || ppropkey.is_null() {
        return E_POINTER;
    }
    let name = strings::from_wide(psz_name);
    let Some(desc) = find_system_prop_by_name(&name) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    write_pkey(ppropkey, PropertyKey { fmtid: desc.fmtid, pid: desc.pid });
    S_OK
}

pub unsafe extern "win64" fn PSGetNameFromPropertyKey(
    propkey: *const u8,
    ppsz_canonical_name: *mut *mut u16,
) -> HRESULT {
    if propkey.is_null() || ppsz_canonical_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_canonical_name);
    let Some(pk) = read_pkey(propkey) else {
        return E_INVALIDARG;
    };
    let Some(desc) = find_system_prop_by_key(pk) else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let mem = alloc_cotask_wide(&desc.canonical_name);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_canonical_name, mem);
    S_OK
}

pub unsafe extern "win64" fn PSRegisterPropertySchema(path: LPCWSTR) -> HRESULT {
    schema::register(path)
}

pub unsafe extern "win64" fn PSUnregisterPropertySchema(path: LPCWSTR) -> HRESULT {
    schema::unregister(path)
}

pub unsafe extern "win64" fn PSRefreshPropertySchema() -> HRESULT {
    schema::refresh()
}

// ---------------------------------------------------------------------------
// PropVariant conversion & initialization helpers (Wine 11.23 propvar.c)
// ---------------------------------------------------------------------------

fn parse_int_str(s: &str) -> Result<(i128, bool), HRESULT> {
    let t = s.trim();
    if t.is_empty() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (false, r)
    } else {
        (false, t)
    };
    let val = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(DISP_E_TYPEMISMATCH);
        }
        u128::from_str_radix(hex, 16).map_err(|_| HRESULT_ARITHMETIC_OVERFLOW)?
    } else {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DISP_E_TYPEMISMATCH);
        }
        rest.parse::<u128>().map_err(|_| HRESULT_ARITHMETIC_OVERFLOW)?
    };
    let signed_val = if neg {
        const I128_MIN_MAG: u128 = 1u128 << 127;
        if val == I128_MIN_MAG {
            i128::MIN
        } else if val > (i128::MAX as u128) {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        } else {
            -(val as i128)
        }
    } else if val > (i128::MAX as u128) {
        return Err(HRESULT_ARITHMETIC_OVERFLOW);
    } else {
        val as i128
    };
    Ok((signed_val, neg))
}

unsafe fn propvar_convert_number(
    pv: *const u8,
    dest_bits: u32,
    dest_signed: bool,
) -> Result<i128, HRESULT> {
    if pv.is_null() {
        return Err(E_INVALIDARG);
    }
    let vt = pv_vt(pv);
    if vt & (VT_VECTOR | VT_ARRAY) != 0 {
        let single = collections::single(pv)?;
        return propvar_convert_number(single.raw.as_ptr(), dest_bits, dest_signed);
    }
    let (val, src_signed): (i128, bool) = match vt {
        VT_I1 => (std::ptr::read_unaligned(pv.add(8) as *const i8) as i128, true),
        VT_UI1 => (std::ptr::read_unaligned(pv.add(8)) as i128, false),
        VT_I2 => (std::ptr::read_unaligned(pv.add(8) as *const i16) as i128, true),
        VT_UI2 => (std::ptr::read_unaligned(pv.add(8) as *const u16) as i128, false),
        VT_I4 => (std::ptr::read_unaligned(pv.add(8) as *const i32) as i128, true),
        VT_UI4 => (std::ptr::read_unaligned(pv.add(8) as *const u32) as i128, false),
        VT_I8 => (std::ptr::read_unaligned(pv.add(8) as *const i64) as i128, true),
        VT_UI8 => (std::ptr::read_unaligned(pv.add(8) as *const u64) as i128, false),
        VT_BOOL => {
            let b = std::ptr::read_unaligned(pv.add(8) as *const i16);
            (if b != 0 { 1 } else { 0 }, true)
        }
        VT_R4 => {
            let f = std::ptr::read_unaligned(pv.add(8) as *const f32);
            if !f.is_finite() {
                return Err(HRESULT_ARITHMETIC_OVERFLOW);
            }
            (f as i128, true)
        }
        VT_R8 => {
            let d = std::ptr::read_unaligned(pv.add(8) as *const f64);
            if !d.is_finite() {
                return Err(HRESULT_ARITHMETIC_OVERFLOW);
            }
            (d as i128, true)
        }
        VT_EMPTY => (0, false),
        VT_LPSTR => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *const u8);
            if p.is_null() {
                return Err(DISP_E_TYPEMISMATCH);
            }
            let s = strings::from_ansi(p);
            parse_int_str(&s)?
        }
        VT_LPWSTR | VT_BSTR => {
            let p = std::ptr::read_unaligned(pv.add(8) as *const *const u16);
            if p.is_null() {
                return Err(DISP_E_TYPEMISMATCH);
            }
            let s = strings::from_wide(p);
            parse_int_str(&s)?
        }
        _ => return Err(E_NOTIMPL),
    };

    if val < 0 && src_signed != dest_signed {
        return Err(HRESULT_ARITHMETIC_OVERFLOW);
    }

    if dest_signed {
        let min_v = -(1i128 << (dest_bits - 1));
        let max_v = (1i128 << (dest_bits - 1)) - 1;
        if val < min_v || val > max_v {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        }
    } else {
        let max_v = if dest_bits == 64 {
            u64::MAX as i128
        } else {
            (1i128 << dest_bits) - 1
        };
        if val < 0 || val > max_v {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        }
    }

    Ok(val)
}

pub unsafe extern "win64" fn PropVariantToInt16(propvar_in: *const u8, ret: *mut i16) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 16, true) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as i16);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToUInt16(propvar_in: *const u8, ret: *mut u16) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 16, false) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as u16);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToInt32(propvar_in: *const u8, ret: *mut i32) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 32, true) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as i32);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToUInt32(propvar_in: *const u8, ret: *mut u32) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 32, false) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as u32);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToInt64(propvar_in: *const u8, ret: *mut i64) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 64, true) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as i64);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToUInt64(propvar_in: *const u8, ret: *mut u64) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    match propvar_convert_number(propvar_in, 64, false) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, v as u64);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(ret, 0);
            hr
        }
    }
}

pub unsafe extern "win64" fn PropVariantToInt16WithDefault(propvar_in: *const u8, def: i16) -> i16 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0i16;
    if PropVariantToInt16(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToUInt16WithDefault(propvar_in: *const u8, def: u16) -> u16 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0u16;
    if PropVariantToUInt16(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToInt32WithDefault(propvar_in: *const u8, def: i32) -> i32 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0i32;
    if PropVariantToInt32(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToUInt32WithDefault(propvar_in: *const u8, def: u32) -> u32 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0u32;
    if PropVariantToUInt32(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToInt64WithDefault(propvar_in: *const u8, def: i64) -> i64 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0i64;
    if PropVariantToInt64(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToUInt64WithDefault(propvar_in: *const u8, def: u64) -> u64 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = 0u64;
    if PropVariantToUInt64(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToBooleanWithDefault(
    propvar_in: *const u8,
    def: BOOL,
) -> BOOL {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return def;
    }
    let mut v = FALSE;
    if PropVariantToBoolean(propvar_in, &mut v) >= 0 { v } else { def }
}

pub unsafe extern "win64" fn PropVariantToDouble(propvar_in: *const u8, ret: *mut f64) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    if propvar_in.is_null() {
        std::ptr::write_unaligned(ret, 0.0);
        return E_INVALIDARG;
    }
    match pv_vt(propvar_in) {
        vt if vt & (VT_VECTOR | VT_ARRAY) != 0 => match collections::single(propvar_in) {
            Ok(single) => PropVariantToDouble(single.raw.as_ptr(), ret),
            Err(hr) => {
                ret.write_unaligned(0.0);
                hr
            }
        },
        VT_R8 => {
            std::ptr::write_unaligned(ret, std::ptr::read_unaligned(propvar_in.add(8) as *const f64));
            S_OK
        }
        VT_R4 => {
            std::ptr::write_unaligned(
                ret,
                std::ptr::read_unaligned(propvar_in.add(8) as *const f32) as f64,
            );
            S_OK
        }
        VT_UI8 => {
            ret.write_unaligned(propvar_in.add(8).cast::<u64>().read_unaligned() as f64);
            S_OK
        }
        VT_LPWSTR | VT_BSTR | VT_LPSTR => coercion::double_from_string(propvar_in, 0, ret),
        _ => match propvar_convert_number(propvar_in, 64, true) {
            Ok(v) => {
                std::ptr::write_unaligned(ret, v as f64);
                S_OK
            }
            Err(hr) => {
                std::ptr::write_unaligned(ret, 0.0);
                hr
            }
        },
    }
}

crate::win64_bridge!(fn variant_to_double_with_default_impl(*const u8, f64) -> f64);

unsafe extern "win64" fn variant_to_double_with_default_impl(var: *const u8, default: f64) -> f64 {
    let mut value = 0.0;
    if var.is_null() || pv_vt(var) == VT_EMPTY || VariantToDouble(var, &mut value) < 0 {
        default
    } else {
        value
    }
}

crate::win64_bridge!(fn prop_variant_to_double_with_default_impl(*const u8, f64) -> f64);

unsafe extern "win64" fn prop_variant_to_double_with_default_impl(
    propvar_in: *const u8,
    dbl_default: f64,
) -> f64 {
    if propvar_in.is_null() || pv_vt(propvar_in) == VT_EMPTY {
        return dbl_default;
    }
    let mut v = 0.0f64;
    if PropVariantToDouble(propvar_in, &mut v) >= 0 {
        v
    } else {
        dbl_default
    }
}

pub unsafe extern "win64" fn PropVariantToBoolean(propvar_in: *const u8, ret: *mut BOOL) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ret, FALSE);
    if propvar_in.is_null() {
        return E_INVALIDARG;
    }
    match pv_vt(propvar_in) {
        vt if vt & (VT_VECTOR | VT_ARRAY) != 0 => {
            return match collections::single(propvar_in) {
                Ok(single) => PropVariantToBoolean(single.raw.as_ptr(), ret),
                Err(hr) => hr,
            };
        }
        VT_BOOL => {
            let b = std::ptr::read_unaligned(propvar_in.add(8) as *const i16);
            std::ptr::write_unaligned(ret, (b == VARIANT_TRUE) as BOOL);
            return S_OK;
        }
        VT_UI8 => {
            ret.write_unaligned(BOOL::from(propvar_in.add(8).cast::<u64>().read_unaligned() != 0));
            return S_OK;
        }
        VT_R4 | VT_R8 => {
            let mut v = 0.0;
            let hr = PropVariantToDouble(propvar_in, &mut v);
            if hr < 0 { return hr; }
            if !v.is_finite() { return HRESULT_ARITHMETIC_OVERFLOW; }
            ret.write_unaligned(BOOL::from(v != 0.0));
            return S_OK;
        }
        VT_LPWSTR | VT_BSTR => {
            let p = std::ptr::read_unaligned(propvar_in.add(8) as *const *const u16);
            if p.is_null() {
                return DISP_E_TYPEMISMATCH;
            }
            let s = strings::from_wide(p);
            if s.eq_ignore_ascii_case("true") || s == "#TRUE#" {
                std::ptr::write_unaligned(ret, TRUE);
                return S_OK;
            }
            if s.eq_ignore_ascii_case("false") || s == "#FALSE#" {
                std::ptr::write_unaligned(ret, FALSE);
                return S_OK;
            }
        }
        VT_LPSTR => {
            let p = std::ptr::read_unaligned(propvar_in.add(8) as *const *const u8);
            if p.is_null() {
                return DISP_E_TYPEMISMATCH;
            }
            let s = strings::from_ansi(p);
            if s.eq_ignore_ascii_case("true") || s == "#TRUE#" {
                std::ptr::write_unaligned(ret, TRUE);
                return S_OK;
            }
            if s.eq_ignore_ascii_case("false") || s == "#FALSE#" {
                std::ptr::write_unaligned(ret, FALSE);
                return S_OK;
            }
        }
        _ => {}
    }
    match propvar_convert_number(propvar_in, 64, true) {
        Ok(v) => {
            std::ptr::write_unaligned(ret, (v != 0) as BOOL);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn PropVariantToStringAlloc(
    propvar_in: *const u8,
    ret: *mut *mut u16,
) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    write_null_out(ret);
    if propvar_in.is_null() {
        return E_INVALIDARG;
    }
    let s: Option<String> = match pv_vt(propvar_in) {
        vt if vt & (VT_VECTOR | VT_ARRAY) != 0 => {
            return collections::format_collection(propvar_in, ret);
        }
        VT_DATE | VT_FILETIME => {
            let mut converted = [0u8; 24];
            let hr = PropVariantChangeType(converted.as_mut_ptr(), propvar_in, 0, VT_LPWSTR);
            if hr >= 0 {
                // Transfer the CoTaskMem string to the caller.
                ret.write_unaligned(converted.as_ptr().add(8).cast::<LPWSTR>().read_unaligned());
            }
            return hr;
        }
        VT_EMPTY | VT_NULL => Some(String::new()),
        VT_LPSTR => {
            let p = std::ptr::read_unaligned(propvar_in.add(8) as *const *const u8);
            if p.is_null() {
                return S_OK;
            }
            let units = match coercion::decode_ansi(p) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
            let mem = alloc_cotask_wide_units(&units[..units.len() - 1]);
            if mem.is_null() { return E_OUTOFMEMORY; }
            ret.write_unaligned(mem);
            return S_OK;
        }
        VT_LPWSTR | VT_BSTR => {
            let p = std::ptr::read_unaligned(propvar_in.add(8) as *const *const u16);
            if p.is_null() {
                return S_OK;
            }
            let units = strings::wide_vec_unaligned(p);
            let mem = alloc_cotask_wide_units(&units);
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(ret, mem);
            return S_OK;
        }
        VT_CLSID => {
            let p = std::ptr::read_unaligned(propvar_in.add(8) as *const *const u8);
            if p.is_null() {
                return S_OK;
            }
            let mem = CoTaskMemAlloc((GUID_STR_LEN + 1) * 2) as *mut u16;
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            StringFromGUID2(p, mem, (GUID_STR_LEN + 1) as i32);
            std::ptr::write_unaligned(ret, mem);
            return S_OK;
        }
        VT_I1 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const i8))),
        VT_I2 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const i16))),
        VT_I4 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const i32))),
        VT_I8 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const i64))),
        VT_UI1 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8)))),
        VT_UI2 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const u16))),
        VT_UI4 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const u32))),
        VT_UI8 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const u64))),
        VT_R4 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const f32))),
        VT_R8 => Some(format!("{}", std::ptr::read_unaligned(propvar_in.add(8) as *const f64))),
        VT_BOOL => {
            let b = std::ptr::read_unaligned(propvar_in.add(8) as *const i16);
            Some(if b != 0 { "-1".to_string() } else { "0".to_string() })
        }
        _ => None,
    };

    let Some(text) = s else {
        return E_FAIL;
    };
    let mem = alloc_cotask_wide(&text);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ret, mem);
    S_OK
}

pub unsafe extern "win64" fn PropVariantToString(
    propvar_in: *const u8,
    ret: *mut u16,
    cch: u32,
) -> HRESULT {
    if ret.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ret, 0);
    if cch == 0 {
        return E_INVALIDARG;
    }
    let mut alloc_str: *mut u16 = std::ptr::null_mut();
    let mut hr = PropVariantToStringAlloc(propvar_in, &mut alloc_str);
    if hr >= 0 {
        if !alloc_str.is_null() {
            let units = strings::wide_vec_unaligned(alloc_str);
            if units.len() >= cch as usize {
                hr = STRSAFE_E_INSUFFICIENT_BUFFER;
            }
            let copy_n = units.len().min(cch as usize - 1);
            for i in 0..copy_n {
                std::ptr::write_unaligned(ret.add(i), units[i]);
            }
            std::ptr::write_unaligned(ret.add(copy_n), 0);
            CoTaskMemFree(alloc_str as *mut c_void);
        }
    }
    hr
}

pub unsafe extern "win64" fn PropVariantToStringWithDefault(
    propvar_in: *const u8,
    psz_default: LPCWSTR,
) -> LPCWSTR {
    static EMPTY: u16 = 0;
    if propvar_in.is_null() {
        return psz_default;
    }
    let vt = pv_vt(propvar_in);
    if vt == VT_BSTR {
        let p = std::ptr::read_unaligned(propvar_in.add(8) as *const LPCWSTR);
        return if p.is_null() { &EMPTY } else { p };
    }
    if vt == VT_LPWSTR {
        let p = std::ptr::read_unaligned(propvar_in.add(8) as *const LPCWSTR);
        if !p.is_null() {
            return p;
        }
    }
    psz_default
}

pub unsafe extern "win64" fn PropVariantToBSTR(
    propvar: *const u8,
    bstr_out: *mut *mut u16,
) -> HRESULT {
    if bstr_out.is_null() {
        return E_POINTER;
    }
    write_null_out(bstr_out);
    let mut wide: *mut u16 = std::ptr::null_mut();
    let hr = PropVariantToStringAlloc(propvar, &mut wide);
    if hr < 0 {
        return hr;
    }
    let bstr = if wide.is_null() {
        SysAllocStringLen(std::ptr::null(), 0)
    } else {
        let b = SysAllocString(wide);
        CoTaskMemFree(wide as *mut c_void);
        b
    };
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(bstr_out, bstr);
    S_OK
}

pub unsafe extern "win64" fn PropVariantToGUID(propvar: *const u8, out_guid: *mut u8) -> HRESULT {
    if propvar.is_null() || out_guid.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(out_guid, 0, 16);
    match pv_vt(propvar) {
        VT_CLSID => {
            let p = std::ptr::read_unaligned(propvar.add(8) as *const *const u8);
            if p.is_null() {
                return E_INVALIDARG;
            }
            std::ptr::copy_nonoverlapping(p, out_guid, 16);
            S_OK
        }
        vt if vt == (VT_ARRAY | VT_UI1) => {
            if VariantGetElementCount(propvar) != 16 {
                return E_INVALIDARG;
            }
            VariantToBuffer(propvar, out_guid.cast(), 16)
        }
        VT_BSTR | VT_LPWSTR => {
            let p = std::ptr::read_unaligned(propvar.add(8) as *const *const u16);
            if p.is_null() || (pv_vt(propvar) == VT_BSTR && SysStringLen(p) as usize != GUID_STR_LEN) {
                return E_INVALIDARG;
            }
            let units = strings::wide_vec_unaligned(p);
            if units.len() != GUID_STR_LEN {
                return E_INVALIDARG;
            }
            let Some(g) = parse_braced_guid_u16(&units) else {
                return E_INVALIDARG;
            };
            std::ptr::write_unaligned(out_guid as *mut Guid, g);
            S_OK
        }
        _ => E_NOTIMPL,
    }
}

pub unsafe extern "win64" fn PropVariantToBuffer(
    propvar_in: *const u8,
    ret: *mut c_void,
    cb: u32,
) -> HRESULT {
    if propvar_in.is_null() || (cb > 0 && ret.is_null()) {
        return E_INVALIDARG;
    }
    match pv_vt(propvar_in) {
        vt if vt == VT_BLOB || vt == (VT_VECTOR | VT_UI1) => {
            let count = propvar_in.add(8).cast::<u32>().read_unaligned();
            let data = propvar_in.add(16).cast::<*const u8>().read_unaligned();
            if cb > count || (cb != 0 && data.is_null()) {
                return E_FAIL;
            }
            if cb != 0 {
                std::ptr::copy(data, ret.cast::<u8>(), cb as usize);
            }
            S_OK
        }
        vt if vt == (VT_ARRAY | VT_UI1) => VariantToBuffer(propvar_in, ret, cb),
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn PropVariantToFileTime(
    propvar: *const u8,
    flags: i32,
    timestamp: *mut FILETIME,
) -> HRESULT {
    if propvar.is_null() || timestamp.is_null() {
        return E_INVALIDARG;
    }
    match pv_vt(propvar) {
        VT_FILETIME => {
            let ft = std::ptr::read_unaligned(propvar.add(8) as *const FILETIME);
            scalars::filetime_out(ft, flags, timestamp)
        }
        VT_DATE => VariantToFileTime(propvar, flags, timestamp),
        _ => E_INVALIDARG,
    }
}

// ---------------------------------------------------------------------------
// InitPropVariantFrom* & InitVariantFrom*
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InitPropVariantFromString(
    psz: LPCWSTR,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    if psz.is_null() {
        return E_INVALIDARG;
    }
    let units = strings::wide_vec_unaligned(psz);
    let mem = alloc_cotask_wide_units(&units);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    pv_set_vt(ppropvar, VT_LPWSTR);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut *mut u16, mem);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromInt16(n_val: i16, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_I2);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut i16, n_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromUInt16(ui_val: u16, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_UI2);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut u16, ui_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromInt32(l_val: i32, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_I4);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut i32, l_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromUInt32(ul_val: u32, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_UI4);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut u32, ul_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromInt64(ll_val: i64, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_I8);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut i64, ll_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromUInt64(ull_val: u64, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_UI8);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut u64, ull_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromBoolean(f_val: BOOL, ppropvar: *mut u8) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_BOOL);
    std::ptr::write_unaligned(
        ppropvar.add(8) as *mut i16,
        if f_val != FALSE { VARIANT_TRUE } else { VARIANT_FALSE },
    );
    S_OK
}

crate::win64_bridge!(fn init_prop_variant_from_double_impl(f64, *mut u8) -> HRESULT);

unsafe extern "win64" fn init_prop_variant_from_double_impl(
    dbl_val: f64,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_R8);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut f64, dbl_val);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromCLSID(
    clsid: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    if clsid.is_null() || ppropvar.is_null() {
        return E_INVALIDARG;
    }
    pv_init(ppropvar);
    let mem = CoTaskMemAlloc(16) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(clsid, mem, 16);
    pv_set_vt(ppropvar, VT_CLSID);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut *mut u8, mem);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromGUID(
    guid_ptr: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    InitPropVariantFromCLSID(guid_ptr, ppropvar)
}

pub unsafe extern "win64" fn InitPropVariantFromGUIDAsString(
    guid_ptr: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() {
        return E_POINTER;
    }
    if guid_ptr.is_null() {
        return E_FAIL;
    }
    pv_init(ppropvar);
    let mem = CoTaskMemAlloc((GUID_STR_LEN + 1) * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    StringFromGUID2(guid_ptr, mem, (GUID_STR_LEN + 1) as i32);
    pv_set_vt(ppropvar, VT_LPWSTR);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut *mut u16, mem);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromGUIDAsBuffer(
    guid_ptr: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    InitPropVariantFromBuffer(guid_ptr as *const c_void, 16, ppropvar)
}

pub unsafe extern "win64" fn InitPropVariantFromBuffer(
    pv: *const c_void,
    cb: u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() || (cb > 0 && pv.is_null()) {
        return E_INVALIDARG;
    }
    pv_init(ppropvar);
    let mem = CoTaskMemAlloc(cb.max(1) as usize) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if cb > 0 {
        std::ptr::copy_nonoverlapping(pv as *const u8, mem, cb as usize);
    }
    pv_set_vt(ppropvar, VT_VECTOR | VT_UI1);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut u32, cb);
    std::ptr::write_unaligned(ppropvar.add(16) as *mut *mut u8, mem);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromStringVector(
    strs: *const LPCWSTR,
    count: u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if ppropvar.is_null() {
        return E_INVALIDARG;
    }
    pv_init(ppropvar);
    if count != 0 && strs.is_null() {
        return E_INVALIDARG;
    }
    let Some(bytes) = count.max(1).checked_mul(std::mem::size_of::<LPWSTR>() as u32) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    let arr = CoTaskMemAlloc(bytes as usize).cast::<LPWSTR>();
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    // Publish each completed pointer by increasing cElems. On failure,
    // PropVariantClear visits only that initialized prefix.
    pv_set_vt(ppropvar, VT_VECTOR | VT_LPWSTR);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut u32, 0);
    std::ptr::write_unaligned(ppropvar.add(16) as *mut *mut *mut u16, arr);

    for i in 0..count as usize {
        let src = std::ptr::read_unaligned(strs.add(i));
        let units = strings::wide_vec_unaligned(src);
        let mem = alloc_cotask_wide_units(&units);
        if mem.is_null() {
            let _ = PropVariantClear(ppropvar);
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(arr.add(i), mem);
        std::ptr::write_unaligned(ppropvar.add(8) as *mut u32, (i + 1) as u32);
    }
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromFileTime(
    pft_in: *const FILETIME,
    ppropvar: *mut u8,
) -> HRESULT {
    if pft_in.is_null() || ppropvar.is_null() {
        return E_INVALIDARG;
    }
    pv_init(ppropvar);
    pv_set_vt(ppropvar, VT_FILETIME);
    let ft = std::ptr::read_unaligned(pft_in);
    std::ptr::write_unaligned(ppropvar.add(8) as *mut FILETIME, ft);
    S_OK
}

pub unsafe extern "win64" fn InitVariantFromGUIDAsString(
    guid_ptr: *const u8,
    pvar: *mut u8,
) -> HRESULT {
    if pvar.is_null() {
        return E_POINTER;
    }
    if guid_ptr.is_null() {
        return E_FAIL;
    }
    VariantInit(pvar);
    let bstr = SysAllocStringLen(std::ptr::null(), GUID_STR_LEN as u32);
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    StringFromGUID2(guid_ptr, bstr, (GUID_STR_LEN + 1) as i32);
    pv_set_vt(pvar, VT_BSTR);
    std::ptr::write_unaligned(pvar.add(8) as *mut *mut u16, bstr);
    S_OK
}

pub unsafe extern "win64" fn InitVariantFromBuffer(
    pv: *const c_void,
    cb: u32,
    pvar: *mut u8,
) -> HRESULT {
    if pvar.is_null() || (cb > 0 && pv.is_null()) {
        return E_INVALIDARG;
    }
    VariantInit(pvar);
    let psa = SafeArrayCreateVector(VT_UI1, 0, cb);
    if psa.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut data: *mut c_void = std::ptr::null_mut();
    let hr = SafeArrayAccessData(psa, &mut data);
    if hr < 0 {
        let _ = SafeArrayDestroy(psa);
        return hr;
    }
    if cb > 0 {
        std::ptr::copy_nonoverlapping(pv as *const u8, data as *mut u8, cb as usize);
    }
    let hr = SafeArrayUnaccessData(psa);
    if hr < 0 {
        let _ = SafeArrayDestroy(psa);
        return hr;
    }
    pv_set_vt(pvar, VT_ARRAY | VT_UI1);
    std::ptr::write_unaligned(pvar.add(8) as *mut *mut u8, psa);
    S_OK
}

pub unsafe extern "win64" fn InitVariantFromFileTime(
    ft: *const FILETIME,
    pvar: *mut u8,
) -> HRESULT {
    if ft.is_null() || pvar.is_null() {
        return E_INVALIDARG;
    }
    VariantInit(pvar);
    let mut st = SYSTEMTIME::default();
    if crate::kernel32::time::FileTimeToSystemTime(ft, &mut st) == FALSE {
        return E_INVALIDARG;
    }
    // Wine 12 dlls/propsys/tests/propsys.c compares this result to the
    // Automation conversion exactly, including its whole-second precision.
    let mut vtime = 0.0;
    if crate::misc::oleaut32::SystemTimeToVariantTime((&raw const st).cast(), &mut vtime) == FALSE {
        return E_INVALIDARG;
    }
    pv_set_vt(pvar, VT_DATE);
    std::ptr::write_unaligned(pvar.add(8) as *mut f64, vtime);
    S_OK
}

// ---------------------------------------------------------------------------
// PropVariantChangeType, PropVariantCompare / Ex, PSCoerceToCanonicalValue
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn PropVariantChangeType(
    ppropvar_dest: *mut u8,
    propvar_src: *const u8,
    flags: i32,
    vt: u16,
) -> HRESULT {
    if ppropvar_dest.is_null() || propvar_src.is_null() || std::ptr::eq(propvar_src, ppropvar_dest) {
        return E_INVALIDARG;
    }
    let src_vt = pv_vt(propvar_src);
    pv_init(ppropvar_dest);
    if flags & !0x1f != 0 {
        return E_INVALIDARG;
    }
    if vt == src_vt {
        return PropVariantCopy(ppropvar_dest, propvar_src);
    }
    if let Some(hr) = coercion::special(ppropvar_dest, propvar_src, flags, vt) {
        return hr;
    }

    match vt {
        VT_EMPTY => S_OK,
        VT_I1 => match propvar_convert_number(propvar_src, 8, true) {
            Ok(v) => {
                pv_set_vt(ppropvar_dest, VT_I1);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut i8, v as i8);
                S_OK
            }
            Err(hr) => hr,
        },
        VT_UI1 => match propvar_convert_number(propvar_src, 8, false) {
            Ok(v) => {
                pv_set_vt(ppropvar_dest, VT_UI1);
                std::ptr::write_unaligned(ppropvar_dest.add(8), v as u8);
                S_OK
            }
            Err(hr) => hr,
        },
        VT_I2 => {
            let mut v = 0i16;
            let hr = PropVariantToInt16(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_I2);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut i16, v);
            }
            hr
        }
        VT_UI2 => {
            let mut v = 0u16;
            let hr = PropVariantToUInt16(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_UI2);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut u16, v);
            }
            hr
        }
        VT_I4 => {
            let mut v = 0i32;
            let hr = PropVariantToInt32(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_I4);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut i32, v);
            }
            hr
        }
        VT_UI4 => {
            let mut v = 0u32;
            let hr = PropVariantToUInt32(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_UI4);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut u32, v);
            }
            hr
        }
        VT_I8 => {
            let mut v = 0i64;
            let hr = PropVariantToInt64(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_I8);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut i64, v);
            }
            hr
        }
        VT_UI8 => {
            let mut v = 0u64;
            let hr = PropVariantToUInt64(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_UI8);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut u64, v);
            }
            hr
        }
        VT_R4 => {
            let mut v = 0.0f64;
            let hr = PropVariantToDouble(propvar_src, &mut v);
            if hr >= 0 {
                if v.is_finite() && v.abs() > f32::MAX as f64 {
                    return HRESULT_ARITHMETIC_OVERFLOW;
                }
                pv_set_vt(ppropvar_dest, VT_R4);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut f32, v as f32);
            }
            hr
        }
        VT_R8 => {
            let mut v = 0.0f64;
            let hr = PropVariantToDouble(propvar_src, &mut v);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_R8);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut f64, v);
            }
            hr
        }
        VT_BOOL => {
            let mut b = FALSE;
            let hr = PropVariantToBoolean(propvar_src, &mut b);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_BOOL);
                std::ptr::write_unaligned(
                    ppropvar_dest.add(8) as *mut i16,
                    if b != FALSE { VARIANT_TRUE } else { VARIANT_FALSE },
                );
            }
            hr
        }
        VT_LPWSTR => {
            let mut s: *mut u16 = std::ptr::null_mut();
            let hr = PropVariantToStringAlloc(propvar_src, &mut s);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_LPWSTR);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut *mut u16, s);
            }
            hr
        }
        VT_BSTR => {
            let mut bstr: *mut u16 = std::ptr::null_mut();
            let hr = PropVariantToBSTR(propvar_src, &mut bstr);
            if hr >= 0 {
                pv_set_vt(ppropvar_dest, VT_BSTR);
                std::ptr::write_unaligned(ppropvar_dest.add(8) as *mut *mut u16, bstr);
            }
            hr
        }
        VT_LPSTR => coercion::narrow(ppropvar_dest, propvar_src),
        VT_CLSID => {
            let mut g = [0u8; 16];
            let hr = PropVariantToGUID(propvar_src, g.as_mut_ptr());
            if hr >= 0 {
                InitPropVariantFromCLSID(g.as_ptr(), ppropvar_dest)
            } else {
                hr
            }
        }
        _ => E_FAIL,
    }
}

pub unsafe extern "win64" fn PSCoerceToCanonicalValue(
    key: *const u8,
    ppropvar: *mut u8,
) -> HRESULT {
    let desc = read_pkey(key)
        .ok_or(E_POINTER)
        .and_then(|pk| find_system_prop_by_key(pk).ok_or(TYPE_E_ELEMENTNOTFOUND));
    canonical::coerce(desc.as_ref().map_err(|hr| *hr), ppropvar)
}

unsafe fn propvar_is_empty_or_null(pv: *const u8) -> bool {
    if pv.is_null() {
        return true;
    }
    let vt = pv_vt(pv);
    if vt == VT_EMPTY || vt == VT_NULL {
        return true;
    }
    if vt == VT_CLSID {
        return std::ptr::read_unaligned(pv.add(8) as *const *const u8).is_null();
    }
    if vt & !VT_TYPEMASK == VT_ARRAY {
        let array = pv.add(8).cast::<*const u8>().read_unaligned();
        if array.is_null() {
            return true;
        }
        // Wine's isemptyornull tests each cElements field. An all-zero
        // SAFEARRAY is empty for PROPVARIANT comparison only.
        let dims = SafeArrayGetDim(array.cast()) as usize;
        return (0..dims).all(|i| array.add(24 + i * 8).cast::<u32>().read_unaligned() == 0);
    }
    if (vt & VT_VECTOR) != 0 {
        return std::ptr::read_unaligned(pv.add(8) as *const u32) == 0;
    }
    false
}

fn ord_to_i32(o: std::cmp::Ordering) -> i32 {
    match o {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn PropVariantCompareEx(
    propvar1: *const u8,
    propvar2: *const u8,
    unit: i32,
    flags: i32,
) -> i32 {
    let empty_gt = (flags & PVCF_TREATEMPTYASGREATERTHAN) != 0;
    if propvar_is_empty_or_null(propvar1) {
        if propvar_is_empty_or_null(propvar2) {
            return 0;
        }
        return if empty_gt { 1 } else { -1 };
    }
    if propvar_is_empty_or_null(propvar2) {
        return if empty_gt { -1 } else { 1 };
    }

    let vt1 = pv_vt(propvar1);
    let vt2 = pv_vt(propvar2);
    let mut converted_buf = [0u8; 24];
    let (pv2, owned) = if vt1 != vt2 {
        if PropVariantChangeType(converted_buf.as_mut_ptr(), propvar2, 0, vt1) < 0 {
            return -1;
        }
        (converted_buf.as_ptr(), true)
    } else {
        (propvar2, false)
    };

    let res = match vt1 {
        VT_I1 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const i8);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const i8);
            ord_to_i32(a.cmp(&b))
        }
        VT_UI1 => {
            let a = std::ptr::read_unaligned(propvar1.add(8));
            let b = std::ptr::read_unaligned(pv2.add(8));
            ord_to_i32(a.cmp(&b))
        }
        VT_I2 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const i16);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const i16);
            ord_to_i32(a.cmp(&b))
        }
        VT_UI2 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const u16);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const u16);
            ord_to_i32(a.cmp(&b))
        }
        VT_I4 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const i32);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const i32);
            ord_to_i32(a.cmp(&b))
        }
        VT_UI4 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const u32);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const u32);
            ord_to_i32(a.cmp(&b))
        }
        VT_I8 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const i64);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const i64);
            ord_to_i32(a.cmp(&b))
        }
        VT_DATE => coercion::compare_dates(propvar1, pv2, unit),
        VT_FILETIME if (1..=6).contains(&unit) => coercion::compare_dates(propvar1, pv2, unit),
        VT_UI8 | VT_FILETIME => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const u64);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const u64);
            ord_to_i32(a.cmp(&b))
        }
        VT_BOOL => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const i16) != 0;
            let b = std::ptr::read_unaligned(pv2.add(8) as *const i16) != 0;
            ord_to_i32(a.cmp(&b))
        }
        VT_R4 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const f32);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const f32);
            if a > b { 1 } else if a < b { -1 } else { 0 }
        }
        VT_R8 => {
            let a = std::ptr::read_unaligned(propvar1.add(8) as *const f64);
            let b = std::ptr::read_unaligned(pv2.add(8) as *const f64);
            if a > b { 1 } else if a < b { -1 } else { 0 }
        }
        VT_BSTR | VT_LPWSTR | VT_LPSTR => coercion::compare_strings(propvar1, pv2, flags),
        VT_CLSID => {
            let p1 = std::ptr::read_unaligned(propvar1.add(8) as *const *const u8);
            let p2 = std::ptr::read_unaligned(pv2.add(8) as *const *const u8);
            let b1 = std::slice::from_raw_parts(p1, 16);
            let b2 = std::slice::from_raw_parts(p2, 16);
            ord_to_i32(b1.cmp(b2))
        }
        vt if vt == (VT_VECTOR | VT_UI1) => {
            let c1 = std::ptr::read_unaligned(propvar1.add(8) as *const u32) as usize;
            let p1 = std::ptr::read_unaligned(propvar1.add(16) as *const *const u8);
            let c2 = std::ptr::read_unaligned(pv2.add(8) as *const u32) as usize;
            let p2 = std::ptr::read_unaligned(pv2.add(16) as *const *const u8);
            let s1 = if c1 > 0 && !p1.is_null() { std::slice::from_raw_parts(p1, c1) } else { &[] };
            let s2 = if c2 > 0 && !p2.is_null() { std::slice::from_raw_parts(p2, c2) } else { &[] };
            ord_to_i32(s1.cmp(s2))
        }
        vt if matches!(vt & !VT_TYPEMASK, VT_VECTOR | VT_ARRAY) => {
            collections::compare(propvar1, pv2, unit, flags)
        }
        _ => -1,
    };

    if owned {
        let _ = PropVariantClear(converted_buf.as_mut_ptr());
    }
    res
}

pub unsafe extern "win64" fn PropVariantCompare(propvar1: *const u8, propvar2: *const u8) -> i32 {
    PropVariantCompareEx(propvar1, propvar2, 0, 0)
}

// ---------------------------------------------------------------------------
// Variant <-> PropVariant helpers
// ---------------------------------------------------------------------------

fn validate_variant_type(vt: u16) -> HRESULT {
    let extra = vt & (VT_VECTOR | VT_ARRAY | VT_BYREF | VT_RESERVED);
    let base = vt & VT_TYPEMASK;
    if (extra & (VT_VECTOR | VT_RESERVED)) == 0
        && (base < VT_VOID || base == VT_RECORD || base == VT_CLSID)
        && !((extra & (VT_BYREF | VT_ARRAY)) != 0 && base <= VT_NULL)
        && base != 15
    {
        S_OK
    } else {
        DISP_E_BADVARTYPE
    }
}

pub unsafe extern "win64" fn PropVariantToVariant(propvar: *const u8, var: *mut u8) -> HRESULT {
    conversion::to_variant(propvar, var, 0)
}

pub unsafe extern "win64" fn VariantToPropVariant(var: *const u8, propvar: *mut u8) -> HRESULT {
    conversion::to_property(var, propvar)
}

pub unsafe extern "win64" fn VariantCompare(var1: *const u8, var2: *const u8) -> i32 {
    coercion::compare_variants(var1, var2)
}

pub unsafe extern "win64" fn VariantToGUID(pvar: *const u8, out_guid: *mut u8) -> HRESULT {
    if pvar.is_null() || out_guid.is_null() {
        return E_INVALIDARG;
    }
    if pv_vt(pvar) == VT_BSTR {
        let bstr = std::ptr::read_unaligned(pvar.add(8) as *const *const u16);
        if bstr.is_null() {
            return E_FAIL;
        }
        let len = SysStringLen(bstr) as usize;
        if len != GUID_STR_LEN {
            return E_FAIL;
        }
        let mut units = Vec::with_capacity(len);
        for i in 0..len {
            units.push(std::ptr::read_unaligned(bstr.add(i)));
        }
        let Some(g) = parse_braced_guid_u16(&units) else {
            return E_FAIL;
        };
        std::ptr::write_unaligned(out_guid as *mut Guid, g);
        S_OK
    } else {
        E_NOTIMPL
    }
}

pub unsafe extern "win64" fn VariantToString(var: *const u8, ret: *mut u16, cch: u32) -> HRESULT {
    if ret.is_null() {
        return E_INVALIDARG;
    }
    ret.write_unaligned(0);
    if cch == 0 {
        return E_INVALIDARG;
    }
    let mut text = std::ptr::null_mut();
    let hr = VariantToStringAlloc(var, &mut text);
    if hr < 0 {
        return hr;
    }
    let len = strings::wcslen(text);
    let hr = if len >= cch as usize {
        STRSAFE_E_INSUFFICIENT_BUFFER
    } else {
        std::ptr::copy_nonoverlapping(text.cast::<u8>(), ret.cast::<u8>(), 2 * (len + 1));
        S_OK
    };
    CoTaskMemFree(text.cast());
    hr
}

pub unsafe extern "win64" fn VariantToStringWithDefault(
    var: *const u8,
    default_value: LPCWSTR,
) -> LPCWSTR {
    static EMPTY: u16 = 0;
    if var.is_null() {
        return default_value;
    }
    let mut p = var;
    if pv_vt(p) == (VT_BYREF | VT_VARIANT) {
        p = std::ptr::read_unaligned(p.add(8) as *const *const u8);
        if p.is_null() {
            return default_value;
        }
    }
    let vt = pv_vt(p);
    if vt == VT_BSTR {
        let b = std::ptr::read_unaligned(p.add(8) as *const LPCWSTR);
        return if b.is_null() { &EMPTY } else { b };
    }
    if vt == (VT_BYREF | VT_BSTR) {
        let pb = std::ptr::read_unaligned(p.add(8) as *const *const LPCWSTR);
        if !pb.is_null() {
            let b = std::ptr::read_unaligned(pb);
            return if b.is_null() { &EMPTY } else { b };
        }
    }
    default_value
}

// ---------------------------------------------------------------------------
// DllGetClassObject / DllCanUnloadNow
// ---------------------------------------------------------------------------

struct PropSysFactoryInner {
    is_store: bool,
}

static PROPSYS_FACTORY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn psf_qi(
    this: *mut ComObj<PropSysFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn psf_create_instance(
    this: *mut ComObj<PropSysFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if ComObj::inner(this).is_store {
        create_memory_property_store(riid, ppv)
    } else {
        create_property_system(riid, ppv)
    }
}

unsafe extern "win64" fn psf_lock_server(
    _this: *mut ComObj<PropSysFactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn propsys_factory_vtbl() -> *const usize {
    register_vtable_once(&PROPSYS_FACTORY_VTBL, || {
        [
            psf_qi as *const () as usize,
            com_add_ref::<PropSysFactoryInner> as *const () as usize,
            com_release::<PropSysFactoryInner> as *const () as usize,
            psf_create_instance as *const () as usize,
            psf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    if clsid == proxy::CLSID {
        return proxy::class_object(rclsid, riid, ppv);
    }
    let is_store = if clsid == CLSID_InMemoryPropertyStore {
        true
    } else if clsid == CLSID_PropertySystem {
        false
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let obj = ComObj::new(propsys_factory_vtbl(), PropSysFactoryInner { is_store });
    let hr = psf_qi(obj, riid as *const Guid, ppv);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SysFreeString;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn property_key_partial_fields_and_staged_pid_match_native_failures() {
        unsafe {
            let text = "{12345678-90AB-CDEF-0123-456789ABCDEF}";
            let expected = guid("12345678-90ab-cdef-0123-456789abcdef").to_bytes();
            let mut storage = [0xccu8; 22];
            let p = storage.as_mut_ptr().add(1);
            for (n, fields) in [(0, 0), (8, 0), (9, 4), (14, 4), (15, 6), (19, 6),
                (20, 8), (22, 9), (24, 9), (25, 10), (33, 14), (37, 15), (38, 16)]
            {
                let input = strings::to_wide_z(&text[..n]);
                assert_eq!(PSPropertyKeyFromString(input.as_ptr(), p), E_INVALIDARG);
                let mut partial = [0u8; 20];
                partial[..fields].copy_from_slice(&expected[..fields]);
                assert_eq!(p.cast::<[u8; 20]>().read_unaligned(), partial, "prefix {n}");
            }
            for (suffix, id) in [(" -1", 1), (" - -2", u32::MAX - 1), (",-1", u32::MAX),
                (", - 2", 0), (",,7", 0), (" 4294967296", 0)]
            {
                let input = strings::to_wide_z(&format!("{text}{suffix}"));
                assert_eq!(PSPropertyKeyFromString(input.as_ptr(), p), S_OK);
                assert_eq!(read_pkey(p).unwrap().pid, id, "{suffix}");
            }
            assert_eq!([storage[0], storage[21]], [0xcc; 2]);
            p.add(16).cast::<u32>().write_unaligned(u32::MAX);
            for cap in 40..=50usize {
                let mut raw = [0xabu8; 103];
                let out = raw.as_mut_ptr().add(1).cast::<u16>();
                let hr = PSStringFromPropertyKey(p, out, cap as u32);
                assert_eq!([raw[0], raw[cap * 2 + 1]], [0xab; 2]);
                if cap == 50 {
                    assert_eq!(hr, S_OK);
                    assert_eq!(strings::from_wide(out), format!("{text} 4294967295"));
                } else {
                    assert_eq!(hr, E_NOT_SUFFICIENT_BUFFER);
                    if cap == 40 {
                        assert!(raw.iter().all(|&b| b == 0xab));
                    } else {
                        assert_eq!(out.read_unaligned(), 0);
                        assert_eq!(strings::from_wide(out.add(1)), format!("{} ", &text[1..]));
                        for (i, ch) in "927694924".encode_utf16().take(cap - 40).enumerate() {
                            assert_eq!(out.add(40 + i).read_unaligned(), ch);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn property_key_string_roundtrip() {
        unsafe {
            let pk = PropertyKey { fmtid: FMTID_STORAGE, pid: 10 };
            let mut buf = [0u16; 64];
            assert_eq!(
                PSStringFromPropertyKey(&pk as *const PropertyKey as *const u8, buf.as_mut_ptr(), 64),
                S_OK
            );
            let s = strings::from_wide(buf.as_ptr());
            assert_eq!(s, "{B725F130-47EF-101A-A5F1-02608C9EEBAC} 10");

            let mut parsed = PropertyKey::default();
            assert_eq!(
                PSPropertyKeyFromString(buf.as_ptr(), &mut parsed as *mut PropertyKey as *mut u8),
                S_OK
            );
            assert_eq!(parsed, pk);

            // Too small buffer fails with E_NOT_SUFFICIENT_BUFFER
            let mut small = [0u16; 20];
            assert_eq!(
                PSStringFromPropertyKey(&pk as *const PropertyKey as *const u8, small.as_mut_ptr(), 20),
                E_NOT_SUFFICIENT_BUFFER
            );
        }
    }

    #[test]
    fn memory_cache_distinguishes_missing_numeric_keys_from_named_sections() {
        unsafe {
            let mut store = std::ptr::null_mut();
            let iid = IID_IPropertyStoreCache.to_bytes();
            assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut store), S_OK);
            let mut caps = std::ptr::null_mut();
            assert_eq!(com_call_qi(store, &IID_IPropertyStoreCapabilities, &mut caps), S_OK);
            assert_eq!(com_call_slot(caps, 3, 0, 0, 0), E_POINTER);
            let mut key = [0u8; 21];
            let k = key.as_mut_ptr().add(1);
            for (fmtid, expected) in [
                (FMTID_STORAGE, TYPE_E_ELEMENTNOTFOUND),
                (FMTID_NAMED_PROPERTIES, E_FAIL),
            ] {
                write_pkey(k, PropertyKey { fmtid, pid: 42 });
                let writable = if fmtid == FMTID_NAMED_PROPERTIES { S_FALSE } else { S_OK };
                assert_eq!(com_call_slot(caps, 3, k as u64, 0, 0), writable);
                let mut value = [0xabu8; 26];
                let mut state = [0xcdu8; 6];
                let v = value.as_mut_ptr().add(1);
                let p = state.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(com_call_slot(store, 8, k as u64, p as u64, 0), expected);
                assert_eq!(p.read_unaligned(), PSC_NORMAL);
                p.write_unaligned(2);
                assert_eq!(com_call_slot(store, 9, k as u64, v as u64, p as u64), expected);
                assert_eq!(p.read_unaligned(), PSC_NORMAL);
                assert_eq!(v.cast::<u16>().read_unaligned(), VT_EMPTY);
                assert_eq!((state[0], state[5]), (0xcd, 0xcd));
                assert_eq!((value[0], value[25]), (0xab, 0xab));
                assert_eq!(com_call_slot(store, 10, k as u64, 2, 0), expected);
                if fmtid == FMTID_NAMED_PROPERTIES {
                    for slot in [5, 6, 11] {
                        assert_eq!(com_call_slot(store, slot, k as u64, v as u64, 0), E_FAIL);
                    }
                }
            }
            com_call_release(caps);
            let mut count = 10u32;
            assert_eq!(com_call_slot(store, 3, (&mut count as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(count, 0);
            com_call_release(store);
        }
    }

    #[test]
    fn memory_property_store_com_vtable() {
        unsafe {
            let mut store: *mut c_void = std::ptr::null_mut();
            let iid = IID_IPropertyStoreCache.to_bytes();
            assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut store), S_OK);
            assert!(!store.is_null());

            let pk = PropertyKey { fmtid: FMTID_STORAGE, pid: 10 };
            let val_w = strings::to_wide_z("Alan");
            let mut pv_in = [0u8; 24];
            assert_eq!(InitPropVariantFromString(val_w.as_ptr(), pv_in.as_mut_ptr()), S_OK);

            // SetValue (slot 6)
            let hr = com_call_slot(
                store,
                6,
                (&pk as *const PropertyKey) as u64,
                pv_in.as_ptr() as u64,
                0,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(PropVariantClear(pv_in.as_mut_ptr()), S_OK);

            // GetCount (slot 3)
            let mut count: u32 = 0;
            let hr = com_call_slot(store, 3, (&mut count as *mut u32) as u64, 0, 0);
            assert_eq!(hr, S_OK);
            assert_eq!(count, 1);

            // GetAt (slot 4)
            let mut got_pk = PropertyKey::default();
            let hr = com_call_slot(store, 4, 0, (&mut got_pk as *mut PropertyKey) as u64, 0);
            assert_eq!(hr, S_OK);
            assert_eq!(got_pk, pk);

            // GetValue (slot 5)
            let mut pv_out = [0u8; 24];
            let hr = com_call_slot(
                store,
                5,
                (&pk as *const PropertyKey) as u64,
                pv_out.as_mut_ptr() as u64,
                0,
            );
            assert_eq!(hr, S_OK);
            let mut sbuf = [0u16; 32];
            assert_eq!(PropVariantToString(pv_out.as_ptr(), sbuf.as_mut_ptr(), 32), S_OK);
            assert_eq!(strings::from_wide(sbuf.as_ptr()), "Alan");
            assert_eq!(PropVariantClear(pv_out.as_mut_ptr()), S_OK);

            // SetState (slot 10) + GetState (slot 8)
            let hr = com_call_slot(store, 10, (&pk as *const PropertyKey) as u64, 2, 0);
            assert_eq!(hr, S_OK);
            let mut state: u32 = 0;
            let hr = com_call_slot(
                store,
                8,
                (&pk as *const PropertyKey) as u64,
                (&mut state as *mut u32) as u64,
                0,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(state, 2);

            com_call_release(store);
        }
    }

    #[test]
    fn property_description_lookup_and_coercion() {
        unsafe {
            let name_w = strings::to_wide_z("System.ItemNameDisplay");
            let mut pk = PropertyKey::default();
            assert_eq!(
                PSGetPropertyKeyFromName(name_w.as_ptr(), &mut pk as *mut PropertyKey as *mut u8),
                S_OK
            );
            assert_eq!(pk, PropertyKey { fmtid: FMTID_STORAGE, pid: 10 });

            let mut out_name: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                PSGetNameFromPropertyKey(&pk as *const PropertyKey as *const u8, &mut out_name),
                S_OK
            );
            assert_eq!(strings::from_wide(out_name), "System.ItemNameDisplay");
            CoTaskMemFree(out_name as *mut c_void);

            // Get IPropertyDescription via PSGetPropertyDescription
            let mut pdesc: *mut c_void = std::ptr::null_mut();
            let iid = IID_IPropertyDescription.to_bytes();
            assert_eq!(
                PSGetPropertyDescription(&pk as *const PropertyKey as *const u8, iid.as_ptr(), &mut pdesc),
                S_OK
            );
            let mut vt: u16 = 0;
            let hr = com_call_slot(pdesc, 5, (&mut vt as *mut u16) as u64, 0, 0);
            assert_eq!(hr, S_OK);
            assert_eq!(vt, VT_LPWSTR);
            com_call_release(pdesc);

            // PSCoerceToCanonicalValue converts VT_I4 -> VT_LPWSTR for System.ItemNameDisplay
            let mut pv = [0u8; 24];
            assert_eq!(InitPropVariantFromInt32(42, pv.as_mut_ptr()), S_OK);
            assert_eq!(
                PSCoerceToCanonicalValue(&pk as *const PropertyKey as *const u8, pv.as_mut_ptr()),
                S_OK
            );
            assert_eq!(pv_vt(pv.as_ptr()), VT_LPWSTR);
            let mut sbuf = [0u16; 16];
            assert_eq!(PropVariantToString(pv.as_ptr(), sbuf.as_mut_ptr(), 16), S_OK);
            assert_eq!(strings::from_wide(sbuf.as_ptr()), "42");
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
        }
    }

    #[test]
    fn propvariant_conversions_compare_and_vectors() {
        unsafe {
            let mut pv_i32 = [0u8; 24];
            let mut pv_u64 = [0u8; 24];
            let mut pv_bool = [0u8; 24];
            let mut pv_dbl = [0u8; 24];
            assert_eq!(InitPropVariantFromInt32(-123, pv_i32.as_mut_ptr()), S_OK);
            assert_eq!(InitPropVariantFromUInt64(999_999, pv_u64.as_mut_ptr()), S_OK);
            assert_eq!(InitPropVariantFromBoolean(TRUE, pv_bool.as_mut_ptr()), S_OK);
            assert_eq!(init_prop_variant_from_double_impl(3.5, pv_dbl.as_mut_ptr()), S_OK);

            let mut i32_out = 0i32;
            let mut u64_out = 0u64;
            let mut b_out = FALSE;
            let mut d_out = 0.0f64;
            assert_eq!(PropVariantToInt32(pv_i32.as_ptr(), &mut i32_out), S_OK);
            assert_eq!(i32_out, -123);
            assert_eq!(PropVariantToUInt32(pv_i32.as_ptr(), &mut 0u32), HRESULT_ARITHMETIC_OVERFLOW);
            assert_eq!(PropVariantToUInt64(pv_u64.as_ptr(), &mut u64_out), S_OK);
            assert_eq!(u64_out, 999_999);
            assert_eq!(PropVariantToBoolean(pv_bool.as_ptr(), &mut b_out), S_OK);
            assert_eq!(b_out, TRUE);
            assert_eq!(PropVariantToDouble(pv_dbl.as_ptr(), &mut d_out), S_OK);
            assert!((d_out - 3.5).abs() < 1e-9);
            assert!((prop_variant_to_double_with_default_impl(pv_dbl.as_ptr(), 1.0) - 3.5).abs() < 1e-9);

            // Compare
            assert_eq!(PropVariantCompare(pv_i32.as_ptr(), pv_u64.as_ptr()), -1);

            // Buffer + GUID + StringVector
            let raw_bytes = [1u8, 2, 3, 4];
            let mut pv_buf = [0u8; 24];
            assert_eq!(InitPropVariantFromBuffer(raw_bytes.as_ptr() as *const c_void, 4, pv_buf.as_mut_ptr()), S_OK);
            let mut read_back = [0u8; 4];
            assert_eq!(PropVariantToBuffer(pv_buf.as_ptr(), read_back.as_mut_ptr() as *mut c_void, 4), S_OK);
            assert_eq!(read_back, raw_bytes);
            assert_eq!(PropVariantClear(pv_buf.as_mut_ptr()), S_OK);

            let g = FMTID_STORAGE.to_bytes();
            let mut pv_g = [0u8; 24];
            assert_eq!(InitPropVariantFromGUID(g.as_ptr(), pv_g.as_mut_ptr()), S_OK);
            let mut g_out = [0u8; 16];
            assert_eq!(PropVariantToGUID(pv_g.as_ptr(), g_out.as_mut_ptr()), S_OK);
            assert_eq!(g_out, g);
            let mut bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(PropVariantToBSTR(pv_g.as_ptr(), &mut bstr), S_OK);
            assert_eq!(strings::from_wide(bstr), "{B725F130-47EF-101A-A5F1-02608C9EEBAC}");
            SysFreeString(bstr);
            assert_eq!(PropVariantClear(pv_g.as_mut_ptr()), S_OK);

            let s1 = strings::to_wide_z("alpha");
            let s2 = strings::to_wide_z("beta");
            let arr = [s1.as_ptr(), s2.as_ptr()];
            let mut pv_sv = [0u8; 24];
            assert_eq!(InitPropVariantFromStringVector(arr.as_ptr(), 2, pv_sv.as_mut_ptr()), S_OK);
            assert_eq!(PropVariantGetElementCount(pv_sv.as_ptr()), 2);
            let mut elem1: *mut u16 = std::ptr::null_mut();
            assert_eq!(PropVariantGetStringElem(pv_sv.as_ptr(), 1, &mut elem1), S_OK);
            assert_eq!(strings::from_wide(elem1), "beta");
            CoTaskMemFree(elem1 as *mut c_void);
            assert_eq!(PropVariantClear(pv_sv.as_mut_ptr()), S_OK);
        }
    }

    #[test]
    fn propsys_exports_named_store_and_property_system() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "propsys.dll")
            .expect("propsys.dll registered");
        for req in [
            "PSStringFromPropertyKey",
            "PSPropertyKeyFromString",
            "PSCreateMemoryPropertyStore",
            "PSGetPropertyDescription",
            "PSGetPropertyKeyFromName",
            "PSGetNameFromPropertyKey",
            "PSGetPropertySystem",
            "PSCoerceToCanonicalValue",
            "InitPropVariantFromDouble",
            "PropVariantToDoubleWithDefault",
            "PropVariantCompareEx",
            "PropVariantChangeType",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "propsys.dll missing export {req}"
            );
        }

        unsafe {
            // Exercise INamedPropertyStore via QI on memory property store
            let mut store: *mut c_void = std::ptr::null_mut();
            let iid = IID_INamedPropertyStore.to_bytes();
            assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut store), S_OK);
            let key_w = strings::to_wide_z("Author");
            let mut pv_in = [0u8; 24];
            let val_w = strings::to_wide_z("Remedy");
            assert_eq!(InitPropVariantFromString(val_w.as_ptr(), pv_in.as_mut_ptr()), S_OK);
            // SetNamedValue (slot 4)
            assert_eq!(
                com_call_slot(store, 4, key_w.as_ptr() as u64, pv_in.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantClear(pv_in.as_mut_ptr()), S_OK);
            // GetNameCount (slot 5)
            let mut ncount: u32 = 0;
            assert_eq!(com_call_slot(store, 5, (&mut ncount as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(ncount, 1);
            let mut output = [0xabu8; 10];
            let name = output.as_mut_ptr().add(1).cast::<*mut u16>();
            assert_eq!(com_call_slot(store, 6, 0, name as u64, 0), S_OK);
            let allocated = name.read_unaligned();
            assert!(!allocated.is_null());
            assert_eq!(SysStringLen(allocated), 6);
            assert_eq!(strings::from_wide(allocated), "Author");
            crate::misc::oleaut32::SysFreeString(allocated);
            assert_eq!(com_call_slot(store, 6, 1, name as u64, 0), E_INVALIDARG);
            assert!(name.read_unaligned().is_null());
            assert_eq!((output[0], output[9]), (0xab, 0xab));
            // GetNamedValue (slot 3)
            let mut pv_out = [0u8; 24];
            assert_eq!(
                com_call_slot(store, 3, key_w.as_ptr() as u64, pv_out.as_mut_ptr() as u64, 0),
                S_OK
            );
            let mut sbuf = [0u16; 32];
            assert_eq!(PropVariantToString(pv_out.as_ptr(), sbuf.as_mut_ptr(), 32), S_OK);
            assert_eq!(strings::from_wide(sbuf.as_ptr()), "Remedy");
            assert_eq!(PropVariantClear(pv_out.as_mut_ptr()), S_OK);
            com_call_release(store);

            // Exercise IPropertySystem via PSGetPropertySystem
            let mut psys: *mut c_void = std::ptr::null_mut();
            let iid_sys = IID_IPropertySystem.to_bytes();
            assert_eq!(PSGetPropertySystem(iid_sys.as_ptr(), &mut psys), S_OK);
            assert!(!psys.is_null());
            com_call_release(psys);
        }
    }

    #[test]
    fn parse_int_str_overflow_and_reentrant_propstore_get() {
        // 1. Huge signed/unsigned hex & decimal strings must never panic or wrap to negative.
        for bad in [
            "-0x80000000000000000000000000000000",
            "0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
            "99999999999999999999999999999999999999999",
        ] {
            unsafe {
                let w = strings::to_wide_z(bad);
                let mut pv = [0u8; 24];
                assert_eq!(InitPropVariantFromString(w.as_ptr(), pv.as_mut_ptr()), S_OK);
                let mut out_i32 = 777i32;
                assert_eq!(
                    PropVariantToInt32(pv.as_ptr(), &mut out_i32),
                    HRESULT_ARITHMETIC_OVERFLOW,
                    "expected overflow for {bad}"
                );
                assert_eq!(out_i32, 0);
                assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
            }
        }

        // 2. Reentrant VT_UNKNOWN whose AddRef calls back into the same IPropertyStore must not deadlock.
        #[repr(C)]
        struct ReentrantUnk {
            _vtbl: *const usize,
            refs: AtomicU32,
            store: *mut c_void,
            reentered: AtomicU32,
        }
        static REENTRANT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        unsafe extern "win64" fn re_qi(
            this: *mut ReentrantUnk,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return E_POINTER;
            }
            write_null_out(ppv);
            if read_guid(riid) == Some(IID_IUnknown) {
                re_add_ref(this);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn re_add_ref(this: *mut ReentrantUnk) -> u32 {
            let store = (*this).store;
            if !store.is_null() {
                let mut cnt: u32 = 0;
                // Re-enter IPropertyStore::GetCount (slot 3) while inside PropVariantCopy -> AddRef!
                let hr = com_call_slot(store, 3, (&mut cnt as *mut u32) as u64, 0, 0);
                assert_eq!(hr, S_OK);
                (*this).reentered.fetch_add(1, Ordering::AcqRel);
            }
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn re_release(this: *mut ReentrantUnk) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if prev <= 1 {
                drop(Box::from_raw(this));
                0
            } else {
                prev - 1
            }
        }

        unsafe {
            let mut store: *mut c_void = std::ptr::null_mut();
            let iid = IID_IPropertyStoreCache.to_bytes();
            assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut store), S_OK);

            let vtbl = register_vtable_once(&REENTRANT_VTBL, || {
                [
                    re_qi as *const () as usize,
                    re_add_ref as *const () as usize,
                    re_release as *const () as usize,
                ]
            });
            let unk = Box::into_raw(Box::new(ReentrantUnk {
                _vtbl: vtbl,
                refs: AtomicU32::new(1),
                store,
                reentered: AtomicU32::new(0),
            }));

            const VT_UNKNOWN: u16 = 13;
            let mut pv_in = [0u8; 24];
            pv_set_vt(pv_in.as_mut_ptr(), VT_UNKNOWN);
            std::ptr::write_unaligned(pv_in.as_mut_ptr().add(8) as *mut *mut c_void, unk as *mut c_void);

            let pk = PropertyKey { fmtid: FMTID_STORAGE, pid: 42 };
            assert_eq!(
                com_call_slot(store, 6, (&pk as *const PropertyKey) as u64, pv_in.as_ptr() as u64, 0),
                S_OK
            );

            // GetValue (slot 5) and GetValueAndState (slot 9) trigger AddRef -> reentrant GetCount!
            let mut pv_out = [0u8; 24];
            assert_eq!(
                com_call_slot(store, 5, (&pk as *const PropertyKey) as u64, pv_out.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantClear(pv_out.as_mut_ptr()), S_OK);

            let mut state: u32 = 0;
            assert_eq!(
                com_call_slot(
                    store,
                    9,
                    (&pk as *const PropertyKey) as u64,
                    pv_out.as_mut_ptr() as u64,
                    (&mut state as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(PropVariantClear(pv_out.as_mut_ptr()), S_OK);

            // Also test INamedPropertyStore::GetNamedValue reentrancy.
            let mut named: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(store, &IID_INamedPropertyStore, &mut named), S_OK);
            let k_w = strings::to_wide_z("Obj");
            assert_eq!(com_call_slot(named, 4, k_w.as_ptr() as u64, pv_in.as_ptr() as u64, 0), S_OK);
            assert_eq!(com_call_slot(named, 3, k_w.as_ptr() as u64, pv_out.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(PropVariantClear(pv_out.as_mut_ptr()), S_OK);
            com_call_release(named);

            assert!((*unk).reentered.load(Ordering::Acquire) >= 3);
            com_call_release(store);
            // Release caller's initial ref on `unk`.
            re_release(unk);
        }
    }
}
