//! `mfplat.dll`: Native Microsoft Media Foundation platform implementation.
//!
//! Provides real ref-counted Media Foundation COM objects (with every vtable slot
//! registered via [`crate::com::register_vtable`]):
//! - Ref-counted `MFStartup` / `MFShutdown`.
//! - `MFCreateMemoryBuffer` / `MFCreateAlignedMemoryBuffer` / `MFCreate2DMediaBuffer`
//!   (`IMFMediaBuffer` + `IMF2DBuffer` + `IMF2DBuffer2`).
//! - `MFCreateSample` (`IMFSample` inheriting `IMFAttributes`: buffer list management,
//!   contiguous flatten, timestamps, duration, flags, total length, `CopyToBuffer`).
//! - `MFCreateMediaType` & `MFCreateAttributes` (`IMFMediaType` / `IMFAttributes`
//!   reentrant-locked GUID key-value store supporting UINT32, UINT64, Double, GUID,
//!   UTF-16 String, Blob, and `IUnknown` items + `PROPVARIANT` round-trip).
//! - `MFCopyImage` (strided 2D row copy supporting positive and negative pitches).
//! - `MFCreateDXGIDeviceManager` (`IMFDXGIDeviceManager`: `ResetDevice`,
//!   `OpenDeviceHandle`, `CloseDeviceHandle`, `TestDevice`, `LockDevice`,
//!   `UnlockDevice`, `GetVideoService`).
//! - `MFCreateDXGISurfaceBuffer` (`IMFMediaBuffer` + `IMF2DBuffer2` + `IMFDXGIBuffer`,
//!   wrapping real `IDXGISurface` / D3D11 textures or D3D12 buffers).

//! Collection, time, heap, path and format helpers adapted from Wine 12.0-rc2
//! dlls/mfplat/main.c (Copyright 2014 Austin English) and mediatype.c
//! (Copyright 2017 Alistair Leslie-Hughes), LGPL-2.1-or-later.

pub(super) mod async_work;
pub(super) mod platform533;
mod work94;
mod host115;
pub use host115::*;
// @exports MFBeginGetHostByName MFEndGetHostByName MFCreateSocket MFCreateSocketListener MFCreateUdpSockets
pub use work94::*;
// @exports MFCreateSystemUnderlyingClock MFGetPrivateWorkqueues MFGetIoPortHandle MFJoinIoPort
// @exports MFGetPlatform
// @exports MFIsQueueThread MFBlockThread MFUnblockThread
pub use async_work::{MFIsQueueThread, MFBlockThread, MFUnblockThread};
pub(crate) mod attributes;
mod buffer;
mod addrmf54;
mod var54;
pub use var54::*;
// @exports MFGetPlatformVersion MFGetRandomNumber CreatePropVariant CopyPropVariant DestroyPropVariant
// @exports MFGetConfigurationDWORD MFGetConfigurationString MFGetConfigurationStore MFGetConfigurationPolicy
pub use addrmf54::*;
// @exports MFCompareSockaddrAddresses MFSetSockaddrAny MFGetSockaddrFromNumericName MFGetNumericNameFromSockaddr
// @exports MFGetAdaptersAddresses MFFreeAdaptersAddresses
pub(super) mod byte_stream;
mod d3d12_sync;
mod legacy_buffer;
pub(crate) mod descriptors;
mod dxgi_buffer;
mod dxgi_manager;
mod events;
mod event107;
pub use event107::*;
// @exports MFSerializeEvent MFDeserializeEvent MFCreateGuid MFIsFeatureEnabled MFStreamDescriptorProtectMediaType
pub(crate) mod format_helpers;
mod merit;
pub(crate) mod mft_enum;
mod presentation;
mod retail;
pub use retail::*;
// @exports MFPlatformBigEndian MFPlatformLittleEndian FormatTagFromWfx ValidateWaveFormat
// @exports GetAMSubtypeFromD3DFormat GetD3DFormatFromMFSubtype MFAppendCollection MFCreateMemoryStream
// @exports MFSerializeMediaTypeToStream MFDeserializeMediaTypeFromStream PropVariantToStream PropVariantFromStream
pub(crate) mod representations;
pub(crate) mod sample;
pub(super) mod sink_io;
mod standard;
pub(super) mod time_source;
pub(crate) mod video_formats;

pub use presentation::{MFDeserializePresentationDescriptor, MFSerializePresentationDescriptor};
// @exports MFDeserializePresentationDescriptor MFSerializePresentationDescriptor

pub use standard::MFInitVideoFormat;
// @exports MFInitVideoFormat

pub use time_source::MFCreateSystemTimeSource;
// @exports MFCreateSystemTimeSource

pub use d3d12_sync::MFCreateD3D12SynchronizationObject;
// @exports MFCreateD3D12SynchronizationObject

pub use video_formats::{MFCreateDXSurfaceBuffer, MFCreateVideoSampleAllocatorEx};
// @exports MFCreateDXSurfaceBuffer MFCreateVideoSampleAllocatorEx

pub use byte_stream::{
    MFBeginCreateFile, MFCancelCreateFile, MFCreateFile, MFCreateMFByteStreamOnStream,
    MFCreateMFByteStreamOnStreamEx, MFCreateMFByteStreamWrapper, MFCreateTempFile, MFEndCreateFile,
};
// @exports MFBeginCreateFile MFCancelCreateFile MFCreateFile MFCreateMFByteStreamOnStream
// @exports MFCreateMFByteStreamOnStreamEx MFCreateMFByteStreamWrapper MFCreateTempFile MFEndCreateFile

pub use super::mf::MFCreateSourceResolver;
// @exports MFCreateSourceResolver
pub use super::mf::source_resolver::{MFRegisterLocalByteStreamHandler, MFRegisterLocalSchemeHandler};
// @exports MFRegisterLocalByteStreamHandler MFRegisterLocalSchemeHandler

pub use format_helpers::{
    MFCalculateBitmapImageSize, MFCreateVideoMediaTypeFromBitMapInfoHeaderEx, MFValidateMediaTypeSize,
};
// @exports MFCalculateBitmapImageSize MFCreateVideoMediaTypeFromBitMapInfoHeaderEx MFValidateMediaTypeSize

pub use merit::MFGetMFTMerit;
// @exports MFGetMFTMerit

use std::ffi::c_void;

use crate::com::{guid, Guid};
use crate::types::{BOOL, HRESULT, S_OK};

// These shared image helpers are implemented alongside EVR's MFVIDEOFORMAT layout.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "MFInitVideoFormat_RGB", ptr: crate::Ptr(crate::misc::evr::MFInitVideoFormat_RGB as *const ()) },
    crate::Export { name: "MFConvertColorInfoToDXVA", ptr: crate::Ptr(crate::misc::evr::MFConvertColorInfoToDXVA as *const ()) },
    crate::Export { name: "MFConvertColorInfoFromDXVA", ptr: crate::Ptr(crate::misc::evr::MFConvertColorInfoFromDXVA as *const ()) },
    crate::Export { name: "MFConvertFromFP16Array", ptr: crate::Ptr(crate::misc::evr::MFConvertFromFP16Array as *const ()) },
    crate::Export { name: "MFConvertToFP16Array", ptr: crate::Ptr(crate::misc::evr::MFConvertToFP16Array as *const ()) },
    crate::Export { name: "MFGetUncompressedVideoFormat", ptr: crate::Ptr(crate::misc::evr::MFGetUncompressedVideoFormat as *const ()) },
    crate::Export { name: "MFCreateVideoMediaTypeFromBitMapInfoHeader", ptr: crate::Ptr(crate::misc::evr::MFCreateVideoMediaTypeFromBitMapInfoHeader as *const ()) },
    crate::Export { name: "MFCreateVideoMediaTypeFromVideoInfoHeader2", ptr: crate::Ptr(crate::misc::evr::MFCreateVideoMediaTypeFromVideoInfoHeader2 as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Media Foundation HRESULTs, Constants & IIDs (mfobjects.h / mferror.h)
// ============================================================================

pub const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;
pub const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
pub const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as HRESULT;

pub const MF_E_BUFFERTOOSMALL: HRESULT = 0xC00D_36B1u32 as HRESULT;
pub const MF_E_INVALIDREQUEST: HRESULT = 0xC00D_36B2u32 as HRESULT;
pub const MF_E_INVALIDSTREAMNUMBER: HRESULT = 0xC00D_36B3u32 as HRESULT;
pub const MF_E_INVALIDMEDIATYPE: HRESULT = 0xC00D_36B4u32 as HRESULT;
pub const MF_E_NOTACCEPTING: HRESULT = 0xC00D_36B5u32 as HRESULT;
pub const MF_E_NOT_INITIALIZED: HRESULT = 0xC00D_36B6u32 as HRESULT;
pub const MF_E_NO_MORE_TYPES: HRESULT = 0xC00D_36B9u32 as HRESULT;
pub const MF_E_UNSUPPORTED_SERVICE: HRESULT = 0xC00D_36BAu32 as HRESULT;
pub const MF_E_INVALIDTYPE: HRESULT = 0xC00D_36BDu32 as HRESULT;
pub const MF_E_INVALIDINDEX: HRESULT = 0xC00D_36BFu32 as HRESULT;
pub const MF_E_NO_SAMPLE_TIMESTAMP: HRESULT = 0xC00D_36C8u32 as HRESULT;
pub const MF_E_NO_SAMPLE_DURATION: HRESULT = 0xC00D_36C9u32 as HRESULT;
pub const MF_E_NOT_FOUND: HRESULT = 0xC00D_36D5u32 as HRESULT;
pub const MF_E_NO_CLOCK: HRESULT = 0xC00D_36D7u32 as HRESULT;
pub const MF_E_MULTIPLE_SUBSCRIBERS: HRESULT = 0xC00D_36DAu32 as HRESULT;
pub const MF_E_BAD_STARTUP_VERSION: HRESULT = 0xC00D_36E3u32 as HRESULT;
pub const MF_E_ATTRIBUTENOTFOUND: HRESULT = 0xC00D_36E6u32 as HRESULT;
pub const MF_E_INVALID_WORKQUEUE: HRESULT = 0xC00D_36FFu32 as HRESULT;
pub const MF_E_NO_EVENTS_AVAILABLE: HRESULT = 0xC00D_3E80u32 as HRESULT;
pub const MF_E_INVALID_STATE_TRANSITION: HRESULT = 0xC00D_3E82u32 as HRESULT;
pub const MF_E_SHUTDOWN: HRESULT = 0xC00D_3E85u32 as HRESULT;
pub const MF_E_STREAMSINKS_FIXED: HRESULT = 0xC00D_4A3Bu32 as HRESULT;
pub const MF_E_STREAMSINK_EXISTS: HRESULT = 0xC00D_4A3Cu32 as HRESULT;

// Event queue & work queue flags/IDs (mfapi.h / mfobjects.h)
pub const MF_EVENT_FLAG_NO_WAIT: u32 = 0x0000_0001;
pub const MFASYNC_CALLBACK_QUEUE_STANDARD: u32 = 0x0000_0001;
pub const MFASYNC_CALLBACK_QUEUE_RT: u32 = 0x0000_0002;
pub const MFASYNC_CALLBACK_QUEUE_IO: u32 = 0x0000_0003;
pub const MFASYNC_CALLBACK_QUEUE_TIMER: u32 = 0x0000_0004;
pub const MFASYNC_CALLBACK_QUEUE_MULTITHREADED: u32 = 0x0000_0005;
pub const MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION: u32 = 0x0000_0007;

pub const MF_E_DXGI_DEVICE_NOT_INITIALIZED: HRESULT = 0x8004_1000u32 as HRESULT;
pub const MF_E_DXGI_NEW_VIDEO_DEVICE: HRESULT = 0x8004_1001u32 as HRESULT;
pub const MF_E_DXGI_VIDEO_DEVICE_LOCKED: HRESULT = 0x8004_1002u32 as HRESULT;

pub const MF_API_VERSION: u32 = 0x0070;
pub const MF_SDK_VERSION: u32 = 0x0002;
pub const MF_VERSION: u32 = (MF_SDK_VERSION << 16) | MF_API_VERSION;
pub const MFSTARTUP_FULL: u32 = 0;
pub const MFSTARTUP_NOSOCKET: u32 = 1;
pub const MFSTARTUP_LITE: u32 = 1;

// MF_ATTRIBUTE_TYPE (VARTYPE values)
pub const MF_ATTRIBUTE_UINT32: u32 = 19; // VT_UI4
pub const MF_ATTRIBUTE_UINT64: u32 = 21; // VT_UI8
pub const MF_ATTRIBUTE_DOUBLE: u32 = 5; // VT_R8
pub const MF_ATTRIBUTE_GUID: u32 = 72; // VT_CLSID
pub const MF_ATTRIBUTE_STRING: u32 = 31; // VT_LPWSTR
pub const MF_ATTRIBUTE_BLOB: u32 = 4113; // VT_VECTOR | VT_UI1
pub const MF_ATTRIBUTE_IUNKNOWN: u32 = 13; // VT_UNKNOWN

// MF_ATTRIBUTES_MATCH_TYPE
pub const MF_ATTRIBUTES_MATCH_OUR_ITEMS: u32 = 0;
pub const MF_ATTRIBUTES_MATCH_THEIR_ITEMS: u32 = 1;
pub const MF_ATTRIBUTES_MATCH_ALL_ITEMS: u32 = 2;
pub const MF_ATTRIBUTES_MATCH_INTERSECTION: u32 = 3;
pub const MF_ATTRIBUTES_MATCH_SMALLER: u32 = 4;

// MF_MEDIATYPE_EQUAL_*
pub const MF_MEDIATYPE_EQUAL_MAJOR_TYPES: u32 = 0x0000_0001;
pub const MF_MEDIATYPE_EQUAL_FORMAT_TYPES: u32 = 0x0000_0002;
pub const MF_MEDIATYPE_EQUAL_FORMAT_DATA: u32 = 0x0000_0004;
pub const MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA: u32 = 0x0000_0008;

// Well-known MF MediaType attribute GUIDs
pub const MF_MT_MAJOR_TYPE: Guid = guid("48eba18e-f8c9-4687-bf11-0a74c9f96a8f");
pub const MF_MT_SUBTYPE: Guid = guid("f7e34c9a-42e8-4714-b74b-cb29d72c35e5");
pub const MF_MT_ALL_SAMPLES_INDEPENDENT: Guid = guid("c9173739-5e56-461c-b713-46fb995cb95f");
pub const MF_MT_FIXED_SIZE_SAMPLES: Guid = guid("b8ebefaf-b718-4e04-b0a9-116775e3321b");
pub const MF_MT_USER_DATA: Guid = guid("b6bc765f-4c3b-40a4-bd51-2535b66fe09d");

// Official Media Foundation Interface IDs (verified against mfobjects.h / WinMD)
pub const IID_IMFAttributes: Guid = guid("2cd2d921-c447-44a7-a13c-4adabfc247e3");
pub const IID_IMFMediaType: Guid = guid("44ae0fa8-ea31-4109-8d2e-4cae4997c555");
pub const IID_IMFMediaBuffer: Guid = guid("045fa593-8799-42b8-bc8d-8968c6453507");
pub const IID_IMF2DBuffer: Guid = guid("7dc9d5f9-9ed9-44ec-9bbf-0600bb589fbb");
pub const IID_IMF2DBuffer2: Guid = guid("33ae5ea6-4316-436f-8ddd-d73d22f829ec");
pub const IID_IMFSample: Guid = guid("c40a00f2-b93a-4d80-ae8c-5a1c634f58e4");
pub const IID_IMFDXGIDeviceManager: Guid = guid("eb533d5d-2db6-40f8-97a9-494692014f07");
pub const IID_IMFDXGIBuffer: Guid = guid("e7174cfa-1c9e-48b1-8866-626226bfc258");
pub const IID_IMFAsyncResult: Guid = guid("ac6b7889-0740-4d51-8619-905994a55cc6");
pub const IID_IMFAsyncCallback: Guid = guid("a27003cf-2354-4f2a-8d6a-ab7cff15437e");
pub const IID_IMFMediaEvent: Guid = guid("df598932-f10c-4e39-bba2-c308f101daa3");
pub const IID_IMFMediaEventGenerator: Guid = guid("2cd0bd52-bcd5-4b89-b62c-eadc0c031e7d");
pub const IID_IMFMediaEventQueue: Guid = guid("36f846fc-2256-48b6-b58e-e2b638316581");
pub const IID_IMFMediaTypeHandler: Guid = guid("e93dcf6c-4b07-4e1e-8123-aa16ed6eadf5");
pub const IID_IMFStreamDescriptor: Guid = guid("56c03d9c-9dbb-45f5-ab4b-d80f47c05938");
pub const IID_IMFPresentationDescriptor: Guid = guid("03cb2711-24d7-4db6-a17f-f3a7a479a536");
pub const IID_IMFActivate: Guid = guid("7fee9e9a-4a89-47a6-899c-b6a53a70fb67");
pub const IID_IMFGetService: Guid = guid("fa993888-4383-415a-a930-dd472a8cf6f7");
pub const MR_BUFFER_SERVICE: Guid = guid("a562248c-9ac6-4ffc-9fba-3af8f8ad1a4d");
pub const IID_IMFShutdown: Guid = guid("97ec2ea4-0e42-4937-97ac-9d6d328824e1");
pub const IID_IMFCollection: Guid = guid("5bc8a76b-869a-46a3-9b03-fa218a66aebe");

// ============================================================================
// Platform Lifecycle & Win64 Export Facade
// ============================================================================

/// Both Media Foundation and RTWorkQ clients hold references to the same platform.
pub fn startup_ref_count() -> u32 {
    crate::misc::rtworkq::startup_ref_count()
}

pub unsafe extern "win64" fn MFStartup(version: u32, dw_flags: u32) -> HRESULT {
    let api_ver = version & 0xFFFF;
    let sdk_ver = version >> 16;
    if api_ver != MF_API_VERSION || (sdk_ver != 1 && sdk_ver != 2) {
        log::warn!(target: "mfplat", "MFStartup(version={version:#x}, flags={dw_flags:#x}) -> MF_E_BAD_STARTUP_VERSION");
        return MF_E_BAD_STARTUP_VERSION;
    }
    let hr = crate::misc::rtworkq::startup(dw_flags & MFSTARTUP_NOSOCKET == 0);
    if hr >= 0 {
        var54::record_platform_version(version);
    }
    hr
}

pub unsafe extern "win64" fn MFShutdown() -> HRESULT {
    crate::misc::rtworkq::RtwqShutdown()
}

pub unsafe extern "win64" fn MFGetSystemTime() -> i64 {
    // QPC already counts in 100-nanosecond ticks in this runtime.
    crate::kernel32::time::interrupt_time_100ns() as i64
}

pub unsafe extern "win64" fn MFHeapAlloc(
    size: usize,
    flags: u32,
    _file: *const u8,
    _line: i32,
    _allocation_type: i32,
) -> *mut c_void {
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc};
    HeapAlloc(GetProcessHeap(), flags, size)
}

pub unsafe extern "win64" fn MFHeapFree(ptr: *mut c_void) {
    use crate::kernel32::memory::{GetProcessHeap, HeapFree};
    HeapFree(GetProcessHeap(), 0, ptr);
}

pub unsafe extern "win64" fn MFCreateCollection(out: *mut *mut c_void) -> HRESULT {
    crate::misc::mf::create_collection(out)
}

pub unsafe extern "win64" fn CreatePropertyStore(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    const IID_PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
    crate::misc::propsys::create_memory_property_store(&IID_PROPERTY_STORE, out)
}

// https://learn.microsoft.com/windows/win32/medfound/mfcreateurlfrompath
// Preserve S_FALSE and the original spelling when the input is already a URL.
pub unsafe extern "win64" fn MFCreateURLFromPath(
    path: *const u16,
    out: *mut *mut u16,
) -> HRESULT {
    use crate::kernel32::memory::read_terminated_bytes;
    use crate::misc::shlwapi::UrlCreateFromPathW;
    use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER};

    const INTERNET_MAX_URL_LENGTH: usize = 32 + 4 + 2048;
    if out.is_null() { return E_POINTER; }
    if path.is_null() { return E_INVALIDARG; }
    let mut bytes = match read_terminated_bytes::<2>(path as usize, INTERNET_MAX_URL_LENGTH + 1) {
        Ok(bytes) => bytes,
        Err(code) => return (0x8007_0000 | (code & 0xffff)) as HRESULT,
    };
    bytes.extend_from_slice(&[0, 0]);
    let wide = bytes.as_ptr().cast::<u16>();
    let mut url = vec![0u16; INTERNET_MAX_URL_LENGTH + 1];
    let mut length = url.len() as u32;
    let mut hr = UrlCreateFromPathW(wide, url.as_mut_ptr(), &mut length, 0);
    if hr == E_POINTER && length as usize > url.len() {
        // Spaces and percent signs can expand beyond the input limit.
        url.resize(length as usize, 0);
        hr = UrlCreateFromPathW(wide, url.as_mut_ptr(), &mut length, 0);
    }
    if hr < 0 { return hr; }
    let count = length as usize + 1;
    if count > url.len() { return E_POINTER; }
    let allocated = crate::misc::ole32::CoTaskMemAlloc(count * 2).cast::<u16>();
    if allocated.is_null() { return E_OUTOFMEMORY; }
    std::ptr::copy_nonoverlapping(url.as_ptr(), allocated, count);
    out.write_unaligned(allocated);
    hr
}

pub unsafe extern "win64" fn MFCreatePathFromURL(
    url: *const u16,
    out: *mut *mut u16,
) -> HRESULT {
    use crate::types::{E_OUTOFMEMORY, E_POINTER};

    if url.is_null() || out.is_null() {
        return E_POINTER;
    }
    let mut path = [0u16; 260];
    let mut length = path.len() as u32;
    let hr = crate::misc::shell32::PathCreateFromUrlW(url, path.as_mut_ptr(), &mut length, 0);
    if hr < 0 {
        return hr;
    }
    let count = length as usize + 1;
    if count > path.len() {
        return E_POINTER;
    }
    let allocated = crate::misc::ole32::CoTaskMemAlloc(count * 2).cast::<u16>();
    if allocated.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(path.as_ptr(), allocated, count);
    out.write_unaligned(allocated);
    S_OK
}

pub unsafe extern "win64" fn MFCopyImage(
    p_dest: *mut u8,
    l_dest_stride: i32,
    p_src: *const u8,
    l_src_stride: i32,
    dw_width_in_bytes: u32,
    dw_lines: u32,
) -> HRESULT {
    buffer::copy_image_rows(p_dest, l_dest_stride, p_src, l_src_stride, dw_width_in_bytes, dw_lines)
}

pub unsafe extern "win64" fn MFCreateAttributes(
    pp_mf_attributes: *mut *mut c_void,
    c_initial_size: u32,
) -> HRESULT {
    attributes::create_attributes(pp_mf_attributes, c_initial_size)
}

pub unsafe extern "win64" fn MFGetAttributesAsBlobSize(
    source: *mut c_void,
    out_size: *mut u32,
) -> HRESULT {
    if out_size.is_null() {
        return crate::types::E_POINTER;
    }
    match attributes::AttributeBlob::snapshot(source) {
        Ok(blob) => {
            out_size.write_unaligned(blob.size);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MFGetAttributesAsBlob(
    source: *mut c_void,
    out: *mut u8,
    size: u32,
) -> HRESULT {
    match attributes::AttributeBlob::snapshot(source) {
        Ok(blob) => blob.write(out, size),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MFInitAttributesFromBlob(
    dest: *mut c_void,
    data: *const u8,
    size: u32,
) -> HRESULT {
    attributes::init_from_blob(dest, data, size)
}

pub unsafe extern "win64" fn MFSerializeAttributesToStream(
    store: *mut c_void,
    options: u32,
    stream: *mut c_void,
) -> HRESULT {
    attributes::stream::serialize(store, options, stream).err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn MFDeserializeAttributesFromStream(
    store: *mut c_void,
    options: u32,
    stream: *mut c_void,
) -> HRESULT {
    attributes::stream::deserialize(store, options, stream).err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn MFWrapMediaType(
    original: *mut c_void,
    major: *const Guid,
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    attributes::wrap_media_type(original, major, subtype, out)
}

pub unsafe extern "win64" fn MFUnwrapMediaType(
    wrapper: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    attributes::unwrap_media_type(wrapper, out)
}

/// IMFMediaType exposes separate audio and video views of a shared attribute store.
pub unsafe extern "win64" fn MFCreateAudioMediaType(
    format: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    representations::create_audio_type(format, out)
}

pub unsafe extern "win64" fn MFCreateVideoMediaType(
    format: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    representations::create_video_type(format, out)
}

pub unsafe extern "win64" fn MFCreateVideoMediaTypeFromSubtype(
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    representations::create_video_type_from_subtype(subtype, out)
}

pub unsafe extern "win64" fn MFCreateVideoMediaTypeFromVideoInfoHeader(
    header: *const u8,
    size: u32,
    aspect_x: u32,
    aspect_y: u32,
    interlace: u32,
    flags: u64,
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    representations::create_video_type_from_header(
        header,
        size,
        [aspect_x, aspect_y],
        interlace,
        flags,
        subtype,
        out,
    )
}

pub unsafe extern "win64" fn MFInitMediaTypeFromMFVideoFormat(
    media_type: *mut c_void,
    format: *const u8,
    size: u32,
) -> HRESULT {
    representations::init_from_video_format(media_type, format, size)
}

pub unsafe extern "win64" fn MFCreateMFVideoFormatFromMFMediaType(
    media_type: *mut c_void,
    format: *mut *mut u8,
    size: *mut u32,
) -> HRESULT {
    representations::make_video_format(media_type, format, size, None)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromMPEG1VideoInfo(
    media_type: *mut c_void,
    info: *const u8,
    size: u32,
    subtype: *const Guid,
) -> HRESULT {
    representations::init_from_mpeg(media_type, info, size, subtype, false)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromMPEG2VideoInfo(
    media_type: *mut c_void,
    info: *const u8,
    size: u32,
    subtype: *const Guid,
) -> HRESULT {
    representations::init_from_mpeg(media_type, info, size, subtype, true)
}

// Win64 passes a by-value 16-byte GUID indirectly through one integer slot.
pub unsafe extern "win64" fn MFCreateAMMediaTypeFromMFMediaType(
    media_type: *mut c_void,
    format: *const Guid,
    out: *mut *mut u8,
) -> HRESULT {
    representations::make_am_type(media_type, format, out, None)
}

pub unsafe extern "win64" fn MFInitAMMediaTypeFromMFMediaType(
    media_type: *mut c_void,
    format: *const Guid,
    out: *mut u8,
) -> HRESULT {
    representations::init_am_type(media_type, format, out, None)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromAMMediaType(
    media_type: *mut c_void,
    am_type: *const u8,
) -> HRESULT {
    representations::init_from_am_type(media_type, am_type)
}

pub unsafe extern "win64" fn MFCreateMediaTypeFromRepresentation(
    representation: *const Guid,
    data: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    representations::create_from_representation(representation, data, out)
}

pub unsafe extern "win64" fn MFCreateMediaType(pp_mf_type: *mut *mut c_void) -> HRESULT {
    attributes::create_media_type(pp_mf_type)
}

pub unsafe extern "win64" fn MFCreateLegacyMediaBufferOnMFMediaBuffer(
    sample: *mut c_void,
    source: *mut c_void,
    offset: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    legacy_buffer::create(sample, source, offset, out)
}

pub unsafe extern "win64" fn MFCreateMediaBufferWrapper(
    source: *mut c_void,
    offset: u32,
    length: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    buffer::create_media_buffer_wrapper(source, offset, length, out)
}

pub unsafe extern "win64" fn MFCreateMemoryBuffer(
    cb_max_length: u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    buffer::create_memory_buffer(cb_max_length, pp_buffer)
}

pub unsafe extern "win64" fn MFCreateAlignedMemoryBuffer(
    cb_max_length: u32,
    cb_alignment: u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    buffer::create_aligned_memory_buffer(cb_max_length, cb_alignment, pp_buffer)
}

pub unsafe extern "win64" fn MFCreateMediaBufferFromMediaType(
    media_type: *mut c_void,
    duration: i64,
    min_length: u32,
    min_alignment: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    buffer::create_buffer_from_media_type(media_type, duration, min_length, min_alignment, out)
}

pub unsafe extern "win64" fn MFCreate2DMediaBuffer(
    dw_width: u32,
    dw_height: u32,
    dw_fourcc: u32,
    f_bottom_up: BOOL,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    buffer::create_2d_media_buffer(dw_width, dw_height, dw_fourcc, f_bottom_up, pp_buffer)
}

pub unsafe extern "win64" fn MFCreateSample(pp_imf_sample: *mut *mut c_void) -> HRESULT {
    sample::create_sample(pp_imf_sample)
}

pub unsafe extern "win64" fn MFCreateTrackedSample(out: *mut *mut c_void) -> HRESULT {
    use crate::misc::evr::{new_video_sample, IID_IMFTrackedSample};
    if out.is_null() {
        return crate::types::E_POINTER;
    }
    let sample = new_video_sample(false);
    crate::com::com_call_qi(sample.as_ptr(), &IID_IMFTrackedSample, out)
}

pub unsafe extern "win64" fn MFCreateDXGIDeviceManager(
    reset_token: *mut u32,
    pp_device_manager: *mut *mut c_void,
) -> HRESULT {
    dxgi_manager::create_dxgi_device_manager(reset_token, pp_device_manager)
}

pub unsafe extern "win64" fn MFLockDXGIDeviceManager(
    token: *mut u32,
    manager: *mut *mut c_void,
) -> HRESULT {
    dxgi_manager::lock_shared_manager(token, manager)
}

pub unsafe extern "win64" fn MFUnlockDXGIDeviceManager() -> HRESULT {
    dxgi_manager::unlock_shared_manager()
}

pub unsafe extern "win64" fn MFCreateDXGISurfaceBuffer(
    riid: *const Guid,
    punk_surface: *mut c_void,
    u_subresource_index: u32,
    f_bottom_up_when_linear: BOOL,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    dxgi_buffer::create_dxgi_surface_buffer(
        riid,
        punk_surface,
        u_subresource_index,
        f_bottom_up_when_linear,
        pp_buffer,
    )
}

pub unsafe extern "win64" fn MFCreateAsyncResult(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    async_work::create_async_result(punk_object, p_callback, punk_state, pp_async_result)
}

pub unsafe extern "win64" fn MFInvokeCallback(p_async_result: *mut c_void) -> HRESULT {
    async_work::invoke_callback(p_async_result)
}

// Forwarders from Wine 12.0-rc2 dlls/mfplat/mfplat.spec. RTWorkQ and
// Media Foundation must operate on the same work queue and callback state.
// @exports MFAddPeriodicCallback MFAllocateWorkQueueEx MFBeginRegisterWorkQueueWithMMCSSEx
// @exports MFBeginUnregisterWorkQueueWithMMCSS MFEndRegisterWorkQueueWithMMCSS
// @exports MFEndUnregisterWorkQueueWithMMCSS MFGetWorkQueueMMCSSClass MFGetWorkQueueMMCSSTaskId
// @exports MFGetWorkQueueMMCSSPriority MFLockPlatform MFLockSharedWorkQueue MFPutWaitingWorkItem
// @exports MFRegisterPlatformWithMMCSS MFRemovePeriodicCallback MFUnregisterPlatformFromMMCSS MFUnlockPlatform
// @exports MFJoinWorkQueue MFUnjoinWorkQueue
pub use crate::misc::rtworkq::{
    RtwqAddPeriodicCallback as MFAddPeriodicCallback,
    RtwqAllocateWorkQueue as MFAllocateWorkQueueEx,
    RtwqBeginRegisterWorkQueueWithMMCSS as MFBeginRegisterWorkQueueWithMMCSSEx,
    RtwqBeginUnregisterWorkQueueWithMMCSS as MFBeginUnregisterWorkQueueWithMMCSS,
    RtwqEndRegisterWorkQueueWithMMCSS as MFEndRegisterWorkQueueWithMMCSS,
    RtwqEndUnregisterWorkQueueWithMMCSS as MFEndUnregisterWorkQueueWithMMCSS,
    RtwqGetWorkQueueMMCSSClass as MFGetWorkQueueMMCSSClass,
    RtwqGetWorkQueueMMCSSPriority as MFGetWorkQueueMMCSSPriority,
    RtwqGetWorkQueueMMCSSTaskId as MFGetWorkQueueMMCSSTaskId,
    RtwqJoinWorkQueue as MFJoinWorkQueue,
    RtwqLockPlatform as MFLockPlatform,
    RtwqLockSharedWorkQueue as MFLockSharedWorkQueue,
    RtwqPutWaitingWorkItem as MFPutWaitingWorkItem,
    RtwqRegisterPlatformWithMMCSS as MFRegisterPlatformWithMMCSS,
    RtwqRemovePeriodicCallback as MFRemovePeriodicCallback,
    RtwqUnjoinWorkQueue as MFUnjoinWorkQueue,
    RtwqUnlockPlatform as MFUnlockPlatform,
    RtwqUnregisterPlatformFromMMCSS as MFUnregisterPlatformFromMMCSS,
};

// Wine 12.0-rc2 dlls/mfplat/queue.c, Copyright 2019 Nikolay Sivov for
// CodeWeavers, LGPL-2.1-or-later. The legacy call defaults priority to zero.
pub unsafe extern "win64" fn MFBeginRegisterWorkQueueWithMMCSS(
    queue: u32,
    usage_class: *const u16,
    task_id: u32,
    callback: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    MFBeginRegisterWorkQueueWithMMCSSEx(queue, usage_class, task_id, 0, callback, state)
}

pub unsafe extern "win64" fn MFAllocateWorkQueue(pdw_work_queue: *mut u32) -> HRESULT {
    MFAllocateWorkQueueEx(0, pdw_work_queue)
}

pub unsafe extern "win64" fn MFAllocateSerialWorkQueue(
    dw_work_queue: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    async_work::allocate_serial_work_queue(dw_work_queue, pdw_work_queue)
}

pub unsafe extern "win64" fn MFLockWorkQueue(dw_work_queue: u32) -> HRESULT {
    crate::misc::rtworkq::RtwqLockWorkQueue(dw_work_queue)
}

pub unsafe extern "win64" fn MFUnlockWorkQueue(dw_work_queue: u32) -> HRESULT {
    crate::misc::rtworkq::RtwqUnlockWorkQueue(dw_work_queue)
}

pub unsafe extern "win64" fn MFPutWorkItem(
    dw_queue: u32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    async_work::put_work_item(dw_queue, p_callback, p_state)
}

pub unsafe extern "win64" fn MFPutWorkItem2(
    dw_queue: u32,
    l_priority: i32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    async_work::put_work_item2(dw_queue, l_priority, p_callback, p_state)
}

pub unsafe extern "win64" fn MFPutWorkItemEx(
    dw_queue: u32,
    p_result: *mut c_void,
) -> HRESULT {
    async_work::put_work_item_ex(dw_queue, p_result)
}

pub unsafe extern "win64" fn MFPutWorkItemEx2(
    dw_queue: u32,
    l_priority: i32,
    p_result: *mut c_void,
) -> HRESULT {
    async_work::put_work_item_ex2(dw_queue, l_priority, p_result)
}

pub unsafe extern "win64" fn MFScheduleWorkItem(
    p_callback: *mut c_void,
    p_state: *mut c_void,
    timeout: i64,
    p_key: *mut u64,
) -> HRESULT {
    async_work::schedule_work_item(p_callback, p_state, timeout, p_key)
}

pub unsafe extern "win64" fn MFScheduleWorkItemEx(
    p_result: *mut c_void,
    timeout: i64,
    p_key: *mut u64,
) -> HRESULT {
    async_work::schedule_work_item_ex(p_result, timeout, p_key)
}

pub unsafe extern "win64" fn MFCancelWorkItem(key: u64) -> HRESULT {
    crate::misc::rtworkq::RtwqCancelWorkItem(key)
}

pub unsafe extern "win64" fn MFGetTimerPeriodicity(pdw_periodicity: *mut u32) -> HRESULT {
    async_work::get_timer_periodicity(pdw_periodicity)
}

pub unsafe extern "win64" fn MFMapDXGIFormatToDX9Format(format: u32) -> u32 {
    format_helpers::map_dxgi_to_dx9(format)
}

pub unsafe extern "win64" fn MFMapDX9FormatToDXGIFormat(format: u32) -> u32 {
    format_helpers::map_dx9_to_dxgi(format)
}

pub unsafe extern "win64" fn MFGetStrideForBitmapInfoHeader(
    dw_format: u32,
    dw_width: u32,
    pl_stride: *mut i32,
) -> HRESULT {
    format_helpers::get_stride_for_bitmap_info_header(dw_format, dw_width, pl_stride)
}

pub unsafe extern "win64" fn MFCalculateImageSize(
    guid_subtype: *const Guid,
    un_width: u32,
    un_height: u32,
    pcb_image_size: *mut u32,
) -> HRESULT {
    format_helpers::calculate_image_size(guid_subtype, un_width, un_height, pcb_image_size)
}

pub unsafe extern "win64" fn MFGetPlaneSize(
    dw_format: u32,
    dw_width: u32,
    dw_height: u32,
    pdw_size: *mut u32,
) -> HRESULT {
    format_helpers::get_plane_size(dw_format, dw_width, dw_height, pdw_size)
}

pub unsafe extern "win64" fn MFCompareFullToPartialMediaType(
    p_mf_type_full: *mut c_void,
    p_mf_type_partial: *mut c_void,
) -> BOOL {
    format_helpers::compare_full_to_partial_media_type(p_mf_type_full, p_mf_type_partial)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromWaveFormatEx(
    p_mf_type: *mut c_void,
    p_wave_format: *const u8,
    cb_buf_size: u32,
) -> HRESULT {
    format_helpers::init_media_type_from_wave_format_ex(p_mf_type, p_wave_format, cb_buf_size)
}

pub unsafe extern "win64" fn MFCreateWaveFormatExFromMFMediaType(
    p_mf_type: *mut c_void,
    pp_wf: *mut *mut u8,
    pcb_size: *mut u32,
    flags: u32,
) -> HRESULT {
    format_helpers::create_wave_format_ex_from_media_type(p_mf_type, pp_wf, pcb_size, flags)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromVideoInfoHeader(
    p_mf_type: *mut c_void,
    p_vih: *const u8,
    cb_buf_size: u32,
    p_subtype: *const Guid,
) -> HRESULT {
    format_helpers::init_media_type_from_video_info_header(p_mf_type, p_vih, cb_buf_size, p_subtype)
}

pub unsafe extern "win64" fn MFInitMediaTypeFromVideoInfoHeader2(
    p_mf_type: *mut c_void,
    p_vih2: *const u8,
    cb_buf_size: u32,
    p_subtype: *const Guid,
) -> HRESULT {
    format_helpers::init_media_type_from_video_info_header2(
        p_mf_type,
        p_vih2,
        cb_buf_size,
        p_subtype,
    )
}

pub unsafe extern "win64" fn MFFrameRateToAverageTimePerFrame(
    un_numerator: u32,
    un_denominator: u32,
    pun_average_time_per_frame: *mut u64,
) -> HRESULT {
    format_helpers::frame_rate_to_avg_time_per_frame(
        un_numerator,
        un_denominator,
        pun_average_time_per_frame,
    )
}

pub unsafe extern "win64" fn MFAverageTimePerFrameToFrameRate(
    un_average_time_per_frame: u64,
    pun_numerator: *mut u32,
    pun_denominator: *mut u32,
) -> HRESULT {
    format_helpers::avg_time_per_frame_to_frame_rate(
        un_average_time_per_frame,
        pun_numerator,
        pun_denominator,
    )
}

pub unsafe extern "win64" fn MFllMulDiv(a: i64, b: i64, c: i64, d: i64) -> i64 {
    format_helpers::ll_mul_div(a, b, c, d)
}

pub unsafe extern "win64" fn MFCreateMediaEvent(
    met: u32,
    guid_extended_type: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    events::create_media_event(met, guid_extended_type, hr_status, pv_value, pp_event)
}

pub unsafe extern "win64" fn MFCreateEventQueue(
    pp_media_event_queue: *mut *mut c_void,
) -> HRESULT {
    events::create_event_queue(pp_media_event_queue)
}

pub unsafe extern "win64" fn MFCreateStreamDescriptor(
    dw_stream_identifier: u32,
    c_media_types: u32,
    ap_media_types: *const *mut c_void,
    pp_descriptor: *mut *mut c_void,
) -> HRESULT {
    descriptors::create_stream_descriptor(
        dw_stream_identifier,
        c_media_types,
        ap_media_types,
        pp_descriptor,
    )
}

pub unsafe extern "win64" fn MFCreatePresentationDescriptor(
    c_stream_descriptors: u32,
    ap_stream_descriptors: *const *mut c_void,
    pp_presentation_descriptor: *mut *mut c_void,
) -> HRESULT {
    descriptors::create_presentation_descriptor(
        c_stream_descriptors,
        ap_stream_descriptors,
        pp_presentation_descriptor,
    )
}

pub unsafe extern "win64" fn MFCreateTransformActivate(out: *mut *mut c_void) -> HRESULT {
    mft_enum::create_transform_activate(out)
}

/// Like MFTEnumEx, the by-value category GUID is passed indirectly on Win64.
pub unsafe extern "win64" fn MFTEnum2(
    category: *const Guid,
    flags: u32,
    input: *const mft_enum::MftRegisterTypeInfo,
    output: *const mft_enum::MftRegisterTypeInfo,
    attributes: *mut c_void,
    activations: *mut *mut *mut c_void,
    count: *mut u32,
) -> HRESULT {
    mft_enum::mft_enum2(category, flags, input, output, attributes, activations, count)
}

// Win64 passes the 16-byte CLSID and category GUID values indirectly.
pub unsafe extern "win64" fn MFTRegister(
    clsid: *const Guid,
    category: *const Guid,
    name: *const u16,
    flags: u32,
    input_count: u32,
    input: *const mft_enum::MftRegisterTypeInfo,
    output_count: u32,
    output: *const mft_enum::MftRegisterTypeInfo,
    attributes: *mut c_void,
) -> HRESULT {
    mft_enum::mft_register(
        clsid, category, name, flags, input_count, input, output_count, output, attributes,
    )
}

pub unsafe extern "win64" fn MFTUnregister(clsid: *const Guid) -> HRESULT {
    mft_enum::mft_unregister(clsid)
}

pub unsafe extern "win64" fn MFTGetInfo(
    clsid: *const Guid,
    name: *mut *mut u16,
    input: *mut *mut mft_enum::MftRegisterTypeInfo,
    input_count: *mut u32,
    output: *mut *mut mft_enum::MftRegisterTypeInfo,
    output_count: *mut u32,
    attributes: *mut *mut c_void,
) -> HRESULT {
    mft_enum::mft_get_info(clsid, name, input, input_count, output, output_count, attributes)
}

pub unsafe extern "win64" fn MFTEnum(
    category: *const Guid,
    flags: u32,
    input: *const mft_enum::MftRegisterTypeInfo,
    output: *const mft_enum::MftRegisterTypeInfo,
    attributes: *mut c_void,
    clsids: *mut *mut Guid,
    count: *mut u32,
) -> HRESULT {
    mft_enum::mft_enum(category, flags, input, output, attributes, clsids, count)
}

pub unsafe extern "win64" fn MFGetPluginControl(control: *mut *mut c_void) -> HRESULT {
    mft_enum::get_plugin_control(control)
}

/// `HRESULT MFTEnumEx(GUID guidCategory, UINT32 Flags, const MFT_REGISTER_TYPE_INFO *pInputType, const MFT_REGISTER_TYPE_INFO *pOutputType, IMFActivate ***pppMFTActivate, UINT32 *pnumMFTActivate)`.
///
/// Win64 passes the 16-byte `GUID guidCategory` by hidden pointer in `RCX`; typing the first
/// parameter as `*const Guid` keeps `RCX -> x0` aligned 1:1 on AAPCS64 without splitting across `x0..x1`.
pub unsafe extern "win64" fn MFTEnumEx(
    guid_category: *const Guid,
    flags: u32,
    p_input_type: *const mft_enum::MftRegisterTypeInfo,
    p_output_type: *const mft_enum::MftRegisterTypeInfo,
    ppp_mft_activate: *mut *mut *mut c_void,
    pnum_mft_activate: *mut u32,
) -> HRESULT {
    mft_enum::mft_enum_ex(
        guid_category,
        flags,
        p_input_type,
        p_output_type,
        ppp_mft_activate,
        pnum_mft_activate,
    )
}

pub unsafe extern "win64" fn MFTRegisterLocal(
    p_class_factory: *mut c_void,
    guid_category: *const Guid,
    psz_name: *const u16,
    flags: u32,
    c_input_types: u32,
    p_input_types: *const mft_enum::MftRegisterTypeInfo,
    c_output_types: u32,
    p_output_types: *const mft_enum::MftRegisterTypeInfo,
) -> HRESULT {
    mft_enum::mft_register_local(
        p_class_factory,
        std::ptr::null(),
        guid_category,
        psz_name,
        flags,
        c_input_types,
        p_input_types,
        c_output_types,
        p_output_types,
    )
}

pub unsafe extern "win64" fn MFTRegisterLocalByCLSID(
    clsid: *const Guid,
    category: *const Guid,
    name: *const u16,
    flags: u32,
    input_count: u32,
    input: *const mft_enum::MftRegisterTypeInfo,
    output_count: u32,
    output: *const mft_enum::MftRegisterTypeInfo,
) -> HRESULT {
    mft_enum::mft_register_local(
        std::ptr::null_mut(),
        clsid,
        category,
        name,
        flags,
        input_count,
        input,
        output_count,
        output,
    )
}

/// Win64 passes a by-value CLSID as a pointer to a temporary.
pub unsafe extern "win64" fn MFTUnregisterLocalByCLSID(clsid: *const Guid) -> HRESULT {
    let Some(clsid) = crate::com::read_guid(clsid) else {
        return crate::types::E_POINTER;
    };
    mft_enum::mft_unregister_local_by_clsid(clsid)
}

pub unsafe extern "win64" fn MFTUnregisterLocal(p_class_factory: *mut c_void) -> HRESULT {
    mft_enum::mft_unregister_local(p_class_factory)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests;
