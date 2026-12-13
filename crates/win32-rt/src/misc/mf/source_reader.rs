//! `IMFSourceReader` / `IMFSourceReaderEx` COM implementation (Media Foundation ReadWrite).
//!
//! Based on Wine 11.23 `dlls/mfreadwrite/reader.c` (LGPL-2.1-or-later).
//!
//! Implements:
//! - Stream selection (`MF_SOURCE_READER_ALL_STREAMS`, `MF_SOURCE_READER_FIRST_VIDEO_STREAM`,
//!   `MF_SOURCE_READER_FIRST_AUDIO_STREAM`, `MF_SOURCE_READER_ANY_STREAM` timestamp-ordered
//!   arbitration, invalid index -> `MF_E_INVALIDSTREAMNUMBER`, deselected -> `MF_E_INVALIDREQUEST`).
//! - MFT transform chains (`SetCurrentMediaType` with `MFTEnumEx` codec/converter lookup,
//!   `AddTransformForStream`, `RemoveAllTransformsForStream`, `GetTransformForStream`,
//!   `SetNativeMediaType`).
//! - EOS MFT draining (`MFT_MESSAGE_NOTIFY_END_OF_STREAM` + `MFT_MESSAGE_COMMAND_DRAIN`,
//!   draining buffered frames one-by-one across chained MFTs before signaling
//!   `MF_SOURCE_READERF_ENDOFSTREAM`).
//! - `Flush` and `SetCurrentPosition` state transitions (index validation prior to setting
//!   flushing state, clearing EOS/queued responses/MFT states, `MFT_MESSAGE_COMMAND_FLUSH`).
//! - Media type & stream event propagation (`MF_SOURCE_READERF_STREAMTICK`,
//!   `MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED`, `MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED`).
//! - Asynchronous mode via `MF_SOURCE_READER_ASYNC_CALLBACK` (`IMFSourceReaderCallback::OnReadSample`,
//!   `OnFlush`, `OnEvent`) serialized on `MFAllocateSerialWorkQueue`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, warn_qi_failed_once, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::mfplat::format_helpers::{
    MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_CHROMA_SITING, MF_MT_VIDEO_LIGHTING,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_VIDEO_ROTATION, MF_MT_YUV_MATRIX,
};
use crate::misc::mfplat::mft_enum::{MftRegisterTypeInfo, MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SYNCMFT};
use crate::misc::mfplat::{
    MFAllocateSerialWorkQueue, MFCompareFullToPartialMediaType, MFCreateAlignedMemoryBuffer,
    MFCreateAttributes, MFCreateMediaType, MFCreateSample, MFPutWorkItem, MFTEnumEx,
    MFUnlockWorkQueue, IID_IMFActivate, IID_IMFAttributes, IID_IMFAsyncCallback,
    IID_IMFGetService, IID_IMFMediaType, IID_IMFSample, MFASYNC_CALLBACK_QUEUE_MULTITHREADED,
    MF_E_INVALIDINDEX, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER,
    MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_FIXED_SIZE_SAMPLES,
    MF_MT_SUBTYPE,
};
use crate::misc::ole32::{CoTaskMemFree, PropVariantClear, PropVariantCopy};
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_FALSE, S_OK, TRUE};

use super::{
    IID_IMFMediaSource, IID_IMFMediaStream, ME_END_OF_STREAM, ME_MEDIA_SAMPLE, ME_NEW_STREAM,
    ME_SOURCE_PAUSED, ME_SOURCE_STOPPED, ME_STREAM_STOPPED,
};

// ============================================================================
// Constants, IIDs, Attribute GUIDs & Wire Structures (mfreadwrite.idl / mftransform.idl)
// ============================================================================

pub const MF_SOURCE_READER_INVALID_STREAM_INDEX: u32 = 0xFFFF_FFFF;
pub const MF_SOURCE_READER_ALL_STREAMS: u32 = 0xFFFF_FFFE;
pub const MF_SOURCE_READER_ANY_STREAM: u32 = 0xFFFF_FFFE;
pub const MF_SOURCE_READER_FIRST_AUDIO_STREAM: u32 = 0xFFFF_FFFD;
pub const MF_SOURCE_READER_FIRST_VIDEO_STREAM: u32 = 0xFFFF_FFFC;
pub const MF_SOURCE_READER_MEDIASOURCE: u32 = 0xFFFF_FFFF;
pub const MF_SOURCE_READER_CURRENT_TYPE_INDEX: u32 = 0xFFFF_FFFF;

pub const MF_SOURCE_READER_CONTROLF_DRAIN: u32 = 0x0000_0001;

pub const MF_SOURCE_READERF_ERROR: u32 = 0x0000_0001;
pub const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x0000_0002;
pub const MF_SOURCE_READERF_NEWSTREAM: u32 = 0x0000_0004;
pub const MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED: u32 = 0x0000_0010;
pub const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x0000_0020;
pub const MF_SOURCE_READERF_STREAMTICK: u32 = 0x0000_0100;
pub const MF_SOURCE_READERF_ALLEFFECTSREMOVED: u32 = 0x0000_0200;

pub const MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED: HRESULT = 0xC00D_3E9Cu32 as HRESULT;
pub const MF_E_TOPO_CODEC_NOT_FOUND: HRESULT = 0xC00D_5212u32 as HRESULT;
pub const MF_E_TRANSFORM_TYPE_NOT_SET: HRESULT = 0xC00D_6D60u32 as HRESULT;
pub const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D_6D61u32 as HRESULT;
pub const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72u32 as HRESULT;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

pub const MFMEDIASOURCE_CAN_SEEK: u32 = 0x0000_0002;

// MediaEventType values not yet exported by mf.rs
pub const ME_EXTENDED_TYPE: u32 = 2;
pub const ME_BUFFERING_STARTED: u32 = 122;
pub const ME_BUFFERING_STOPPED: u32 = 123;
pub const ME_CONNECT_START: u32 = 124;
pub const ME_CONNECT_END: u32 = 125;
pub const ME_SOURCE_STARTED: u32 = 201;
pub const ME_STREAM_STARTED: u32 = 202;
pub const ME_SOURCE_SEEKED: u32 = 203;
pub const ME_STREAM_SEEKED: u32 = 204;
pub const ME_STREAM_TICK: u32 = 214;
pub const ME_STREAM_FORMAT_CHANGED: u32 = 216;
pub const ME_SOURCE_CHARACTERISTICS_CHANGED: u32 = 219;
pub const ME_SOURCE_METADATA_CHANGED: u32 = 221;
pub const ME_CONTENT_PROTECTION_METADATA: u32 = 900;
pub const ME_DEVICE_THERMAL_STATE_CHANGED: u32 = 950;

// MFT_MESSAGE_TYPE values (mftransform.idl)
pub const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
pub const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
pub const MFT_MESSAGE_SET_D3D_MANAGER: u32 = 0x0000_0002;
pub const MFT_MESSAGE_NOTIFY_END_OF_STREAM: u32 = 0x1000_0002;
pub const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

// MFT_OUTPUT_STREAM_INFO flags
pub const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x0000_0100;
pub const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x0000_0200;

// MFT categories (mfapi.h)
pub const MFT_CATEGORY_VIDEO_DECODER: Guid = guid("d6c02d4b-6833-45b4-971a-05a4b04bab91");
pub const MFT_CATEGORY_VIDEO_PROCESSOR: Guid = guid("302ea3fc-aa5f-47f9-9f7a-c2188bb16302");
pub const MFT_CATEGORY_AUDIO_DECODER: Guid = guid("9ea73fb4-ef7a-4559-8d5d-719d8f0426c7");
pub const MFT_CATEGORY_AUDIO_EFFECT: Guid = guid("11064c48-3648-4ed0-932e-05ce8ac811b7");
pub const MFT_CATEGORY_OTHER: Guid = guid("90175d57-b7ea-4901-aeb3-933a8747756f");

// Interface IDs (mfreadwrite.idl / mftransform.idl)
pub const IID_IMFSourceReader: Guid = guid("70ae66f2-c809-4e4f-8915-bdcb406b7993");
pub const IID_IMFSourceReaderEx: Guid = guid("7b981cf0-560e-4116-9875-b099895f23d7");
pub const IID_IMFSourceReaderCallback: Guid = guid("deec8d99-fa1d-4d82-84c2-2c8969944867");
pub const IID_IMFTransform: Guid = guid("bf94c121-5b05-4e6f-8000-ba598961414d");

// Source Reader Attribute GUIDs (mfreadwrite.idl)
pub const MF_READWRITE_DISABLE_CONVERTERS: Guid = guid("98d5b065-1374-4847-8d5d-31520fee7156");
pub const MF_SOURCE_READER_ASYNC_CALLBACK: Guid = guid("1e3dbeac-bb43-4c35-b507-cd644464c965");
pub const MF_SOURCE_READER_D3D_MANAGER: Guid = guid("ec822da2-e1e9-4b29-a0d8-563c719f5269");
pub const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: Guid =
    guid("fb394f3d-ccf1-42ee-bbb3-f9b845d5681d");
pub const MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING: Guid =
    guid("0f81da2c-b537-4672-a8b2-a681b17307a3");
pub const MF_SOURCE_READER_MEDIASOURCE_CHARACTERISTICS: Guid =
    guid("6d23f5c8-c5d7-4a9b-9971-5d11f8bca880");
pub const MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN: Guid =
    guid("56b67165-219e-456d-a22e-2d3004c7fe56");
pub const MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT: Guid = guid("851745d5-c3d6-476d-9527-498ef2d10d18");

const VT_EMPTY: u16 = 0;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UNKNOWN: u16 = 13;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MftOutputStreamInfo {
    pub dw_flags: u32,
    pub cb_size: u32,
    pub cb_alignment: u32,
}
const _: () = assert!(std::mem::size_of::<MftOutputStreamInfo>() == 12);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MftOutputDataBuffer {
    pub dw_stream_id: u32,
    pub _pad0: u32,
    pub p_sample: *mut c_void,
    pub dw_status: u32,
    pub _pad1: u32,
    pub p_events: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<MftOutputDataBuffer>() == 32);

// ============================================================================
// COM Helper Wrappers
// ============================================================================

#[inline]
unsafe fn com_call_4(
    obj: *mut c_void,
    slot: usize,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
) -> HRESULT {
    match com_call_slot_raw(obj, slot, &[a0, a1, a2, a3]) {
        Some(v) => v as u32 as HRESULT,
        None => E_UNEXPECTED,
    }
}

unsafe fn invoke_reader_on_read_sample(
    cb: *mut c_void,
    hr: HRESULT,
    stream_index: u32,
    stream_flags: u32,
    timestamp: i64,
    sample: *mut c_void,
) {
    let _ = com_call_slot_raw(
        cb,
        3,
        &[
            hr as u32 as u64,
            stream_index as u64,
            stream_flags as u64,
            timestamp as u64,
            sample as usize as u64,
        ],
    );
}

unsafe fn invoke_reader_on_flush(cb: *mut c_void, stream_index: u32) {
    let _ = com_call_slot(cb, 4, stream_index as u64, 0, 0);
}

unsafe fn invoke_reader_on_event(cb: *mut c_void, stream_index: u32, event: *mut c_void) {
    let _ = com_call_slot(cb, 5, stream_index as u64, event as usize as u64, 0);
}

unsafe fn media_event_get_type(event: *mut c_void) -> u32 {
    let mut met: u32 = 0;
    let _ = com_call_slot(event, 33, (&mut met as *mut u32) as u64, 0, 0);
    met
}

unsafe fn media_event_get_value(event: *mut c_void, pv: *mut u8) -> HRESULT {
    com_call_slot(event, 36, pv as u64, 0, 0)
}

unsafe fn media_event_get_object(
    event: *mut c_void,
    riid: &Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    let mut pv = [0u8; 24];
    let hr = media_event_get_value(event, pv.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let vt = u16::from_le_bytes([pv[0], pv[1]]);
    let qhr = if vt == VT_UNKNOWN {
        let unk = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *mut c_void;
        if unk.is_null() {
            E_UNEXPECTED
        } else {
            com_call_qi(unk, riid, out)
        }
    } else {
        E_UNEXPECTED
    };
    PropVariantClear(pv.as_mut_ptr());
    qhr
}

unsafe fn media_stream_get_id(stream: *mut c_void, out_id: *mut u32) -> HRESULT {
    let mut sd: *mut c_void = std::ptr::null_mut();
    // IMFMediaStream::GetStreamDescriptor = slot 8
    let hr = com_call_slot(stream, 8, (&mut sd as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    // IMFStreamDescriptor::GetStreamIdentifier = slot 33
    let hr2 = com_call_slot(sd, 33, out_id as u64, 0, 0);
    com_call_release(sd);
    hr2
}

unsafe fn pd_get_stream_type_handler(
    pd: *mut c_void,
    index: u32,
    out_handler: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_handler);
    let mut selected: BOOL = FALSE;
    let mut sd: *mut c_void = std::ptr::null_mut();
    // IMFPresentationDescriptor::GetStreamDescriptorByIndex = slot 34
    let hr = com_call_slot(
        pd,
        34,
        index as u64,
        (&mut selected as *mut BOOL) as u64,
        (&mut sd as *mut *mut c_void) as u64,
    );
    if hr < 0 {
        return hr;
    }
    // IMFStreamDescriptor::GetMediaTypeHandler = slot 34
    let hr2 = com_call_slot(sd, 34, out_handler as u64, 0, 0);
    com_call_release(sd);
    hr2
}

pub(super) unsafe fn clone_media_type(src: *mut c_void) -> Result<*mut c_void, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut dst);
    if hr < 0 {
        return Err(hr);
    }
    // IMFAttributes::CopyAllItems = slot 32
    let hr = com_call_slot(src, 32, dst as usize as u64, 0, 0);
    if hr < 0 {
        com_call_release(dst);
        return Err(hr);
    }
    Ok(dst)
}

unsafe fn try_copy_attr(dst: *mut c_void, src: *mut c_void, key: &Guid) {
    // Check if dst already has key (IMFAttributes::GetItem(key, NULL) = slot 3)
    if com_call_slot(dst, 3, (key as *const Guid) as u64, 0, 0) >= 0 {
        return;
    }
    let mut pv = [0u8; 24];
    if com_call_slot(
        src,
        3,
        (key as *const Guid) as u64,
        pv.as_mut_ptr() as u64,
        0,
    ) >= 0
    {
        // IMFAttributes::SetItem = slot 18
        let _ = com_call_slot(
            dst,
            18,
            (key as *const Guid) as u64,
            pv.as_ptr() as u64,
            0,
        );
        PropVariantClear(pv.as_mut_ptr());
    }
}

/// Propagates common video/audio attributes from `src_type` into `dst_type` when absent.
/// Wine 12.0-rc2 `dlls/mfreadwrite/reader.c` (Copyright 2014 Austin English)
/// and `dlls/mf/topology_loader.c` (Copyright 2017 Nikolay Sivov), LGPL-2.1-or-later.
/// A decoder can change block layout, byte rate, valid bits and channel mask.
/// Leave these format-specific values to the negotiated output type.
pub(super) unsafe fn update_media_type_from_upstream(
    dst_type: *mut c_void,
    src_type: *mut c_void,
    advanced: bool,
) {
    const COMMON_ATTRS: &[Guid] = &[
        MF_MT_FRAME_SIZE,
        MF_MT_FRAME_RATE,
        MF_MT_VIDEO_ROTATION,
        MF_MT_FIXED_SIZE_SAMPLES,
        MF_MT_PIXEL_ASPECT_RATIO,
        MF_MT_ALL_SAMPLES_INDEPENDENT,
        MF_MT_MINIMUM_DISPLAY_APERTURE,
        MF_MT_VIDEO_CHROMA_SITING,
        MF_MT_INTERLACE_MODE,
        MF_MT_TRANSFER_FUNCTION,
        MF_MT_VIDEO_PRIMARIES,
        MF_MT_YUV_MATRIX,
        MF_MT_VIDEO_LIGHTING,
        MF_MT_VIDEO_NOMINAL_RANGE,
        MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_BITS_PER_SAMPLE,
        MF_MT_AUDIO_SAMPLES_PER_SECOND,
    ];
    for key in COMMON_ATTRS {
        try_copy_attr(dst_type, src_type, key);
    }
    if !advanced {
        try_copy_attr(dst_type, src_type, &MF_MT_DEFAULT_STRIDE);
    }
}

pub(crate) unsafe fn allocate_stream_sample(info: &MftOutputStreamInfo) -> Result<*mut c_void, HRESULT> {
    let mut sample: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateSample(&mut sample);
    if hr < 0 {
        return Err(hr);
    }
    let mut buffer: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAlignedMemoryBuffer(info.cb_size.max(64), info.cb_alignment, &mut buffer);
    if hr < 0 {
        com_call_release(sample);
        return Err(hr);
    }
    // IMFSample::AddBuffer = slot 42
    let hr = com_call_slot(sample, 42, buffer as usize as u64, 0, 0);
    com_call_release(buffer);
    if hr < 0 {
        com_call_release(sample);
        return Err(hr);
    }
    Ok(sample)
}

// ============================================================================
// Internal State
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceState {
    Stopped,
    Starting,
    Started,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamState {
    Ready,
    Eos,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransformState {
    Ready,
    Draining,
    Drained,
}

struct TransformEntry {
    /// AddRef'd `IMFTransform*`.
    transform: usize,
    category: Guid,
    state: TransformState,
    pending_flags: u32,
    hidden: bool,
    min_buffer_size: u32,
    attrs_initialized: bool,
}

impl Drop for TransformEntry {
    fn drop(&mut self) {
        if self.transform != 0 {
            let p = std::mem::replace(&mut self.transform, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

struct StreamResponse {
    status: HRESULT,
    stream_index: u32,
    stream_flags: u32,
    timestamp: i64,
    /// AddRef'd `IMFSample*` (0 if none).
    sample: usize,
}

impl Drop for StreamResponse {
    fn drop(&mut self) {
        if self.sample != 0 {
            let p = std::mem::replace(&mut self.sample, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

struct MediaStreamEntry {
    id: u32,
    /// AddRef'd `IMFMediaStream*` (0 until `MENewStream` arrives).
    stream: usize,
    /// AddRef'd `IMFMediaType*` representing current output type.
    current_type: usize,
    /// AddRef'd `IMFTransform*` exposed by `GetServiceForStream`.
    transform_service: usize,
    transforms: Vec<TransformEntry>,
    state: StreamState,
    sample_requested: bool,
    processing_sample: bool,
    stopped: bool,
    requests: u32,
    last_sample_ts: i64,
    /// Pending format-change flags (e.g. from `MEStreamFormatChanged`) to attach to next sample.
    pending_stream_flags: u32,
}

impl Drop for MediaStreamEntry {
    fn drop(&mut self) {
        self.transforms.clear();
        if self.transform_service != 0 {
            let p = std::mem::replace(&mut self.transform_service, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.current_type != 0 {
            let p = std::mem::replace(&mut self.current_type, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.stream != 0 {
            let p = std::mem::replace(&mut self.stream, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

struct ReaderState {
    source_state: SourceState,
    seeking: bool,
    flushing: bool,
    closing: bool,
    streams: Vec<MediaStreamEntry>,
    responses: VecDeque<StreamResponse>,
    source_start_hr: HRESULT,
}

struct SourceReaderInner {
    /// AddRef'd `IMFMediaSource*`.
    source: usize,
    /// AddRef'd `IMFPresentationDescriptor*`.
    descriptor: usize,
    /// AddRef'd `IMFAttributes*` (always non-zero).
    attributes: usize,
    /// Optional AddRef'd `IMFSourceReaderCallback*` (0 for synchronous mode).
    async_callback: usize,
    /// Optional AddRef'd `IUnknown*` D3D/DXGI device manager.
    device_manager: usize,
    /// Serial work queue ID for async callbacks/commands (0 if none).
    serial_queue: u32,
    first_video_stream_index: u32,
    first_audio_stream_index: u32,
    shutdown_on_release: bool,
    disable_converters: bool,
    advanced_video_processing: bool,
    state: Mutex<ReaderState>,
    /// Per-reader serialization lock for `IMFTransform` calls (never held simultaneously
    /// with `state` across external COM invocations).
    transform_lock: Mutex<()>,
    sample_cv: Condvar,
    state_cv: Condvar,
}

impl Drop for SourceReaderInner {
    fn drop(&mut self) {
        // Release streams & responses outside the state mutex.
        let (old_responses, old_streams) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut st.responses),
                std::mem::take(&mut st.streams),
            )
        };
        drop(old_responses);
        drop(old_streams);
        if self.serial_queue != 0 {
            let q = std::mem::replace(&mut self.serial_queue, 0);
            unsafe {
                let _ = MFUnlockWorkQueue(q);
            }
        }
        if self.async_callback != 0 {
            let p = std::mem::replace(&mut self.async_callback, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.device_manager != 0 {
            let p = std::mem::replace(&mut self.device_manager, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.attributes != 0 {
            let p = std::mem::replace(&mut self.attributes, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.descriptor != 0 {
            let p = std::mem::replace(&mut self.descriptor, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.source != 0 {
            let p = std::mem::replace(&mut self.source, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

// ============================================================================
// Async Command State Object (IUnknown passed via MFPutWorkItem)
// ============================================================================

enum AsyncOp {
    Read {
        stream_index: u32,
        flags: u32,
    },
    Seek {
        format: Guid,
        position: [u8; 24],
    },
    SampleReady {
        stream_index: u32,
    },
    Flush {
        stream_index: u32,
    },
}

impl Drop for AsyncOp {
    fn drop(&mut self) {
        if let AsyncOp::Seek { position, .. } = self {
            unsafe {
                PropVariantClear(position.as_mut_ptr());
            }
        }
    }
}

#[repr(C)]
struct AsyncCmdObj {
    vtbl: *const usize,
    refs: AtomicU32,
    op: AsyncOp,
}

unsafe extern "win64" fn async_cmd_qi(
    this: usize,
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
    if iid == IID_IUnknown {
        let obj = &*(this as *const AsyncCmdObj);
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn async_cmd_add_ref(this: usize) -> u32 {
    let obj = &*(this as *const AsyncCmdObj);
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_cmd_release(this: usize) -> u32 {
    let obj = &*(this as *const AsyncCmdObj);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut AsyncCmdObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

fn async_cmd_vtable() -> &'static [usize; 3] {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            async_cmd_qi as *const () as usize,
            async_cmd_add_ref as *const () as usize,
            async_cmd_release as *const () as usize,
        ])
    })
}

fn create_async_cmd(op: AsyncOp) -> *mut c_void {
    Box::into_raw(Box::new(AsyncCmdObj {
        vtbl: async_cmd_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        op,
    })) as *mut c_void
}

// ============================================================================
// Internal IMFAsyncCallback Helpers (Source Events, Stream Events, Async Commands)
// ============================================================================

#[derive(Clone, Copy)]
enum CallbackKind {
    SourceEvents,
    StreamEvents,
    AsyncCommands,
}

#[repr(C)]
struct ReaderCallbackObj {
    vtbl: *const usize,
    refs: AtomicU32,
    kind: CallbackKind,
    inner: Arc<SourceReaderInner>,
}

unsafe extern "win64" fn reader_cb_qi(
    this: usize,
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
    if iid == IID_IUnknown || iid == IID_IMFAsyncCallback {
        let obj = &*(this as *const ReaderCallbackObj);
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn reader_cb_add_ref(this: usize) -> u32 {
    let obj = &*(this as *const ReaderCallbackObj);
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn reader_cb_release(this: usize) -> u32 {
    let obj = &*(this as *const ReaderCallbackObj);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut ReaderCallbackObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn reader_cb_get_parameters(
    _this: usize,
    pdw_flags: *mut u32,
    pdw_queue: *mut u32,
) -> HRESULT {
    if !pdw_flags.is_null() {
        std::ptr::write_unaligned(pdw_flags, 0);
    }
    if !pdw_queue.is_null() {
        std::ptr::write_unaligned(pdw_queue, MFASYNC_CALLBACK_QUEUE_MULTITHREADED);
    }
    S_OK
}

unsafe extern "win64" fn reader_cb_invoke(this: usize, result: *mut c_void) -> HRESULT {
    let obj = &*(this as *const ReaderCallbackObj);
    let inner = Arc::clone(&obj.inner);
    match obj.kind {
        CallbackKind::SourceEvents => handle_source_event_invoke(&inner, this as *mut c_void, result),
        CallbackKind::StreamEvents => handle_stream_event_invoke(&inner, this as *mut c_void, result),
        CallbackKind::AsyncCommands => handle_async_command_invoke(&inner, result),
    }
}

fn reader_cb_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            reader_cb_qi as *const () as usize,
            reader_cb_add_ref as *const () as usize,
            reader_cb_release as *const () as usize,
            reader_cb_get_parameters as *const () as usize,
            reader_cb_invoke as *const () as usize,
        ])
    })
}

fn create_reader_callback(kind: CallbackKind, inner: &Arc<SourceReaderInner>) -> *mut c_void {
    Box::into_raw(Box::new(ReaderCallbackObj {
        vtbl: reader_cb_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        kind,
        inner: Arc::clone(inner),
    })) as *mut c_void
}

// ============================================================================
// Core Source Reader State Machine
// ============================================================================

impl SourceReaderInner {
    fn resolve_single_stream_index(&self, index: u32, stream_count: usize) -> Result<usize, HRESULT> {
        let resolved = match index {
            MF_SOURCE_READER_FIRST_VIDEO_STREAM => self.first_video_stream_index,
            MF_SOURCE_READER_FIRST_AUDIO_STREAM => self.first_audio_stream_index,
            other => other,
        };
        if (resolved as usize) < stream_count {
            Ok(resolved as usize)
        } else {
            Err(MF_E_INVALIDSTREAMNUMBER)
        }
    }

    unsafe fn get_stream_selection_raw(&self, index: u32) -> Result<bool, HRESULT> {
        let mut selected: BOOL = FALSE;
        let mut sd: *mut c_void = std::ptr::null_mut();
        // IMFPresentationDescriptor::GetStreamDescriptorByIndex = slot 34
        let hr = com_call_slot(
            self.descriptor as *mut c_void,
            34,
            index as u64,
            (&mut selected as *mut BOOL) as u64,
            (&mut sd as *mut *mut c_void) as u64,
        );
        if hr < 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER);
        }
        if !sd.is_null() {
            com_call_release(sd);
        }
        Ok(selected != FALSE)
    }

    unsafe fn get_next_selected_stream(&self, st: &ReaderState) -> Result<usize, HRESULT> {
        let mut first_selected: Option<usize> = None;
        let mut best_stream: Option<usize> = None;
        let mut min_ts = i64::MAX;

        for (i, stream) in st.streams.iter().enumerate() {
            let selected = self.get_stream_selection_raw(i as u32).unwrap_or(false);
            if !selected {
                continue;
            }
            if first_selected.is_none() {
                first_selected = Some(i);
            }
            let has_responses = st.responses.iter().any(|r| r.stream_index == i as u32);
            let has_undrained_transforms = stream
                .transforms
                .iter()
                .any(|t| t.state != TransformState::Drained);
            let stream_drained =
                stream.state == StreamState::Eos && !has_responses && !has_undrained_transforms;
            if !stream_drained && stream.last_sample_ts < min_ts {
                min_ts = stream.last_sample_ts;
                best_stream = Some(i);
            }
        }

        match (best_stream, first_selected) {
            (Some(idx), _) => Ok(idx),
            (None, Some(idx)) => Ok(idx),
            (None, None) => Err(MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED),
        }
    }

    unsafe fn get_stream_read_index(&self, st: &ReaderState, index: u32) -> Result<usize, HRESULT> {
        if index == MF_SOURCE_READER_ANY_STREAM {
            return self.get_next_selected_stream(st);
        }
        let idx = self.resolve_single_stream_index(index, st.streams.len())?;
        if !self.get_stream_selection_raw(idx as u32)? {
            return Err(MF_E_INVALIDREQUEST);
        }
        Ok(idx)
    }

    /// Queue a completed response for `stream_index` (takes ownership of one ref to `sample` if non-null).
    /// When `notify_async` is true and a request was pending in async mode, dispatches `SampleReady`.
    unsafe fn queue_response(
        self: &Arc<Self>,
        st: &mut ReaderState,
        stream_index: u32,
        status: HRESULT,
        mut stream_flags: u32,
        timestamp: i64,
        sample: *mut c_void,
        notify_async: bool,
    ) {
        let had_request = if let Some(stream) = st.streams.get_mut(stream_index as usize) {
            if !sample.is_null() {
                stream.last_sample_ts = timestamp;
            }
            if stream.pending_stream_flags != 0 {
                stream_flags |= stream.pending_stream_flags;
                stream.pending_stream_flags = 0;
            }
            if stream.requests > 0 {
                stream.requests -= 1;
                true
            } else {
                false
            }
        } else {
            false
        };
        if !sample.is_null() {
            com_call_add_ref(sample);
        }
        st.responses.push_back(StreamResponse {
            status,
            stream_index,
            stream_flags,
            timestamp,
            sample: sample as usize,
        });

        if self.async_callback != 0 && self.serial_queue != 0 {
            if notify_async && had_request {
                let cmd = create_async_cmd(AsyncOp::SampleReady { stream_index });
                let cb = create_reader_callback(CallbackKind::AsyncCommands, self);
                let _ = MFPutWorkItem(self.serial_queue, cb, cmd);
                com_call_release(cb);
                com_call_release(cmd);
            }
        } else {
            self.sample_cv.notify_all();
        }
    }

    fn pop_response_for_stream(st: &mut ReaderState, stream_index: Option<u32>) -> Option<StreamResponse> {
        if let Some(idx) = stream_index {
            let pos = st.responses.iter().position(|r| r.stream_index == idx)?;
            st.responses.remove(pos)
        } else {
            st.responses.pop_front()
        }
    }

    fn has_response_for_stream(st: &ReaderState, stream_index: u32) -> bool {
        st.responses.iter().any(|r| r.stream_index == stream_index)
    }

    /// Ensure the underlying `IMFMediaSource` is started; never holds `state` lock across `Start()`.
    unsafe fn ensure_source_started(self: &Arc<Self>) -> HRESULT {
        loop {
            let should_start = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.closing {
                    return MF_E_INVALIDREQUEST;
                }
                match st.source_state {
                    SourceState::Started => return S_OK,
                    SourceState::Starting => {
                        st = self.state_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        if st.source_state == SourceState::Started {
                            return S_OK;
                        }
                        if st.source_start_hr < 0 {
                            return st.source_start_hr;
                        }
                        continue;
                    }
                    SourceState::Stopped => {
                        st.source_state = SourceState::Starting;
                        st.source_start_hr = S_OK;
                        true
                    }
                }
            };
            if should_start {
                let mut vt_empty = [0u8; 24];
                vt_empty[0..2].copy_from_slice(&VT_EMPTY.to_le_bytes());
                let guid_null = Guid::ZERO;
                // IMFMediaSource::Start = slot 9
                let hr = com_call_slot(
                    self.source as *mut c_void,
                    9,
                    self.descriptor as u64,
                    (&guid_null as *const Guid) as u64,
                    vt_empty.as_ptr() as u64,
                );
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if hr < 0 {
                    st.source_state = SourceState::Stopped;
                    st.source_start_hr = hr;
                    self.state_cv.notify_all();
                    return hr;
                }
                while st.source_state == SourceState::Starting && !st.closing {
                    st = self.state_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
                return if st.source_state == SourceState::Started {
                    S_OK
                } else if st.source_start_hr < 0 {
                    st.source_start_hr
                } else {
                    MF_E_INVALIDREQUEST
                };
            }
        }
    }

    /// Issue `IMFMediaStream::RequestSample(NULL)` if a stream object is attached and not already pending.
    /// Never holds `state` lock during the COM call.
    unsafe fn request_sample_unlocked(self: &Arc<Self>, stream_index: usize) -> HRESULT {
        let stream_ptr = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = st.streams.get_mut(stream_index) else {
                return MF_E_INVALIDSTREAMNUMBER;
            };
            if stream.stream == 0 || stream.sample_requested || stream.state == StreamState::Eos {
                return S_OK;
            }
            stream.sample_requested = true;
            com_call_add_ref(stream.stream as *mut c_void);
            stream.stream as *mut c_void
        };

        // IMFMediaStream::RequestSample = slot 9
        let hr = com_call_slot(stream_ptr, 9, 0, 0, 0);
        com_call_release(stream_ptr);
        if hr < 0 {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(stream) = st.streams.get_mut(stream_index) {
                stream.sample_requested = false;
            }
            self.sample_cv.notify_all();
        }
        hr
    }

    /// Notify all transforms on `stream_index` with `message` (e.g. `MFT_MESSAGE_NOTIFY_START_OF_STREAM`
    /// or `MFT_MESSAGE_COMMAND_FLUSH`). Never holds `state` lock during COM calls.
    unsafe fn notify_stream_transforms(
        &self,
        stream_index: usize,
        message: u32,
        reset_state: bool,
    ) {
        let transforms: Vec<*mut c_void> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = st.streams.get_mut(stream_index) else {
                return;
            };
            stream
                .transforms
                .iter_mut()
                .map(|t| {
                    if reset_state {
                        t.state = TransformState::Ready;
                        t.pending_flags = 0;
                    }
                    com_call_add_ref(t.transform as *mut c_void);
                    t.transform as *mut c_void
                })
                .collect()
        };

        for mft in transforms {
            // IMFTransform::ProcessMessage = slot 23
            let _ = com_call_slot(mft, 23, message as u64, 0, 0);
            com_call_release(mft);
        }
    }

    /// Initialize MFT attributes once before first `ProcessOutput`.
    unsafe fn init_transform_attrs(&self, mft: *mut c_void) {
        let mut attrs: *mut c_void = std::ptr::null_mut();
        // IMFTransform::GetAttributes = slot 8
        if com_call_slot(mft, 8, (&mut attrs as *mut *mut c_void) as u64, 0, 0) >= 0
            && !attrs.is_null()
        {
            if com_call_slot(
                attrs,
                3,
                (&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT as *const Guid) as u64,
                0,
                0,
            ) < 0
            {
                let _ = com_call_slot(
                    attrs,
                    21,
                    (&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT as *const Guid) as u64,
                    6,
                    0,
                );
            }
            com_call_release(attrs);
        }
    }

    /// Negotiate a matching output subtype after `MF_E_TRANSFORM_STREAM_CHANGE`.
    /// Based on Wine 11.23 `set_matching_transform_output_type` (LGPL-2.1-or-later).
    unsafe fn update_transform_output_type(mft: *mut c_void, old_output_type: *mut c_void) -> HRESULT {
        let mut desired = Guid::ZERO;
        let _ = com_call_slot(
            old_output_type,
            10,
            (&MF_MT_SUBTYPE as *const Guid) as u64,
            (&mut desired as *mut Guid) as u64,
            0,
        );

        let mut i: u32 = 0;
        let mut first_type: *mut c_void = std::ptr::null_mut();
        loop {
            let mut candidate: *mut c_void = std::ptr::null_mut();
            // IMFTransform::GetOutputAvailableType = slot 14
            let hr = com_call_slot(
                mft,
                14,
                0,
                i as u64,
                (&mut candidate as *mut *mut c_void) as u64,
            );
            if hr < 0 || candidate.is_null() {
                break;
            }
            i += 1;

            let mut sub = Guid::ZERO;
            let _ = com_call_slot(
                candidate,
                10,
                (&MF_MT_SUBTYPE as *const Guid) as u64,
                (&mut sub as *mut Guid) as u64,
                0,
            );
            if sub == desired {
                // IMFTransform::SetOutputType = slot 16
                let set_hr = com_call_slot(mft, 16, 0, candidate as usize as u64, 0);
                com_call_release(candidate);
                if set_hr >= 0 {
                    if !first_type.is_null() {
                        com_call_release(first_type);
                    }
                    return S_OK;
                }
            } else if first_type.is_null() {
                first_type = candidate;
            } else {
                com_call_release(candidate);
            }
        }

        // Fall back to first available type if subtype itself changed.
        if !first_type.is_null() {
            let set_hr = com_call_slot(mft, 16, 0, first_type as usize as u64, 0);
            com_call_release(first_type);
            return set_hr;
        }
        MF_E_NO_MORE_TYPES
    }

    unsafe fn update_downstream_input_type(
        next_mft: *mut c_void,
        new_input_type: *mut c_void,
    ) -> Result<bool, HRESULT> {
        let mut old_out: *mut c_void = std::ptr::null_mut();
        // IMFTransform::GetOutputCurrentType = slot 18
        let hr = com_call_slot(next_mft, 18, 0, (&mut old_out as *mut *mut c_void) as u64, 0);
        if hr < 0 {
            return Err(hr);
        }
        // IMFTransform::SetInputType = slot 15
        let hr = com_call_slot(next_mft, 15, 0, new_input_type as usize as u64, 0);
        if hr < 0 {
            com_call_release(old_out);
            return Err(hr);
        }
        let mut check_out: *mut c_void = std::ptr::null_mut();
        let out_changed =
            if com_call_slot(next_mft, 18, 0, (&mut check_out as *mut *mut c_void) as u64, 0) < 0 {
                let uhr = Self::update_transform_output_type(next_mft, old_out);
                com_call_release(old_out);
                if uhr < 0 {
                    return Err(uhr);
                }
                true
            } else {
                com_call_release(check_out);
                com_call_release(old_out);
                false
            };
        Ok(out_changed)
    }

    /// Pull output sample(s) from transform `t_idx` in `stream_index`'s chain.
    ///
    /// Based on Wine 11.23 `dlls/mfreadwrite/reader.c` `source_reader_pull_transform_samples`
    /// (LGPL-2.1-or-later), enhanced to emit BOTH `MFT_MESSAGE_NOTIFY_END_OF_STREAM` and
    /// `MFT_MESSAGE_COMMAND_DRAIN` before pulling buffered EOS frames.
    /// Caller MUST hold `self.transform_lock` (and MUST NOT hold `self.state`).
    unsafe fn pull_transform_samples(
        self: &Arc<Self>,
        stream_index: usize,
        t_idx: usize,
        drain: bool,
        notify_async: bool,
    ) -> HRESULT {
        let (mft, has_next, min_buf, need_attrs) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = st.streams.get_mut(stream_index) else {
                return MF_E_INVALIDSTREAMNUMBER;
            };
            let has_next = t_idx + 1 < stream.transforms.len();
            let Some(entry) = stream.transforms.get_mut(t_idx) else {
                return S_OK;
            };
            if entry.state == TransformState::Drained {
                return MF_E_TRANSFORM_NEED_MORE_INPUT;
            }
            let need_attrs = !entry.attrs_initialized;
            entry.attrs_initialized = true;
            com_call_add_ref(entry.transform as *mut c_void);
            (
                entry.transform as *mut c_void,
                has_next,
                entry.min_buffer_size,
                need_attrs,
            )
        };

        if need_attrs {
            self.init_transform_attrs(mft);
        }

        let mut stream_info = MftOutputStreamInfo::default();
        // IMFTransform::GetOutputStreamInfo = slot 7
        let mut hr = com_call_slot(
            mft,
            7,
            0,
            (&mut stream_info as *mut MftOutputStreamInfo) as u64,
            0,
        );
        if hr < 0 {
            com_call_release(mft);
            return hr;
        }
        stream_info.cb_size = stream_info.cb_size.max(min_buf);

        loop {
            // Check upstream & current transform state to decide whether to begin draining.
            let start_drain = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(stream) = st.streams.get_mut(stream_index) else {
                    com_call_release(mft);
                    return MF_E_INVALIDSTREAMNUMBER;
                };
                let upstream_state = if t_idx > 0 {
                    stream.transforms[t_idx - 1].state
                } else if drain {
                    TransformState::Drained
                } else {
                    TransformState::Ready
                };
                let entry = &mut stream.transforms[t_idx];
                if upstream_state == TransformState::Drained && entry.state == TransformState::Ready {
                    entry.state = TransformState::Draining;
                    true
                } else {
                    false
                }
            };

            if start_drain {
                // Notify EOS first, then issue DRAIN command so buffered final frames are flushed out.
                let _ = com_call_slot(mft, 23, MFT_MESSAGE_NOTIFY_END_OF_STREAM as u64, 0, 0);
                let _ = com_call_slot(mft, 23, MFT_MESSAGE_COMMAND_DRAIN as u64, 0, 0);
            }

            let mut out_buf = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: std::ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: std::ptr::null_mut(),
            };

            let mft_provides = (stream_info.dw_flags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES))
                != 0;
            if !mft_provides {
                match allocate_stream_sample(&stream_info) {
                    Ok(s) => out_buf.p_sample = s,
                    Err(alloc_hr) => {
                        hr = alloc_hr;
                        break;
                    }
                }
            }

            let mut out_status: u32 = 0;
            // IMFTransform::ProcessOutput = slot 25 (4 args!)
            hr = com_call_4(
                mft,
                25,
                0,
                1,
                (&mut out_buf as *mut MftOutputDataBuffer) as u64,
                (&mut out_status as *mut u32) as u64,
            );

            if hr >= 0 {
                // Propagate format change if pending on this transform.
                let pending_flags = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = &mut st.streams[stream_index].transforms[t_idx];
                    let f = entry.pending_flags;
                    entry.pending_flags = 0;
                    f
                };

                let mut prop_hr = S_OK;
                if (pending_flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
                    let mut new_mt: *mut c_void = std::ptr::null_mut();
                    if com_call_slot(mft, 18, 0, (&mut new_mt as *mut *mut c_void) as u64, 0) >= 0
                        && !new_mt.is_null()
                    {
                        if !has_next {
                            let cur_mt = {
                                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                                let p = st.streams[stream_index].current_type as *mut c_void;
                                com_call_add_ref(p);
                                p
                            };
                            prop_hr = com_call_slot(new_mt, 32, cur_mt as usize as u64, 0, 0);
                            com_call_release(cur_mt);
                        } else {
                            let next_mft = {
                                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                                let p = st.streams[stream_index].transforms[t_idx + 1].transform
                                    as *mut c_void;
                                com_call_add_ref(p);
                                p
                            };
                            match Self::update_downstream_input_type(next_mft, new_mt) {
                                Ok(changed) => {
                                    if changed {
                                        let mut st =
                                            self.state.lock().unwrap_or_else(|e| e.into_inner());
                                        st.streams[stream_index].transforms[t_idx + 1]
                                            .pending_flags |=
                                            MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                                    }
                                }
                                Err(e) => prop_hr = e,
                            }
                            com_call_release(next_mft);
                        }
                        com_call_release(new_mt);
                    }
                }

                if prop_hr < 0 {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    self.queue_response(
                        &mut st,
                        stream_index as u32,
                        prop_hr,
                        MF_SOURCE_READERF_ERROR,
                        0,
                        std::ptr::null_mut(),
                        notify_async,
                    );
                    hr = prop_hr;
                } else if has_next {
                    if !out_buf.p_sample.is_null() {
                        hr = self.push_transform_samples(
                            stream_index,
                            t_idx + 1,
                            out_buf.p_sample,
                            notify_async,
                        );
                    }
                } else if !out_buf.p_sample.is_null() {
                    let mut ts: i64 = 0;
                    // IMFSample::GetSampleTime = slot 35
                    let _ = com_call_slot(
                        out_buf.p_sample,
                        35,
                        (&mut ts as *mut i64) as u64,
                        0,
                        0,
                    );
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    self.queue_response(
                        &mut st,
                        stream_index as u32,
                        S_OK,
                        pending_flags,
                        ts,
                        out_buf.p_sample,
                        notify_async,
                    );
                }
            } else if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = st.streams[stream_index].transforms.get_mut(t_idx) {
                    if entry.state == TransformState::Draining {
                        entry.state = TransformState::Drained;
                    }
                }
            } else if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                let mut old_mt: *mut c_void = std::ptr::null_mut();
                let mut ghr =
                    com_call_slot(mft, 18, 0, (&mut old_mt as *mut *mut c_void) as u64, 0);
                if ghr < 0 || old_mt.is_null() {
                    // If current output type was cleared by MFT on stream change, use stream's current type as hint.
                    let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    old_mt = st.streams[stream_index].current_type as *mut c_void;
                    if !old_mt.is_null() {
                        com_call_add_ref(old_mt);
                        ghr = S_OK;
                    }
                }
                if ghr >= 0 && !old_mt.is_null() {
                    hr = Self::update_transform_output_type(mft, old_mt);
                    com_call_release(old_mt);
                    if hr >= 0 {
                        {
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(entry) = st.streams[stream_index].transforms.get_mut(t_idx) {
                                entry.pending_flags |= MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                            }
                        }
                        hr = com_call_slot(
                            mft,
                            7,
                            0,
                            (&mut stream_info as *mut MftOutputStreamInfo) as u64,
                            0,
                        );
                        stream_info.cb_size = stream_info.cb_size.max(min_buf);
                    }
                }
                if !out_buf.p_sample.is_null() {
                    com_call_release(out_buf.p_sample);
                }
                if !out_buf.p_events.is_null() {
                    com_call_release(out_buf.p_events);
                }
                if hr >= 0 {
                    // Retry ProcessOutput immediately after renegotiating output type!
                    continue;
                }
                break;
            }

            if !out_buf.p_sample.is_null() {
                com_call_release(out_buf.p_sample);
            }
            if !out_buf.p_events.is_null() {
                com_call_release(out_buf.p_events);
            }

            // Output only one sample from the last transform per pull so we don't exhaust
            // allocators or drain everything in one burst before the caller reads each frame.
            if hr < 0 || !has_next {
                break;
            }
        }

        com_call_release(mft);
        hr
    }

    /// Push a sample into transform `t_idx` and pull outputs.
    /// Caller MUST hold `self.transform_lock` (and MUST NOT hold `self.state`).
    unsafe fn push_transform_samples(
        self: &Arc<Self>,
        stream_index: usize,
        t_idx: usize,
        sample: *mut c_void,
        notify_async: bool,
    ) -> HRESULT {
        let mft = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = st.streams.get(stream_index).and_then(|s| s.transforms.get(t_idx))
            else {
                return S_OK;
            };
            com_call_add_ref(entry.transform as *mut c_void);
            entry.transform as *mut c_void
        };

        let mut hr;
        loop {
            hr = self.pull_transform_samples(stream_index, t_idx, false, notify_async);
            if hr < 0 && hr != MF_E_TRANSFORM_NEED_MORE_INPUT {
                break;
            }
            // IMFTransform::ProcessInput = slot 24
            hr = com_call_slot(mft, 24, 0, sample as usize as u64, 0);
            if hr >= 0 {
                hr = self.pull_transform_samples(stream_index, t_idx, false, notify_async);
                if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                    hr = S_OK;
                }
                break;
            }
            if hr != MF_E_NOTACCEPTING {
                break;
            }
        }
        com_call_release(mft);
        hr
    }

    /// Drain one step across the entire transform chain for `stream_index`.
    /// Caller MUST NOT hold `self.state` or `self.transform_lock`.
    unsafe fn drain_transform_chain(
        self: &Arc<Self>,
        stream_index: usize,
        notify_async: bool,
    ) -> HRESULT {
        let _guard = self.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
        let len = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.streams.get(stream_index).map_or(0, |s| s.transforms.len())
        };
        for t_idx in 0..len {
            let hr = self.pull_transform_samples(stream_index, t_idx, true, notify_async);
            if hr < 0 && hr != MF_E_TRANSFORM_NEED_MORE_INPUT {
                return hr;
            }
        }
        S_OK
    }

    /// Pop a ready response or drain a transform at EOS.
    /// Returns `Some(((hr, actual_idx, stream_flags, ts, sample), popped_from_queue))` if the
    /// read is complete without needing to request a new sample from the source.
    unsafe fn try_get_read_result_inner(
        self: &Arc<Self>,
        stream_index: usize,
        control_flags: u32,
    ) -> Option<((HRESULT, u32, u32, i64, *mut c_void), bool)> {
        // First check if a response is already queued.
        let (popped, need_eos_drain) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(resp) = Self::pop_response_for_stream(&mut st, Some(stream_index as u32)) {
                (Some(resp), false)
            } else {
                let s = &st.streams[stream_index];
                let drain = s.state == StreamState::Eos && !s.transforms.is_empty();
                (None, drain)
            }
        };

        if let Some(mut resp) = popped {
            let sample = std::mem::replace(&mut resp.sample, 0) as *mut c_void;
            return Some((
                (
                    resp.status,
                    stream_index as u32,
                    resp.stream_flags,
                    resp.timestamp,
                    sample,
                ),
                true,
            ));
        }

        let mut drain_hr = S_OK;
        if need_eos_drain {
            drain_hr = self.drain_transform_chain(stream_index, false);
            // Check again if draining queued a sample!
            let popped_after_drain = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                Self::pop_response_for_stream(&mut st, Some(stream_index as u32))
            };
            if let Some(mut resp) = popped_after_drain {
                let sample = std::mem::replace(&mut resp.sample, 0) as *mut c_void;
                return Some((
                    (
                        resp.status,
                        stream_index as u32,
                        resp.stream_flags,
                        resp.timestamp,
                        sample,
                    ),
                    true,
                ));
            }
        }

        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let s = &st.streams[stream_index];
        if drain_hr < 0 {
            return Some(((drain_hr, stream_index as u32, 0, 0, std::ptr::null_mut()), false));
        }
        if s.state == StreamState::Eos {
            return Some((
                (
                    S_OK,
                    stream_index as u32,
                    MF_SOURCE_READERF_ENDOFSTREAM,
                    0,
                    std::ptr::null_mut(),
                ),
                false,
            ));
        }
        if (control_flags & MF_SOURCE_READER_CONTROLF_DRAIN) != 0 {
            return Some(((S_OK, stream_index as u32, 0, 0, std::ptr::null_mut()), false));
        }
        None
    }

    unsafe fn try_get_read_result(
        self: &Arc<Self>,
        stream_index: usize,
        control_flags: u32,
    ) -> Option<(HRESULT, u32, u32, i64, *mut c_void)> {
        self.try_get_read_result_inner(stream_index, control_flags)
            .map(|(res, _)| res)
    }

    /// Flush a single stream: clear queued responses, flush transforms (`MFT_MESSAGE_COMMAND_FLUSH`
    /// + `TransformState::Ready`), clear EOS/request state. Never holds `state` across COM calls.
    unsafe fn flush_stream(self: &Arc<Self>, stream_index: usize) {
        let mut dropped_responses = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut i = 0;
            while i < st.responses.len() {
                if st.responses[i].stream_index == stream_index as u32 {
                    if let Some(r) = st.responses.remove(i) {
                        dropped_responses.push(r);
                    }
                } else {
                    i += 1;
                }
            }
            if let Some(s) = st.streams.get_mut(stream_index) {
                s.requests = 0;
                s.sample_requested = false;
                s.last_sample_ts = 0;
                s.pending_stream_flags = 0;
                s.state = StreamState::Ready;
            }
        }
        drop(dropped_responses);
        let _guard = self.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.notify_stream_transforms(stream_index, MFT_MESSAGE_COMMAND_FLUSH, true);
    }

    unsafe fn flush_streams_sync(self: &Arc<Self>, index: u32) -> HRESULT {
        let count = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.streams.len()
        };
        if index == MF_SOURCE_READER_ALL_STREAMS {
            for i in 0..count {
                self.flush_stream(i);
            }
            S_OK
        } else {
            match self.resolve_single_stream_index(index, count) {
                Ok(idx) => {
                    self.flush_stream(idx);
                    S_OK
                }
                Err(hr) => hr,
            }
        }
    }
}

// ============================================================================
// Event Handlers (Source Events, Stream Events, Async Command Dispatch)
// ============================================================================

unsafe fn handle_source_event_invoke(
    inner: &Arc<SourceReaderInner>,
    cb_iface: *mut c_void,
    result: *mut c_void,
) -> HRESULT {
    // IMFAsyncResult::GetStateNoAddRef = slot 7
    let source = match com_call_slot_raw(result, 7, &[]) {
        Some(v) => v as usize as *mut c_void,
        None => return E_UNEXPECTED,
    };
    if source.is_null() {
        return E_UNEXPECTED;
    }

    let mut event: *mut c_void = std::ptr::null_mut();
    // IMFMediaEventGenerator::EndGetEvent = slot 5
    let hr = com_call_slot(
        source,
        5,
        result as usize as u64,
        (&mut event as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 || event.is_null() {
        return hr;
    }

    let met = media_event_get_type(event);
    match met {
        ME_NEW_STREAM => {
            let mut stream: *mut c_void = std::ptr::null_mut();
            if media_event_get_object(event, &IID_IMFMediaStream, &mut stream) >= 0
                && !stream.is_null()
            {
                let mut stream_id: u32 = 0;
                if media_stream_get_id(stream, &mut stream_id) >= 0 {
                    let attach_idx: Option<(usize, bool)> = {
                        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        let mut found = None;
                        for (i, entry) in st.streams.iter_mut().enumerate() {
                            if entry.id == stream_id {
                                if entry.stream == 0 {
                                    com_call_add_ref(stream);
                                    entry.stream = stream as usize;
                                    found = Some((i, entry.requests > 0));
                                }
                                break;
                            }
                        }
                        found
                    };

                    if let Some((idx, has_requests)) = attach_idx {
                        let stream_cb = create_reader_callback(CallbackKind::StreamEvents, inner);
                        // IMFMediaStream::BeginGetEvent = slot 4
                        let _ = com_call_slot(
                            stream,
                            4,
                            stream_cb as usize as u64,
                            stream as usize as u64,
                            0,
                        );
                        com_call_release(stream_cb);

                        if has_requests {
                            if inner.request_sample_unlocked(idx) < 0 {
                                inner.sample_cv.notify_all();
                            }
                        }
                    }
                }
                com_call_release(stream);
            }
        }
        ME_SOURCE_STARTED => {
            {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.source_state = SourceState::Started;
                st.seeking = false;
            }
            inner.state_cv.notify_all();
        }
        ME_SOURCE_STOPPED => {
            {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.source_state = SourceState::Stopped;
                st.seeking = false;
            }
            inner.state_cv.notify_all();
        }
        ME_SOURCE_SEEKED | ME_SOURCE_PAUSED => {
            {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.seeking = false;
            }
            inner.state_cv.notify_all();
        }
        ME_BUFFERING_STARTED
        | ME_BUFFERING_STOPPED
        | ME_CONNECT_START
        | ME_CONNECT_END
        | ME_EXTENDED_TYPE
        | ME_SOURCE_CHARACTERISTICS_CHANGED
        | ME_SOURCE_METADATA_CHANGED
        | ME_CONTENT_PROTECTION_METADATA
        | ME_DEVICE_THERMAL_STATE_CHANGED => {
            if inner.async_callback != 0 {
                invoke_reader_on_event(
                    inner.async_callback as *mut c_void,
                    MF_SOURCE_READER_MEDIASOURCE,
                    event,
                );
            }
        }
        _ => {}
    }

    com_call_release(event);

    let closing = inner.state.lock().unwrap_or_else(|e| e.into_inner()).closing;
    if met != ME_SOURCE_STOPPED && !closing {
        // Re-subscribe to source events
        let _ = com_call_slot(source, 4, cb_iface as usize as u64, source as usize as u64, 0);
    }
    S_OK
}

unsafe fn handle_stream_event_invoke(
    inner: &Arc<SourceReaderInner>,
    cb_iface: *mut c_void,
    result: *mut c_void,
) -> HRESULT {
    let stream = match com_call_slot_raw(result, 7, &[]) {
        Some(v) => v as usize as *mut c_void,
        None => return E_UNEXPECTED,
    };
    if stream.is_null() {
        return E_UNEXPECTED;
    }

    let mut event: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        stream,
        5,
        result as usize as u64,
        (&mut event as *mut *mut c_void) as u64,
        0,
    );
    if hr < 0 || event.is_null() {
        return hr;
    }

    let met = media_event_get_type(event);
    let mut stream_id: u32 = 0;
    let stream_idx = if media_stream_get_id(stream, &mut stream_id) >= 0 {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams.iter().position(|s| s.id == stream_id)
    } else {
        None
    };

    if let Some(idx) = stream_idx {
        match met {
            ME_MEDIA_SAMPLE => {
                let mut sample: *mut c_void = std::ptr::null_mut();
                if media_event_get_object(event, &IID_IMFSample, &mut sample) >= 0
                    && !sample.is_null()
                {
                    let has_transforms = {
                        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.streams[idx].sample_requested = false;
                        st.streams[idx].processing_sample = true;
                        !st.streams[idx].transforms.is_empty()
                    };

                    if !has_transforms {
                        let mut ts: i64 = 0;
                        let _ = com_call_slot(sample, 35, (&mut ts as *mut i64) as u64, 0, 0);
                        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.streams[idx].processing_sample = false;
                        inner.queue_response(&mut st, idx as u32, S_OK, 0, ts, sample, true);
                    } else {
                        let push_hr = {
                            let _guard =
                                inner.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
                            inner.push_transform_samples(idx, 0, sample, true)
                        };
                        if push_hr >= 0 {
                            let need_more = {
                                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.streams[idx].requests > 0
                                    && !SourceReaderInner::has_response_for_stream(&st, idx as u32)
                                    && st.streams[idx].state != StreamState::Eos
                                    && !st.closing
                            };
                            if need_more {
                                // Issue next request BEFORE clearing `processing_sample` so a concurrent
                                // sync ReadSample waiter never observes (!sample_requested && !processing_sample).
                                let rhr = inner.request_sample_unlocked(idx);
                                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.streams[idx].processing_sample = false;
                                if rhr < 0 {
                                    inner.queue_response(
                                        &mut st,
                                        idx as u32,
                                        rhr,
                                        MF_SOURCE_READERF_ERROR,
                                        0,
                                        std::ptr::null_mut(),
                                        true,
                                    );
                                }
                            } else {
                                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.streams[idx].processing_sample = false;
                                inner.sample_cv.notify_all();
                            }
                        } else {
                            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.streams[idx].processing_sample = false;
                            inner.queue_response(
                                &mut st,
                                idx as u32,
                                push_hr,
                                MF_SOURCE_READERF_ERROR,
                                0,
                                std::ptr::null_mut(),
                                true,
                            );
                        }
                    }
                    com_call_release(sample);
                } else {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams[idx].sample_requested = false;
                    inner.sample_cv.notify_all();
                }
            }
            ME_END_OF_STREAM => {
                let has_transforms = {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let s = &mut st.streams[idx];
                    s.state = StreamState::Eos;
                    s.sample_requested = false;
                    !s.transforms.is_empty()
                };

                if has_transforms {
                    let drain_hr = inner.drain_transform_chain(idx, true);
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if drain_hr < 0 {
                        if st.streams[idx].requests > 0 {
                            inner.queue_response(
                                &mut st,
                                idx as u32,
                                drain_hr,
                                0,
                                0,
                                std::ptr::null_mut(),
                                true,
                            );
                        }
                    } else {
                        let all_drained = st.streams[idx]
                            .transforms
                            .iter()
                            .all(|t| t.state == TransformState::Drained);
                        if all_drained || !SourceReaderInner::has_response_for_stream(&st, idx as u32)
                        {
                            // Satisfy any remaining dangling async requests with EOS.
                            while st.streams[idx].requests > 0 {
                                inner.queue_response(
                                    &mut st,
                                    idx as u32,
                                    S_OK,
                                    MF_SOURCE_READERF_ENDOFSTREAM,
                                    0,
                                    std::ptr::null_mut(),
                                    true,
                                );
                            }
                        }
                    }
                    if inner.async_callback == 0 {
                        inner.sample_cv.notify_all();
                    }
                } else {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    while st.streams[idx].requests > 0 {
                        inner.queue_response(
                            &mut st,
                            idx as u32,
                            S_OK,
                            MF_SOURCE_READERF_ENDOFSTREAM,
                            0,
                            std::ptr::null_mut(),
                            true,
                        );
                    }
                    if inner.async_callback == 0 {
                        inner.sample_cv.notify_all();
                    }
                }
            }
            ME_STREAM_STARTED | ME_STREAM_SEEKED => {
                let has_transforms = {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams[idx].state = StreamState::Ready;
                    !st.streams[idx].transforms.is_empty()
                };
                if has_transforms {
                    let _guard = inner.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
                    inner.notify_stream_transforms(idx, MFT_MESSAGE_NOTIFY_START_OF_STREAM, true);
                }
            }
            ME_STREAM_STOPPED => {
                {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams[idx].stopped = true;
                }
                inner.state_cv.notify_all();
            }
            ME_STREAM_TICK => {
                let mut pv = [0u8; 24];
                let vhr = media_event_get_value(event, pv.as_mut_ptr());
                let vt = u16::from_le_bytes([pv[0], pv[1]]);
                let (status, ts) = if vhr >= 0 && vt == VT_I8 {
                    (S_OK, i64::from_le_bytes(pv[8..16].try_into().unwrap()))
                } else {
                    (E_UNEXPECTED, 0)
                };
                PropVariantClear(pv.as_mut_ptr());

                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.streams[idx].sample_requested = false;
                inner.queue_response(
                    &mut st,
                    idx as u32,
                    status,
                    MF_SOURCE_READERF_STREAMTICK,
                    ts,
                    std::ptr::null_mut(),
                    true,
                );
            }
            1 => {
                // MEError: unblock waiting/pending read requests with the event's HRESULT.
                let mut err_hr: HRESULT = E_UNEXPECTED;
                let _ = com_call_slot(event, 35, (&mut err_hr as *mut HRESULT) as u64, 0, 0);
                if err_hr >= 0 {
                    err_hr = E_UNEXPECTED;
                }
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.streams[idx].sample_requested = false;
                inner.queue_response(
                    &mut st,
                    idx as u32,
                    err_hr,
                    MF_SOURCE_READERF_ERROR,
                    0,
                    std::ptr::null_mut(),
                    true,
                );
            }
            ME_STREAM_FORMAT_CHANGED => {
                // Extract updated native media type from event value or stream's handler.
                let mut new_mt: *mut c_void = std::ptr::null_mut();
                if media_event_get_object(event, &IID_IMFMediaType, &mut new_mt) < 0
                    || new_mt.is_null()
                {
                    let mut handler: *mut c_void = std::ptr::null_mut();
                    if pd_get_stream_type_handler(
                        inner.descriptor as *mut c_void,
                        idx as u32,
                        &mut handler,
                    ) >= 0
                        && !handler.is_null()
                    {
                        let _ = com_call_slot(
                            handler,
                            7,
                            (&mut new_mt as *mut *mut c_void) as u64,
                            0,
                            0,
                        );
                        com_call_release(handler);
                    }
                }

                let mut flags = MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED;
                if !new_mt.is_null() {
                    let (first_mft, cur_mt) = {
                        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        let mft = st.streams[idx].transforms.first().map(|t| {
                            com_call_add_ref(t.transform as *mut c_void);
                            t.transform as *mut c_void
                        });
                        let cur = st.streams[idx].current_type as *mut c_void;
                        com_call_add_ref(cur);
                        (mft, cur)
                    };
                    if let Some(mft) = first_mft {
                        let _guard = inner.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
                        if let Ok(out_changed) =
                            SourceReaderInner::update_downstream_input_type(mft, new_mt)
                        {
                            if out_changed {
                                flags |= MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                                let mut out_mt: *mut c_void = std::ptr::null_mut();
                                if com_call_slot(
                                    mft,
                                    18,
                                    0,
                                    (&mut out_mt as *mut *mut c_void) as u64,
                                    0,
                                ) >= 0
                                    && !out_mt.is_null()
                                {
                                    let _ = com_call_slot(out_mt, 32, cur_mt as usize as u64, 0, 0);
                                    com_call_release(out_mt);
                                }
                            }
                        }
                        com_call_release(mft);
                    } else {
                        // Direct stream with no transforms: current type tracks native type.
                        let _ = com_call_slot(cur_mt, 20, 0, 0, 0); // DeleteAllItems
                        let _ = com_call_slot(new_mt, 32, cur_mt as usize as u64, 0, 0);
                        flags |= MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                    }
                    com_call_release(cur_mt);
                    com_call_release(new_mt);
                }

                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.streams[idx].pending_stream_flags |= flags;
            }
            _ => {}
        }
    }

    com_call_release(event);

    let closing = inner.state.lock().unwrap_or_else(|e| e.into_inner()).closing;
    if met != ME_STREAM_STOPPED && !closing {
        let _ = com_call_slot(stream, 4, cb_iface as usize as u64, stream as usize as u64, 0);
    }
    S_OK
}

unsafe fn handle_async_command_invoke(
    inner: &Arc<SourceReaderInner>,
    result: *mut c_void,
) -> HRESULT {
    let mut state_unk: *mut c_void = std::ptr::null_mut();
    // IMFAsyncResult::GetState = slot 3
    let hr = com_call_slot(result, 3, (&mut state_unk as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || state_unk.is_null() {
        return hr;
    }

    let cmd = &*(state_unk as *const AsyncCmdObj);
    match &cmd.op {
        AsyncOp::Read {
            stream_index,
            flags,
        } => {
            let start_hr = inner.ensure_source_started();
            if start_hr < 0 {
                if inner.async_callback != 0 {
                    invoke_reader_on_read_sample(
                        inner.async_callback as *mut c_void,
                        start_hr,
                        *stream_index,
                        MF_SOURCE_READERF_ERROR,
                        0,
                        std::ptr::null_mut(),
                    );
                }
            } else {
                let resolved = {
                    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    inner.get_stream_read_index(&st, *stream_index)
                };
                match resolved {
                    Ok(idx) => {
                        if let Some((status, actual, sflags, ts, sample)) =
                            inner.try_get_read_result(idx, *flags)
                        {
                            if inner.async_callback != 0 {
                                invoke_reader_on_read_sample(
                                    inner.async_callback as *mut c_void,
                                    status,
                                    actual,
                                    sflags,
                                    ts,
                                    sample,
                                );
                            }
                            if !sample.is_null() {
                                com_call_release(sample);
                            }
                        } else {
                            {
                                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                                st.streams[idx].requests += 1;
                            }
                            let rhr = inner.request_sample_unlocked(idx);
                            if rhr < 0 {
                                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                                inner.queue_response(
                                    &mut st,
                                    idx as u32,
                                    rhr,
                                    MF_SOURCE_READERF_ERROR,
                                    0,
                                    std::ptr::null_mut(),
                                    true,
                                );
                            }
                        }
                    }
                    Err(mut err_hr) => {
                        if err_hr == MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED {
                            err_hr = MF_E_INVALIDREQUEST;
                        }
                        if inner.async_callback != 0 {
                            invoke_reader_on_read_sample(
                                inner.async_callback as *mut c_void,
                                err_hr,
                                *stream_index,
                                MF_SOURCE_READERF_ERROR,
                                0,
                                std::ptr::null_mut(),
                            );
                        }
                    }
                }
            }
        }
        AsyncOp::Seek { format, position } => {
            let hr = com_call_slot(
                inner.source as *mut c_void,
                9,
                inner.descriptor as u64,
                (format as *const Guid) as u64,
                position.as_ptr() as u64,
            );
            if hr < 0 {
                {
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.seeking = false;
                }
                inner.state_cv.notify_all();
            }
        }
        AsyncOp::SampleReady { stream_index } => {
            let resp = {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let idx_opt = if (*stream_index as usize) < st.streams.len() {
                    Some(*stream_index)
                } else {
                    None
                };
                SourceReaderInner::pop_response_for_stream(&mut st, idx_opt)
            };
            if let Some(resp) = resp {
                if inner.async_callback != 0 {
                    invoke_reader_on_read_sample(
                        inner.async_callback as *mut c_void,
                        resp.status,
                        resp.stream_index,
                        resp.stream_flags,
                        resp.timestamp,
                        resp.sample as *mut c_void,
                    );
                }
                drop(resp);
            }
        }
        AsyncOp::Flush { stream_index } => {
            let _ = inner.flush_streams_sync(*stream_index);
            {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.flushing = false;
            }
            if inner.async_callback != 0 {
                invoke_reader_on_flush(inner.async_callback as *mut c_void, *stream_index);
            }
        }
    }

    com_call_release(state_unk);
    S_OK
}

// ============================================================================
// IMFSourceReader / IMFSourceReaderEx COM Object
// ============================================================================

#[repr(C)]
struct SourceReaderCom {
    vtbl: *const usize,
    public_refs: AtomicU32,
    inner: Arc<SourceReaderInner>,
}

#[inline]
unsafe fn reader_ref<'a>(this: usize) -> Option<&'a SourceReaderCom> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const SourceReaderCom))
    }
}

unsafe extern "win64" fn src_reader_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMFSourceReader || iid == IID_IMFSourceReaderEx {
        r.public_refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("IMFSourceReaderEx", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn src_reader_add_ref(this: usize) -> u32 {
    let Some(r) = reader_ref(this) else {
        return 0;
    };
    r.public_refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn src_reader_release(this: usize) -> u32 {
    let Some(r) = reader_ref(this) else {
        return 0;
    };
    let prev = r.public_refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let boxed = Box::from_raw(this as *mut SourceReaderCom);
        let inner = &boxed.inner;
        inner.state.lock().unwrap_or_else(|e| e.into_inner()).closing = true;
        inner.sample_cv.notify_all();
        inner.state_cv.notify_all();
        if inner.shutdown_on_release {
            // IMFMediaSource::Shutdown = slot 12
            let _ = com_call_slot(inner.source as *mut c_void, 12, 0, 0, 0);
        } else {
            // Wine stops even a source that has not yet delivered samples.
            // An outstanding BeginGetEvent can then complete and release its callback.
            let _ = com_call_slot(inner.source as *mut c_void, 10, 0, 0, 0);
        }
        drop(boxed);
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn src_reader_get_stream_selection(
    this: usize,
    index: u32,
    p_selected: *mut BOOL,
) -> HRESULT {
    if p_selected.is_null() {
        return E_POINTER;
    }
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let idx = match r.inner.resolve_single_stream_index(index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    match r.inner.get_stream_selection_raw(idx as u32) {
        Ok(sel) => {
            std::ptr::write_unaligned(p_selected, if sel { TRUE } else { FALSE });
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn src_reader_set_stream_selection(
    this: usize,
    index: u32,
    selected: BOOL,
) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let pd = r.inner.descriptor as *mut c_void;
    // IMFPresentationDescriptor::SelectStream = 35, DeselectStream = 36
    let slot = if selected != FALSE { 35 } else { 36 };

    if index == MF_SOURCE_READER_ALL_STREAMS {
        for i in 0..count {
            let hr = com_call_slot(pd, slot, i as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
        }
        return S_OK;
    }
    let idx = match r.inner.resolve_single_stream_index(index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    com_call_slot(pd, slot, idx as u64, 0, 0)
}

unsafe extern "win64" fn src_reader_get_native_media_type(
    this: usize,
    index: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let idx = match r.inner.resolve_single_stream_index(index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };

    let mut handler: *mut c_void = std::ptr::null_mut();
    let hr = pd_get_stream_type_handler(r.inner.descriptor as *mut c_void, idx as u32, &mut handler);
    if hr < 0 || handler.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }

    let mut src_type: *mut c_void = std::ptr::null_mut();
    let hr = if type_index == MF_SOURCE_READER_CURRENT_TYPE_INDEX {
        // IMFMediaTypeHandler::GetCurrentMediaType = slot 7
        com_call_slot(handler, 7, (&mut src_type as *mut *mut c_void) as u64, 0, 0)
    } else {
        // IMFMediaTypeHandler::GetMediaTypeByIndex = slot 5
        com_call_slot(
            handler,
            5,
            type_index as u64,
            (&mut src_type as *mut *mut c_void) as u64,
            0,
        )
    };
    com_call_release(handler);
    if hr < 0 || src_type.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }

    let res = match clone_media_type(src_type) {
        Ok(cloned) => {
            std::ptr::write_unaligned(pp_type, cloned);
            S_OK
        }
        Err(e) => e,
    };
    com_call_release(src_type);
    res
}

unsafe extern "win64" fn src_reader_get_current_media_type(
    this: usize,
    index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let cur = {
        let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = match r.inner.resolve_single_stream_index(index, st.streams.len()) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let p = st.streams[idx].current_type as *mut c_void;
        com_call_add_ref(p);
        p
    };
    let res = match clone_media_type(cur) {
        Ok(cloned) => {
            std::ptr::write_unaligned(pp_type, cloned);
            S_OK
        }
        Err(e) => e,
    };
    com_call_release(cur);
    res
}

/// Try configuring the source's native media type directly when compatible with `desired`.
/// Returns `S_OK` if native type matched, `S_FALSE` if a decoder/converter is needed.
unsafe fn try_set_compatible_native_type(
    inner: &SourceReaderInner,
    idx: usize,
    desired: *mut c_void,
) -> HRESULT {
    let mut handler: *mut c_void = std::ptr::null_mut();
    let hr = pd_get_stream_type_handler(inner.descriptor as *mut c_void, idx as u32, &mut handler);
    if hr < 0 || handler.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }

    // Check current native type first, then iterate all offered native types.
    let mut matched: *mut c_void = std::ptr::null_mut();
    let mut cur_native: *mut c_void = std::ptr::null_mut();
    if com_call_slot(handler, 7, (&mut cur_native as *mut *mut c_void) as u64, 0, 0) >= 0
        && !cur_native.is_null()
    {
        if MFCompareFullToPartialMediaType(cur_native, desired) == TRUE {
            matched = cur_native;
        } else {
            com_call_release(cur_native);
        }
    }

    if matched.is_null() {
        let mut count: u32 = 0;
        let _ = com_call_slot(handler, 4, (&mut count as *mut u32) as u64, 0, 0);
        for ti in 0..count {
            let mut mt: *mut c_void = std::ptr::null_mut();
            if com_call_slot(handler, 5, ti as u64, (&mut mt as *mut *mut c_void) as u64, 0) >= 0
                && !mt.is_null()
            {
                if MFCompareFullToPartialMediaType(mt, desired) == TRUE {
                    matched = mt;
                    break;
                }
                com_call_release(mt);
            }
        }
    }

    if matched.is_null() {
        com_call_release(handler);
        return S_FALSE;
    }

    let set_hr = com_call_slot(handler, 6, matched as usize as u64, 0, 0);
    com_call_release(handler);
    if set_hr < 0 {
        com_call_release(matched);
        return set_hr;
    }

    // Update stream current type and drop any previously attached transforms outside `state` lock.
    let (cur_mt, old_transforms, old_svc) = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let s = &mut st.streams[idx];
        let old_xforms = std::mem::take(&mut s.transforms);
        let old_svc = std::mem::replace(&mut s.transform_service, 0);
        let p = s.current_type as *mut c_void;
        com_call_add_ref(p);
        (p, old_xforms, old_svc)
    };
    drop(old_transforms);
    if old_svc != 0 {
        com_call_release(old_svc as *mut c_void);
    }
    let _ = com_call_slot(cur_mt, 20, 0, 0, 0); // DeleteAllItems
    let _ = com_call_slot(matched, 32, cur_mt as usize as u64, 0, 0);
    update_media_type_from_upstream(cur_mt, desired, inner.advanced_video_processing);
    com_call_release(cur_mt);
    com_call_release(matched);
    S_OK
}

/// Enumerate and instantiate a decoder/converter MFT via `MFTEnumEx` for `(native -> desired)`.
/// Based on Wine 11.23 `dlls/mfreadwrite/reader.c` `source_reader_create_decoder_for_stream`.
unsafe fn try_create_decoder_for_stream(
    inner: &SourceReaderInner,
    idx: usize,
    desired: *mut c_void,
) -> HRESULT {
    if inner.disable_converters {
        return MF_E_TOPO_CODEC_NOT_FOUND;
    }

    let mut handler: *mut c_void = std::ptr::null_mut();
    let hr = pd_get_stream_type_handler(inner.descriptor as *mut c_void, idx as u32, &mut handler);
    if hr < 0 || handler.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }
    let mut input_type: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(handler, 7, (&mut input_type as *mut *mut c_void) as u64, 0, 0);
    com_call_release(handler);
    if hr < 0 || input_type.is_null() {
        return MF_E_TOPO_CODEC_NOT_FOUND;
    }

    let mut in_major = Guid::ZERO;
    let mut in_sub = Guid::ZERO;
    let mut out_major = Guid::ZERO;
    let mut out_sub = Guid::ZERO;
    let _ = com_call_slot(input_type, 33, (&mut in_major as *mut Guid) as u64, 0, 0);
    let _ = com_call_slot(
        input_type,
        10,
        (&MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut in_sub as *mut Guid) as u64,
        0,
    );
    let _ = com_call_slot(desired, 33, (&mut out_major as *mut Guid) as u64, 0, 0);
    let _ = com_call_slot(
        desired,
        10,
        (&MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut out_sub as *mut Guid) as u64,
        0,
    );

    let categories: &[Guid] = if in_major == MF_MEDIA_TYPE_VIDEO {
        &[MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_PROCESSOR]
    } else if in_major == MF_MEDIA_TYPE_AUDIO {
        &[MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_AUDIO_EFFECT]
    } else {
        &[MFT_CATEGORY_OTHER]
    };

    let in_info = MftRegisterTypeInfo {
        guid_major_type: in_major,
        guid_subtype: in_sub,
    };
    let out_info = MftRegisterTypeInfo {
        guid_major_type: out_major,
        guid_subtype: out_sub,
    };
    let enum_flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT;

    for cat in categories {
        let mut activates: *mut *mut c_void = std::ptr::null_mut();
        let mut count: u32 = 0;
        if MFTEnumEx(
            cat,
            enum_flags,
            &in_info,
            &out_info,
            &mut activates,
            &mut count,
        ) < 0
            || activates.is_null()
        {
            continue;
        }

        let mut attached_mft: Option<(*mut c_void, Guid)> = None;
        for ai in 0..count as usize {
            let act = std::ptr::read_unaligned(activates.add(ai));
            if act.is_null() {
                continue;
            }
            if attached_mft.is_none() {
                let mut mft: *mut c_void = std::ptr::null_mut();
                // IMFActivate::ActivateObject = slot 33
                if com_call_slot(
                    act,
                    33,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                    0,
                ) >= 0
                    && !mft.is_null()
                {
                    if inner.device_manager != 0 {
                        let _ = com_call_slot(
                            mft,
                            23,
                            MFT_MESSAGE_SET_D3D_MANAGER as u64,
                            inner.device_manager as u64,
                            0,
                        );
                    }
                    // Try SetInputType(0, input_type, 0)
                    if com_call_slot(mft, 15, 0, input_type as usize as u64, 0) >= 0 {
                        // Try SetOutputType(0, desired, 0), or find an available output type matching desired.
                        let mut out_ok = com_call_slot(mft, 16, 0, desired as usize as u64, 0) >= 0;
                        if !out_ok {
                            let mut oi: u32 = 0;
                            loop {
                                let mut cand: *mut c_void = std::ptr::null_mut();
                                if com_call_slot(
                                    mft,
                                    14,
                                    0,
                                    oi as u64,
                                    (&mut cand as *mut *mut c_void) as u64,
                                ) < 0
                                    || cand.is_null()
                                {
                                    break;
                                }
                                oi += 1;
                                if MFCompareFullToPartialMediaType(cand, desired) == TRUE
                                    && com_call_slot(mft, 16, 0, cand as usize as u64, 0) >= 0
                                {
                                    out_ok = true;
                                    com_call_release(cand);
                                    break;
                                }
                                com_call_release(cand);
                            }
                        }
                        if out_ok {
                            attached_mft = Some((mft, *cat));
                        } else {
                            com_call_release(mft);
                        }
                    } else {
                        com_call_release(mft);
                    }
                }
            }
            com_call_release(act);
        }
        CoTaskMemFree(activates as *mut c_void);

        if let Some((mft, category)) = attached_mft {
            let mut out_mt: *mut c_void = std::ptr::null_mut();
            let _ = com_call_slot(mft, 18, 0, (&mut out_mt as *mut *mut c_void) as u64, 0);

            let (cur_mt, old_transforms, old_svc) = {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let s = &mut st.streams[idx];
                let old_xforms = std::mem::take(&mut s.transforms);
                let old_svc = std::mem::replace(&mut s.transform_service, mft as usize);
                com_call_add_ref(mft);
                s.transforms.push(TransformEntry {
                    transform: mft as usize,
                    category,
                    state: TransformState::Ready,
                    pending_flags: 0,
                    hidden: false,
                    min_buffer_size: 0,
                    attrs_initialized: false,
                });
                let p = s.current_type as *mut c_void;
                com_call_add_ref(p);
                (p, old_xforms, old_svc)
            };
            drop(old_transforms);
            if old_svc != 0 {
                com_call_release(old_svc as *mut c_void);
            }

            if !out_mt.is_null() {
                let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
                let _ = com_call_slot(out_mt, 32, cur_mt as usize as u64, 0, 0);
                com_call_release(out_mt);
            } else {
                let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
                let _ = com_call_slot(desired, 32, cur_mt as usize as u64, 0, 0);
            }
            update_media_type_from_upstream(cur_mt, input_type, inner.advanced_video_processing);
            com_call_release(cur_mt);
            com_call_release(input_type);
            return S_OK;
        }
    }

    com_call_release(input_type);
    MF_E_TOPO_CODEC_NOT_FOUND
}

unsafe extern "win64" fn src_reader_set_current_media_type(
    this: usize,
    index: u32,
    _reserved: *mut u32,
    p_type: *mut c_void,
) -> HRESULT {
    if p_type.is_null() {
        return E_POINTER;
    }
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let idx = match r.inner.resolve_single_stream_index(index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };

    let hr = try_set_compatible_native_type(&r.inner, idx, p_type);
    if hr == S_FALSE {
        try_create_decoder_for_stream(&r.inner, idx, p_type)
    } else {
        hr
    }
}

unsafe extern "win64" fn src_reader_set_current_position(
    this: usize,
    format: *const Guid,
    position: *const u8,
) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(fmt) = read_guid(format) else {
        return E_POINTER;
    };
    if position.is_null() {
        return E_POINTER;
    }

    let mut caps: u32 = 0;
    // IMFMediaSource::GetCharacteristics = slot 7
    let hr = com_call_slot(
        r.inner.source as *mut c_void,
        7,
        (&mut caps as *mut u32) as u64,
        0,
        0,
    );
    if hr < 0 {
        return hr;
    }
    if (caps & MFMEDIASOURCE_CAN_SEEK) == 0 {
        return MF_E_INVALIDREQUEST;
    }

    // Validate no pending sample requests or active flush, then flush all streams and set SEEKING.
    let (stream_count, old_responses) = {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.flushing {
            return MF_E_INVALIDREQUEST;
        }
        if st.streams.iter().any(|s| s.requests > 0) {
            return MF_E_INVALIDREQUEST;
        }
        st.seeking = true;
        let dropped = std::mem::take(&mut st.responses);
        for s in &mut st.streams {
            s.last_sample_ts = 0;
            s.state = StreamState::Ready;
            s.sample_requested = false;
            s.pending_stream_flags = 0;
        }
        (st.streams.len(), dropped)
    };
    drop(old_responses);

    // Flush transforms on every stream outside `state` lock.
    {
        let _guard = r.inner.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..stream_count {
            r.inner.notify_stream_transforms(i, MFT_MESSAGE_COMMAND_FLUSH, true);
        }
    }

    if r.inner.async_callback != 0 && r.inner.serial_queue != 0 {
        let mut pos_copy = [0u8; 24];
        let chr = PropVariantCopy(pos_copy.as_mut_ptr(), position);
        if chr < 0 {
            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.seeking = false;
            r.inner.state_cv.notify_all();
            return chr;
        }
        let cmd = create_async_cmd(AsyncOp::Seek {
            format: fmt,
            position: pos_copy,
        });
        let cb = create_reader_callback(CallbackKind::AsyncCommands, &r.inner);
        let qhr = MFPutWorkItem(r.inner.serial_queue, cb, cmd);
        com_call_release(cb);
        com_call_release(cmd);
        if qhr < 0 {
            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.seeking = false;
            r.inner.state_cv.notify_all();
        }
        return qhr;
    }

    // Synchronous seek: invoke Start() outside lock, then wait for MESourceSeeked/MESourceStarted.
    let hr = com_call_slot(
        r.inner.source as *mut c_void,
        9,
        r.inner.descriptor as u64,
        (&fmt as *const Guid) as u64,
        position as u64,
    );
    let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if hr < 0 {
        st.seeking = false;
        r.inner.state_cv.notify_all();
        return hr;
    }
    while st.seeking && !st.closing {
        st = r.inner.state_cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
    S_OK
}

unsafe extern "win64" fn src_reader_read_sample(
    this: usize,
    index: u32,
    control_flags: u32,
    pdw_actual_index: *mut u32,
    pdw_stream_flags: *mut u32,
    pll_timestamp: *mut i64,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };

    // Wait for any in-flight seek to complete.
    {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        while st.seeking && !st.closing {
            st = r.inner.state_cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    // Async mode path
    if r.inner.async_callback != 0 {
        if !pdw_actual_index.is_null()
            || !pdw_stream_flags.is_null()
            || !pll_timestamp.is_null()
            || !pp_sample.is_null()
        {
            return E_INVALIDARG;
        }
        {
            let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.flushing {
                return MF_E_NOTACCEPTING;
            }
        }
        let cmd = create_async_cmd(AsyncOp::Read {
            stream_index: index,
            flags: control_flags,
        });
        let cb = create_reader_callback(CallbackKind::AsyncCommands, &r.inner);
        let hr = MFPutWorkItem(r.inner.serial_queue, cb, cmd);
        com_call_release(cb);
        com_call_release(cmd);
        return hr;
    }

    // Synchronous mode path
    if pdw_stream_flags.is_null() || pp_sample.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_sample, std::ptr::null_mut());
    std::ptr::write_unaligned(pdw_stream_flags, 0);
    if !pll_timestamp.is_null() {
        std::ptr::write_unaligned(pll_timestamp, 0);
    }

    let idx = {
        let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match r.inner.get_stream_read_index(&st, index) {
            Ok(i) => i,
            Err(hr) => {
                if !pdw_actual_index.is_null() {
                    std::ptr::write_unaligned(pdw_actual_index, index);
                }
                std::ptr::write_unaligned(pdw_stream_flags, MF_SOURCE_READERF_ERROR);
                return hr;
            }
        }
    };
    if !pdw_actual_index.is_null() {
        std::ptr::write_unaligned(pdw_actual_index, idx as u32);
    }

    let start_hr = r.inner.ensure_source_started();
    if start_hr < 0 {
        std::ptr::write_unaligned(pdw_stream_flags, MF_SOURCE_READERF_ERROR);
        return start_hr;
    }

    if let Some((status, actual, sflags, ts, sample)) =
        r.inner.try_get_read_result(idx, control_flags)
    {
        if !pdw_actual_index.is_null() {
            std::ptr::write_unaligned(pdw_actual_index, actual);
        }
        std::ptr::write_unaligned(pdw_stream_flags, sflags);
        if !pll_timestamp.is_null() {
            std::ptr::write_unaligned(pll_timestamp, ts);
        }
        std::ptr::write_unaligned(pp_sample, sample);
        return status;
    }

    // Request samples until a response arrives or stream hits EOS.
    // Increment `requests` ONCE before waiting and balance it on every non-queued exit so
    // `SetCurrentPosition` is never wedged by a leaked pending request count.
    let request_counted = {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if SourceReaderInner::has_response_for_stream(&st, idx as u32)
            || st.streams[idx].state == StreamState::Eos
            || st.closing
        {
            false
        } else {
            st.streams[idx].requests += 1;
            true
        }
    };

    if request_counted {
        loop {
            let need_request = {
                let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if SourceReaderInner::has_response_for_stream(&st, idx as u32)
                    || st.streams[idx].state == StreamState::Eos
                    || st.closing
                {
                    break;
                }
                !st.streams[idx].sample_requested && !st.streams[idx].processing_sample
            };

            if need_request {
                let rhr = r.inner.request_sample_unlocked(idx);
                if rhr < 0 {
                    let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.streams[idx].requests = st.streams[idx].requests.saturating_sub(1);
                    std::ptr::write_unaligned(pdw_stream_flags, MF_SOURCE_READERF_ERROR);
                    return rhr;
                }
            }

            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if SourceReaderInner::has_response_for_stream(&st, idx as u32)
                || st.streams[idx].state == StreamState::Eos
                || st.closing
            {
                break;
            }
            // Only fail if the stream is attached and neither a request nor sample processing is active.
            if st.streams[idx].stream != 0
                && !st.streams[idx].sample_requested
                && !st.streams[idx].processing_sample
            {
                st.streams[idx].requests = st.streams[idx].requests.saturating_sub(1);
                std::ptr::write_unaligned(pdw_stream_flags, MF_SOURCE_READERF_ERROR);
                return E_UNEXPECTED;
            }
            st = r.inner.sample_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            if SourceReaderInner::has_response_for_stream(&st, idx as u32)
                || st.streams[idx].state == StreamState::Eos
                || st.closing
            {
                break;
            }
        }
    }

    if let Some(((status, actual, sflags, ts, sample), popped_from_queue)) =
        r.inner.try_get_read_result_inner(idx, control_flags)
    {
        if request_counted && !popped_from_queue {
            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.streams[idx].requests = st.streams[idx].requests.saturating_sub(1);
        }
        if !pdw_actual_index.is_null() {
            std::ptr::write_unaligned(pdw_actual_index, actual);
        }
        std::ptr::write_unaligned(pdw_stream_flags, sflags);
        if !pll_timestamp.is_null() {
            std::ptr::write_unaligned(pll_timestamp, ts);
        }
        std::ptr::write_unaligned(pp_sample, sample);
        return status;
    }

    if request_counted {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams[idx].requests = st.streams[idx].requests.saturating_sub(1);
    }

    S_OK
}

unsafe extern "win64" fn src_reader_flush(this: usize, index: u32) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };

    if r.inner.async_callback != 0 {
        let resolved_index = {
            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.flushing {
                return MF_E_INVALIDREQUEST;
            }
            // Validate stream index BEFORE setting `flushing`! (Fixes Wine reader.c ordering bug.)
            let resolved = if index == MF_SOURCE_READER_ALL_STREAMS {
                MF_SOURCE_READER_ALL_STREAMS
            } else {
                match r.inner.resolve_single_stream_index(index, st.streams.len()) {
                    Ok(i) => i as u32,
                    Err(hr) => return hr,
                }
            };
            st.flushing = true;
            resolved
        };

        let cmd = create_async_cmd(AsyncOp::Flush {
            stream_index: resolved_index,
        });
        let cb = create_reader_callback(CallbackKind::AsyncCommands, &r.inner);
        let hr = MFPutWorkItem(r.inner.serial_queue, cb, cmd);
        com_call_release(cb);
        com_call_release(cmd);
        if hr < 0 {
            let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.flushing = false;
        }
        return hr;
    }

    r.inner.flush_streams_sync(index)
}

unsafe extern "win64" fn src_reader_get_service_for_stream(
    this: usize,
    index: u32,
    service: *const Guid,
    riid: *const Guid,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if pp_object.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_object);
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(svc) = read_guid(service) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };

    let target: *mut c_void = if index == MF_SOURCE_READER_MEDIASOURCE {
        let p = r.inner.source as *mut c_void;
        com_call_add_ref(p);
        p
    } else {
        let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = match r.inner.resolve_single_stream_index(index, st.streams.len()) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let p = if st.streams[idx].transform_service != 0 {
            st.streams[idx].transform_service as *mut c_void
        } else if let Some(first) = st.streams[idx].transforms.first() {
            first.transform as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        com_call_add_ref(p);
        p
    };

    let hr = if svc == Guid::ZERO {
        com_call_qi(target, &iid, pp_object)
    } else {
        let mut gs: *mut c_void = std::ptr::null_mut();
        let qhr = com_call_qi(target, &IID_IMFGetService, &mut gs);
        if qhr >= 0 && !gs.is_null() {
            let ghr = com_call_slot(
                gs,
                3,
                (&svc as *const Guid) as u64,
                (&iid as *const Guid) as u64,
                pp_object as u64,
            );
            com_call_release(gs);
            ghr
        } else {
            qhr
        }
    };
    com_call_release(target);
    hr
}

unsafe extern "win64" fn src_reader_get_presentation_attribute(
    this: usize,
    index: u32,
    attr: *const Guid,
    pv: *mut u8,
) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(guid_attr) = read_guid(attr) else {
        return E_POINTER;
    };
    if pv.is_null() {
        return E_POINTER;
    }

    if index == MF_SOURCE_READER_MEDIASOURCE {
        if guid_attr == MF_SOURCE_READER_MEDIASOURCE_CHARACTERISTICS {
            let mut caps: u32 = 0;
            let hr = com_call_slot(
                r.inner.source as *mut c_void,
                7,
                (&mut caps as *mut u32) as u64,
                0,
                0,
            );
            if hr < 0 {
                return hr;
            }
            let mut raw = [0u8; 24];
            raw[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            raw[8..12].copy_from_slice(&caps.to_le_bytes());
            std::ptr::copy_nonoverlapping(raw.as_ptr(), pv, 24);
            return S_OK;
        }
        return com_call_slot(
            r.inner.descriptor as *mut c_void,
            3,
            (&guid_attr as *const Guid) as u64,
            pv as u64,
            0,
        );
    }

    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let idx = match r.inner.resolve_single_stream_index(index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };
    let mut selected: BOOL = FALSE;
    let mut sd: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        r.inner.descriptor as *mut c_void,
        34,
        idx as u64,
        (&mut selected as *mut BOOL) as u64,
        (&mut sd as *mut *mut c_void) as u64,
    );
    if hr < 0 || sd.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }
    let ghr = com_call_slot(sd, 3, (&guid_attr as *const Guid) as u64, pv as u64, 0);
    com_call_release(sd);
    ghr
}

// ============================================================================
// IMFSourceReaderEx methods (slots 13..16)
// ============================================================================

unsafe extern "win64" fn src_reader_set_native_media_type(
    this: usize,
    stream_index: u32,
    media_type: *mut c_void,
    pdw_stream_flags: *mut u32,
) -> HRESULT {
    if media_type.is_null() {
        return E_POINTER;
    }
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    if !pdw_stream_flags.is_null() {
        std::ptr::write_unaligned(pdw_stream_flags, 0);
    }
    let count = r.inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams.len();
    let idx = match r.inner.resolve_single_stream_index(stream_index, count) {
        Ok(i) => i,
        Err(hr) => return hr,
    };

    let mut handler: *mut c_void = std::ptr::null_mut();
    let hr = pd_get_stream_type_handler(r.inner.descriptor as *mut c_void, idx as u32, &mut handler);
    if hr < 0 || handler.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }
    let hr = com_call_slot(handler, 6, media_type as usize as u64, 0, 0);
    com_call_release(handler);
    if hr < 0 {
        return hr;
    }

    let mut flags = MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED;
    let (first_mft, cur_mt) = {
        let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mft = st.streams[idx].transforms.first().map(|t| {
            com_call_add_ref(t.transform as *mut c_void);
            t.transform as *mut c_void
        });
        let cur = st.streams[idx].current_type as *mut c_void;
        com_call_add_ref(cur);
        (mft, cur)
    };

    if let Some(mft) = first_mft {
        let _guard = r.inner.transform_lock.lock().unwrap_or_else(|e| e.into_inner());
        match SourceReaderInner::update_downstream_input_type(mft, media_type) {
            Ok(out_changed) => {
                if out_changed {
                    flags |= MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                    let mut out_mt: *mut c_void = std::ptr::null_mut();
                    if com_call_slot(mft, 18, 0, (&mut out_mt as *mut *mut c_void) as u64, 0) >= 0
                        && !out_mt.is_null()
                    {
                        let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
                        let _ = com_call_slot(out_mt, 32, cur_mt as usize as u64, 0, 0);
                        com_call_release(out_mt);
                    }
                }
            }
            Err(_) => {
                // Transform rejected new native type: clear transform chain & reflect native type
                // outside `state` lock.
                let (old_transforms, old_svc) = {
                    let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    let s = &mut st.streams[idx];
                    (
                        std::mem::take(&mut s.transforms),
                        std::mem::replace(&mut s.transform_service, 0),
                    )
                };
                drop(old_transforms);
                if old_svc != 0 {
                    com_call_release(old_svc as *mut c_void);
                }
                flags |= MF_SOURCE_READERF_ALLEFFECTSREMOVED
                    | MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
                let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
                let _ = com_call_slot(media_type, 32, cur_mt as usize as u64, 0, 0);
            }
        }
        com_call_release(mft);
    } else {
        let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
        let _ = com_call_slot(media_type, 32, cur_mt as usize as u64, 0, 0);
        flags |= MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED;
    }
    com_call_release(cur_mt);

    if !pdw_stream_flags.is_null() {
        std::ptr::write_unaligned(pdw_stream_flags, flags);
    }
    S_OK
}

// Do not attach a transform until it has a usable output type. Some MFTs
// return the exact interface passed to SetInputType or SetOutputType, so
// snapshot the negotiated type before replacing the reader's current type.
unsafe fn negotiate_transform_output(
    mft: *mut c_void,
    current: *mut c_void,
) -> Result<ComPtr, HRESULT> {
    let mut output: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(mft, 18, 0, (&mut output as *mut *mut c_void) as u64, 0);
    if hr < 0 || output.is_null() {
        let set_hr = com_call_slot(mft, 16, 0, current as u64, 0);
        if set_hr < 0 {
            let mut available: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(mft, 14, 0, 0, (&mut available as *mut *mut c_void) as u64);
            if hr < 0 {
                return Err(set_hr);
            }
            let available = ComPtr::from_raw(available).ok_or(E_UNEXPECTED)?;
            let hr = com_call_slot(mft, 16, 0, available.as_ptr() as u64, 0);
            if hr < 0 {
                return Err(hr);
            }
        }
        output = std::ptr::null_mut();
        let hr = com_call_slot(mft, 18, 0, (&mut output as *mut *mut c_void) as u64, 0);
        if hr < 0 {
            return Err(hr);
        }
    }
    let output = ComPtr::from_raw(output).ok_or(E_UNEXPECTED)?;
    ComPtr::from_raw(clone_media_type(output.as_ptr())?).ok_or(E_UNEXPECTED)
}

unsafe extern "win64" fn src_reader_add_transform_for_stream(
    this: usize,
    stream_index: u32,
    p_transform_or_activate: *mut c_void,
) -> HRESULT {
    if p_transform_or_activate.is_null() {
        return E_POINTER;
    }
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let (idx, cur_mt) = {
        let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = match r.inner.resolve_single_stream_index(stream_index, st.streams.len()) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let p = st.streams[idx].current_type as *mut c_void;
        com_call_add_ref(p);
        (idx, p)
    };

    // Resolve IMFTransform directly or via IMFActivate::ActivateObject.
    let mut mft: *mut c_void = std::ptr::null_mut();
    let mut hr = com_call_qi(p_transform_or_activate, &IID_IMFTransform, &mut mft);
    if hr < 0 || mft.is_null() {
        let mut act: *mut c_void = std::ptr::null_mut();
        hr = com_call_qi(p_transform_or_activate, &IID_IMFActivate, &mut act);
        if hr >= 0 && !act.is_null() {
            hr = com_call_slot(
                act,
                33,
                (&IID_IMFTransform as *const Guid) as u64,
                (&mut mft as *mut *mut c_void) as u64,
                0,
            );
            com_call_release(act);
        }
    }
    if hr < 0 || mft.is_null() {
        com_call_release(cur_mt);
        return if hr < 0 { hr } else { E_NOINTERFACE };
    }

    // Attempt to negotiate input type if the caller hasn't already configured one on the MFT.
    let mut existing_in: *mut c_void = std::ptr::null_mut();
    if com_call_slot(mft, 17, 0, (&mut existing_in as *mut *mut c_void) as u64, 0) >= 0
        && !existing_in.is_null()
    {
        com_call_release(existing_in);
    } else {
        let set_in_hr = com_call_slot(mft, 15, 0, cur_mt as usize as u64, 0);
        if set_in_hr < 0 {
            com_call_release(mft);
            com_call_release(cur_mt);
            return MF_E_INVALIDMEDIATYPE;
        }
    }

    let negotiated = negotiate_transform_output(mft, cur_mt);
    com_call_release(cur_mt);
    let output = match negotiated {
        Ok(output) => output,
        Err(hr) => {
            com_call_release(mft);
            return hr;
        }
    };

    // Keep AddRef and Release callbacks outside the reader mutex.
    let Some(transform) = ComPtr::from_raw(mft) else {
        return E_UNEXPECTED;
    };
    let service = transform.clone();
    let previous = {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let s = &mut st.streams[idx];
        if s.transforms.try_reserve(1).is_err() {
            return crate::types::E_OUTOFMEMORY;
        }
        if s.transform_service == 0 {
            s.transform_service = service.into_raw() as usize;
        }
        s.transforms.push(TransformEntry {
            transform: transform.into_raw() as usize,
            category: MFT_CATEGORY_OTHER,
            state: TransformState::Ready,
            pending_flags: 0,
            hidden: false,
            min_buffer_size: 0,
            attrs_initialized: false,
        });
        std::mem::replace(&mut s.current_type, output.into_raw() as usize)
    };
    com_call_release(previous as *mut c_void);
    S_OK
}

unsafe extern "win64" fn src_reader_remove_all_transforms_for_stream(
    this: usize,
    stream_index: u32,
) -> HRESULT {
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let (idx, cur_mt, old_transforms, old_svc) = {
        let mut st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = match r.inner.resolve_single_stream_index(stream_index, st.streams.len()) {
            Ok(i) => i,
            Err(hr) => return hr,
        };
        let s = &mut st.streams[idx];
        let old_xforms = std::mem::take(&mut s.transforms);
        let old_svc = std::mem::replace(&mut s.transform_service, 0);
        let p = s.current_type as *mut c_void;
        com_call_add_ref(p);
        (idx, p, old_xforms, old_svc)
    };
    drop(old_transforms);
    if old_svc != 0 {
        com_call_release(old_svc as *mut c_void);
    }

    // Restore stream.current_type from source's current native media type.
    let mut handler: *mut c_void = std::ptr::null_mut();
    if pd_get_stream_type_handler(r.inner.descriptor as *mut c_void, idx as u32, &mut handler) >= 0
        && !handler.is_null()
    {
        let mut native_mt: *mut c_void = std::ptr::null_mut();
        if com_call_slot(handler, 7, (&mut native_mt as *mut *mut c_void) as u64, 0, 0) >= 0
            && !native_mt.is_null()
        {
            let _ = com_call_slot(cur_mt, 20, 0, 0, 0);
            let _ = com_call_slot(native_mt, 32, cur_mt as usize as u64, 0, 0);
            com_call_release(native_mt);
        }
        com_call_release(handler);
    }
    com_call_release(cur_mt);
    S_OK
}

unsafe extern "win64" fn src_reader_get_transform_for_stream(
    this: usize,
    stream_index: u32,
    transform_index: u32,
    p_category: *mut Guid,
    pp_transform: *mut *mut c_void,
) -> HRESULT {
    if pp_transform.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_transform);
    let Some(r) = reader_ref(this) else {
        return E_INVALIDARG;
    };
    let st = r.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let idx = match r.inner.resolve_single_stream_index(stream_index, st.streams.len()) {
        Ok(i) => i,
        Err(hr) => return hr,
    };

    let Some(entry) = st.streams[idx]
        .transforms
        .iter()
        .filter(|e| !e.hidden)
        .nth(transform_index as usize)
    else {
        return MF_E_INVALIDINDEX;
    };

    if !p_category.is_null() {
        std::ptr::write_unaligned(p_category, entry.category);
    }
    let p = entry.transform as *mut c_void;
    com_call_add_ref(p);
    std::ptr::write_unaligned(pp_transform, p);
    S_OK
}

fn source_reader_vtable() -> &'static [usize; 17] {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            src_reader_qi as *const () as usize,
            src_reader_add_ref as *const () as usize,
            src_reader_release as *const () as usize,
            src_reader_get_stream_selection as *const () as usize,
            src_reader_set_stream_selection as *const () as usize,
            src_reader_get_native_media_type as *const () as usize,
            src_reader_get_current_media_type as *const () as usize,
            src_reader_set_current_media_type as *const () as usize,
            src_reader_set_current_position as *const () as usize,
            src_reader_read_sample as *const () as usize,
            src_reader_flush as *const () as usize,
            src_reader_get_service_for_stream as *const () as usize,
            src_reader_get_presentation_attribute as *const () as usize,
            src_reader_set_native_media_type as *const () as usize,
            src_reader_add_transform_for_stream as *const () as usize,
            src_reader_remove_all_transforms_for_stream as *const () as usize,
            src_reader_get_transform_for_stream as *const () as usize,
        ])
    })
}

// ============================================================================
// Factory Entry Points
// ============================================================================

unsafe fn find_first_stream_index(pd: *mut c_void, count: u32, major: &Guid) -> u32 {
    for i in 0..count {
        let mut handler: *mut c_void = std::ptr::null_mut();
        if pd_get_stream_type_handler(pd, i, &mut handler) >= 0 && !handler.is_null() {
            let mut mt_major = Guid::ZERO;
            let hr = com_call_slot(handler, 8, (&mut mt_major as *mut Guid) as u64, 0, 0);
            com_call_release(handler);
            if hr >= 0 && mt_major == *major {
                return i;
            }
        }
    }
    MF_SOURCE_READER_INVALID_STREAM_INDEX
}

// Wine 12.0-rc2 dlls/mfreadwrite/reader.c, create_source_reader_from_source.
// Copyright 2014 Austin English, LGPL-2.1-or-later. A stream need not have a
// current type yet. Its first advertised native type initializes the reader.
unsafe fn initial_streams(pd: *mut c_void, count: u32) -> Result<Vec<MediaStreamEntry>, HRESULT> {
    let mut streams = Vec::new();
    for i in 0..count {
        let mut selected: BOOL = FALSE;
        let mut sd: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(
            pd,
            34,
            i as u64,
            (&mut selected as *mut BOOL) as u64,
            (&mut sd as *mut *mut c_void) as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        let sd = ComPtr::from_raw(sd).ok_or(E_UNEXPECTED)?;
        let mut stream_id = i;
        let _ = com_call_slot(sd.as_ptr(), 33, (&mut stream_id as *mut u32) as u64, 0, 0);
        let mut handler: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(sd.as_ptr(), 34, (&mut handler as *mut *mut c_void) as u64, 0, 0);
        if hr < 0 {
            return Err(hr);
        }
        let handler = ComPtr::from_raw(handler).ok_or(E_UNEXPECTED)?;
        let mut native: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(handler.as_ptr(), 5, 0, (&mut native as *mut *mut c_void) as u64, 0);
        if hr < 0 {
            return Err(hr);
        }
        let native = ComPtr::from_raw(native).ok_or(E_UNEXPECTED)?;

        // The count is supplied by guest COM. Grow fallibly as descriptors
        // arrive rather than allocating the full claimed size up front.
        streams.try_reserve(1).map_err(|_| crate::types::E_OUTOFMEMORY)?;
        streams.push(MediaStreamEntry {
            id: stream_id,
            stream: 0,
            current_type: clone_media_type(native.as_ptr())? as usize,
            transform_service: 0,
            transforms: Vec::new(),
            state: StreamState::Ready,
            sample_requested: false,
            processing_sample: false,
            stopped: false,
            requests: 0,
            last_sample_ts: 0,
            pending_stream_flags: 0,
        });
    }
    Ok(streams)
}

/// Create an `IMFSourceReader` / `IMFSourceReaderEx` wrapping an `IMFMediaSource`.
///
/// Based on Wine 12.0-rc2 `dlls/mfreadwrite/reader.c` `create_source_reader_from_source`
/// (LGPL-2.1-or-later).
pub unsafe fn create_source_reader_from_media_source(
    p_media_source: *mut c_void,
    p_attributes: *mut c_void,
    pp_source_reader: *mut *mut c_void,
) -> HRESULT {
    create_source_reader_from_media_source_ex(
        p_media_source,
        p_attributes,
        &IID_IMFSourceReader,
        pp_source_reader,
    )
}

pub unsafe fn create_source_reader_from_media_source_ex(
    p_media_source: *mut c_void,
    p_attributes: *mut c_void,
    riid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_reader(p_media_source, p_attributes, riid, ppv, false)
}

pub(super) unsafe fn create_reader_from_resolved_source(
    source: *mut c_void,
    attributes: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    create_reader(source, attributes, &IID_IMFSourceReader, out, true)
}

unsafe fn create_reader(
    p_media_source: *mut c_void,
    p_attributes: *mut c_void,
    riid: &Guid,
    ppv: *mut *mut c_void,
    owns_source: bool,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if p_media_source.is_null() {
        return E_INVALIDARG;
    }

    // QI for IMFMediaSource to ensure valid interface & hold AddRef'd pointer.
    let mut source: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(p_media_source, &IID_IMFMediaSource, &mut source);
    if hr < 0 || source.is_null() {
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }

    // IMFMediaSource::CreatePresentationDescriptor = slot 8
    let mut pd: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(source, 8, (&mut pd as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || pd.is_null() {
        com_call_release(source);
        return if hr < 0 { hr } else { E_UNEXPECTED };
    }

    // IMFPresentationDescriptor::GetStreamDescriptorCount = slot 33
    let mut stream_count: u32 = 0;
    let hr = com_call_slot(pd, 33, (&mut stream_count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        com_call_release(pd);
        com_call_release(source);
        return hr;
    }

    let streams = match initial_streams(pd, stream_count) {
        Ok(streams) => streams,
        Err(hr) => {
            com_call_release(pd);
            com_call_release(source);
            return hr;
        }
    };

    // Build internal IMFAttributes copy.
    let mut attrs: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs, 8);
    if hr < 0 {
        com_call_release(pd);
        com_call_release(source);
        return hr;
    }
    if !p_attributes.is_null() {
        let mut src_attrs: *mut c_void = std::ptr::null_mut();
        let hr = com_call_qi(p_attributes, &IID_IMFAttributes, &mut src_attrs);
        let hr = if hr < 0 {
            hr
        } else if let Some(src_attrs) = ComPtr::from_raw(src_attrs) {
            com_call_slot(src_attrs.as_ptr(), 32, attrs as u64, 0, 0)
        } else {
            E_UNEXPECTED
        };
        if hr < 0 {
            com_call_release(attrs);
            com_call_release(pd);
            com_call_release(source);
            return hr;
        }
    }

    // Parse reader configuration attributes.
    let mut async_callback: *mut c_void = std::ptr::null_mut();
    let _ = com_call_slot(
        attrs,
        17,
        (&MF_SOURCE_READER_ASYNC_CALLBACK as *const Guid) as u64,
        (&IID_IMFSourceReaderCallback as *const Guid) as u64,
        (&mut async_callback as *mut *mut c_void) as u64,
    );

    let mut device_manager: *mut c_void = std::ptr::null_mut();
    let _ = com_call_slot(
        attrs,
        17,
        (&MF_SOURCE_READER_D3D_MANAGER as *const Guid) as u64,
        (&IID_IUnknown as *const Guid) as u64,
        (&mut device_manager as *mut *mut c_void) as u64,
    );

    let mut val: u32 = 0;
    let disable_converters = com_call_slot(
        attrs,
        7,
        (&MF_READWRITE_DISABLE_CONVERTERS as *const Guid) as u64,
        (&mut val as *mut u32) as u64,
        0,
    ) >= 0
        && val != 0;

    val = 0;
    let adv_vp = com_call_slot(
        attrs,
        7,
        (&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING as *const Guid) as u64,
        (&mut val as *mut u32) as u64,
        0,
    ) >= 0
        && val != 0;

    val = 0;
    let _enable_vp = com_call_slot(
        attrs,
        7,
        (&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING as *const Guid) as u64,
        (&mut val as *mut u32) as u64,
        0,
    ) >= 0
        && val != 0;

    val = 0;
    let disconnect_on_shutdown = com_call_slot(
        attrs,
        7,
        (&MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN as *const Guid) as u64,
        (&mut val as *mut u32) as u64,
        0,
    ) >= 0
        && val != 0;

    // Allocate serial work queue when async callback is configured.
    let mut serial_queue: u32 = 0;
    if !async_callback.is_null() {
        let qhr = MFAllocateSerialWorkQueue(MFASYNC_CALLBACK_QUEUE_MULTITHREADED, &mut serial_queue);
        if qhr < 0 {
            com_call_release(async_callback);
            if !device_manager.is_null() {
                com_call_release(device_manager);
            }
            com_call_release(attrs);
            com_call_release(pd);
            com_call_release(source);
            return qhr;
        }
    }

    let first_video = find_first_stream_index(pd, stream_count, &MF_MEDIA_TYPE_VIDEO);
    let first_audio = find_first_stream_index(pd, stream_count, &MF_MEDIA_TYPE_AUDIO);

    let inner = Arc::new(SourceReaderInner {
        source: source as usize,
        descriptor: pd as usize,
        attributes: attrs as usize,
        async_callback: async_callback as usize,
        device_manager: device_manager as usize,
        serial_queue,
        first_video_stream_index: first_video,
        first_audio_stream_index: first_audio,
        shutdown_on_release: owns_source || !disconnect_on_shutdown,
        disable_converters,
        advanced_video_processing: adv_vp,
        state: Mutex::new(ReaderState {
            source_state: SourceState::Stopped,
            seeking: false,
            flushing: false,
            closing: false,
            streams,
            responses: VecDeque::new(),
            source_start_hr: S_OK,
        }),
        transform_lock: Mutex::new(()),
        sample_cv: Condvar::new(),
        state_cv: Condvar::new(),
    });

    // Subscribe to media source events (IMFMediaEventGenerator::BeginGetEvent = slot 4).
    let src_cb = create_reader_callback(CallbackKind::SourceEvents, &inner);
    let bhr = com_call_slot(source, 4, src_cb as usize as u64, source as usize as u64, 0);
    com_call_release(src_cb);
    if bhr < 0 {
        return bhr;
    }

    let com_obj = Box::into_raw(Box::new(SourceReaderCom {
        vtbl: source_reader_vtable().as_ptr(),
        public_refs: AtomicU32::new(1),
        inner,
    })) as *mut c_void;

    let qhr = com_call_qi(com_obj, riid, ppv);
    com_call_release(com_obj);
    qhr
}
