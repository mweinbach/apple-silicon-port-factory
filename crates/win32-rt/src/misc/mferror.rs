// Ported from Wine 11.23 dlls/mferror/ (LGPL-2.1-or-later)
//! `mferror.dll`: Microsoft Media Foundation canonical error resource & message table DLL.
//!
//! Provides `DllCanUnloadNow`, `DllGetClassObject`, canonical `MF_E_*` / `MF_S_*` / `MF_I_*`
//! constants, and [`lookup_message`] for resolving Media Foundation `HRESULT` descriptions.

use std::ffi::c_void;

use crate::com::{write_null_out, Guid};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// Canonical Media Foundation HRESULT Constants (mferror.h / mferror.mc)
// ============================================================================

pub const MF_E_PLATFORM_NOT_INITIALIZED: HRESULT = 0xC00D_36B0u32 as HRESULT;
pub const MF_E_BUFFERTOOSMALL: HRESULT = 0xC00D_36B1u32 as HRESULT;
pub const MF_E_INVALIDREQUEST: HRESULT = 0xC00D_36B2u32 as HRESULT;
pub const MF_E_INVALIDSTREAMNUMBER: HRESULT = 0xC00D_36B3u32 as HRESULT;
pub const MF_E_INVALIDMEDIATYPE: HRESULT = 0xC00D_36B4u32 as HRESULT;
pub const MF_E_NOTACCEPTING: HRESULT = 0xC00D_36B5u32 as HRESULT;
pub const MF_E_NOT_INITIALIZED: HRESULT = 0xC00D_36B6u32 as HRESULT;
pub const MF_E_UNSUPPORTED_REPRESENTATION: HRESULT = 0xC00D_36B7u32 as HRESULT;
pub const MF_E_NO_MORE_TYPES: HRESULT = 0xC00D_36B9u32 as HRESULT;
pub const MF_E_UNSUPPORTED_SERVICE: HRESULT = 0xC00D_36BAu32 as HRESULT;
pub const MF_E_UNEXPECTED: HRESULT = 0xC00D_36BBu32 as HRESULT;
pub const MF_E_INVALIDNAME: HRESULT = 0xC00D_36BCu32 as HRESULT;
pub const MF_E_INVALIDTYPE: HRESULT = 0xC00D_36BDu32 as HRESULT;
pub const MF_E_INVALID_FILE_FORMAT: HRESULT = 0xC00D_36BEu32 as HRESULT;
pub const MF_E_INVALIDINDEX: HRESULT = 0xC00D_36BFu32 as HRESULT;
pub const MF_E_INVALID_TIMESTAMP: HRESULT = 0xC00D_36C0u32 as HRESULT;
pub const MF_E_UNSUPPORTED_SCHEME: HRESULT = 0xC00D_36C3u32 as HRESULT;
pub const MF_E_UNSUPPORTED_BYTESTREAM_TYPE: HRESULT = 0xC00D_36C4u32 as HRESULT;
pub const MF_E_UNSUPPORTED_TIME_FORMAT: HRESULT = 0xC00D_36C5u32 as HRESULT;
pub const MF_E_NO_SAMPLE_TIMESTAMP: HRESULT = 0xC00D_36C8u32 as HRESULT;
pub const MF_E_NO_SAMPLE_DURATION: HRESULT = 0xC00D_36C9u32 as HRESULT;
pub const MF_E_INVALID_STREAM_DATA: HRESULT = 0xC00D_36CBu32 as HRESULT;
pub const MF_E_RT_UNAVAILABLE: HRESULT = 0xC00D_36CFu32 as HRESULT;
pub const MF_E_UNSUPPORTED_RATE: HRESULT = 0xC00D_36D0u32 as HRESULT;
pub const MF_E_THINNING_UNSUPPORTED: HRESULT = 0xC00D_36D1u32 as HRESULT;
pub const MF_E_REVERSE_UNSUPPORTED: HRESULT = 0xC00D_36D2u32 as HRESULT;
pub const MF_E_UNSUPPORTED_RATE_TRANSITION: HRESULT = 0xC00D_36D3u32 as HRESULT;
pub const MF_E_RATE_CHANGE_PREEMPTED: HRESULT = 0xC00D_36D4u32 as HRESULT;
pub const MF_E_NOT_FOUND: HRESULT = 0xC00D_36D5u32 as HRESULT;
pub const MF_E_NOT_AVAILABLE: HRESULT = 0xC00D_36D6u32 as HRESULT;
pub const MF_E_NO_CLOCK: HRESULT = 0xC00D_36D7u32 as HRESULT;
pub const MF_S_MULTIPLE_BEGIN: HRESULT = 0x000D_36D8u32 as HRESULT;
pub const MF_E_MULTIPLE_BEGIN: HRESULT = 0xC00D_36D9u32 as HRESULT;
pub const MF_E_MULTIPLE_SUBSCRIBERS: HRESULT = 0xC00D_36DAu32 as HRESULT;
pub const MF_E_TIMER_ORPHANED: HRESULT = 0xC00D_36DBu32 as HRESULT;
pub const MF_E_STATE_TRANSITION_PENDING: HRESULT = 0xC00D_36DCu32 as HRESULT;
pub const MF_E_UNSUPPORTED_STATE_TRANSITION: HRESULT = 0xC00D_36DDu32 as HRESULT;
pub const MF_E_UNRECOVERABLE_ERROR_OCCURRED: HRESULT = 0xC00D_36DEu32 as HRESULT;
pub const MF_E_SAMPLE_HAS_TOO_MANY_BUFFERS: HRESULT = 0xC00D_36DFu32 as HRESULT;
pub const MF_E_SAMPLE_NOT_WRITABLE: HRESULT = 0xC00D_36E0u32 as HRESULT;
pub const MF_E_INVALID_KEY: HRESULT = 0xC00D_36E2u32 as HRESULT;
pub const MF_E_BAD_STARTUP_VERSION: HRESULT = 0xC00D_36E3u32 as HRESULT;
pub const MF_E_UNSUPPORTED_CAPTION: HRESULT = 0xC00D_36E4u32 as HRESULT;
pub const MF_E_INVALID_POSITION: HRESULT = 0xC00D_36E5u32 as HRESULT;
pub const MF_E_ATTRIBUTENOTFOUND: HRESULT = 0xC00D_36E6u32 as HRESULT;
pub const MF_E_PROPERTY_TYPE_NOT_ALLOWED: HRESULT = 0xC00D_36E7u32 as HRESULT;
pub const MF_E_PROPERTY_TYPE_NOT_SUPPORTED: HRESULT = 0xC00D_36E8u32 as HRESULT;
pub const MF_E_PROPERTY_EMPTY: HRESULT = 0xC00D_36E9u32 as HRESULT;
pub const MF_E_PROPERTY_NOT_EMPTY: HRESULT = 0xC00D_36EAu32 as HRESULT;
pub const MF_E_PROPERTY_VECTOR_NOT_ALLOWED: HRESULT = 0xC00D_36EBu32 as HRESULT;
pub const MF_E_PROPERTY_VECTOR_REQUIRED: HRESULT = 0xC00D_36ECu32 as HRESULT;
pub const MF_E_OPERATION_CANCELLED: HRESULT = 0xC00D_36EDu32 as HRESULT;
pub const MF_E_BYTESTREAM_NOT_SEEKABLE: HRESULT = 0xC00D_36EEu32 as HRESULT;
pub const MF_E_DISABLED_IN_SAFEMODE: HRESULT = 0xC00D_36EFu32 as HRESULT;
pub const MF_E_CANNOT_PARSE_BYTESTREAM: HRESULT = 0xC00D_36F0u32 as HRESULT;
pub const MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS: HRESULT = 0xC00D_36F1u32 as HRESULT;
pub const MF_E_BYTESTREAM_UNKNOWN_LENGTH: HRESULT = 0xC00D_36FBu32 as HRESULT;
pub const MF_E_INVALID_WORKQUEUE: HRESULT = 0xC00D_36FFu32 as HRESULT;
pub const MF_E_OUT_OF_RANGE: HRESULT = 0xC00D_3702u32 as HRESULT;

// ASF container HRESULTs
pub const MF_S_ASF_PARSEINPROGRESS: HRESULT = 0x400D_3A98u32 as HRESULT;
pub const MF_E_ASF_PARSINGINCOMPLETE: HRESULT = 0xC00D_3A98u32 as HRESULT;
pub const MF_E_ASF_MISSINGDATA: HRESULT = 0xC00D_3A99u32 as HRESULT;
pub const MF_E_ASF_INVALIDDATA: HRESULT = 0xC00D_3A9Au32 as HRESULT;
pub const MF_E_ASF_OPAQUEPACKET: HRESULT = 0xC00D_3A9Bu32 as HRESULT;
pub const MF_E_ASF_NOINDEX: HRESULT = 0xC00D_3A9Cu32 as HRESULT;
pub const MF_E_ASF_OUTOFRANGE: HRESULT = 0xC00D_3A9Du32 as HRESULT;
pub const MF_E_ASF_INDEXNOTLOADED: HRESULT = 0xC00D_3A9Eu32 as HRESULT;
pub const MF_E_ASF_TOO_MANY_PAYLOADS: HRESULT = 0xC00D_3A9Fu32 as HRESULT;
pub const MF_E_ASF_UNSUPPORTED_STREAM_TYPE: HRESULT = 0xC00D_3AA0u32 as HRESULT;
pub const MF_E_ASF_DROPPED_PACKET: HRESULT = 0xC00D_3AA1u32 as HRESULT;

// Media source / event HRESULTs
pub const MF_E_NO_EVENTS_AVAILABLE: HRESULT = 0xC00D_3E80u32 as HRESULT;
pub const MF_E_INVALID_STATE_TRANSITION: HRESULT = 0xC00D_3E82u32 as HRESULT;
pub const MF_E_END_OF_STREAM: HRESULT = 0xC00D_3E84u32 as HRESULT;
pub const MF_E_SHUTDOWN: HRESULT = 0xC00D_3E85u32 as HRESULT;
pub const MF_E_NO_DURATION: HRESULT = 0xC00D_3E8Au32 as HRESULT;
pub const MF_E_INVALID_FORMAT: HRESULT = 0xC00D_3E8Cu32 as HRESULT;
pub const MF_E_PROPERTY_NOT_FOUND: HRESULT = 0xC00D_3E8Du32 as HRESULT;
pub const MF_E_PROPERTY_READ_ONLY: HRESULT = 0xC00D_3E8Eu32 as HRESULT;
pub const MF_E_PROPERTY_NOT_ALLOWED: HRESULT = 0xC00D_3E8Fu32 as HRESULT;
pub const MF_E_MEDIA_SOURCE_NOT_STARTED: HRESULT = 0xC00D_3E91u32 as HRESULT;
pub const MF_E_UNSUPPORTED_FORMAT: HRESULT = 0xC00D_3E98u32 as HRESULT;
pub const MF_E_MEDIA_SOURCE_WRONGSTATE: HRESULT = 0xC00D_3E9Bu32 as HRESULT;
pub const MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED: HRESULT = 0xC00D_3E9Cu32 as HRESULT;
pub const MF_E_UNSUPPORTED_CHARACTERISTICS: HRESULT = 0xC00D_3E9Eu32 as HRESULT;

// Media sink HRESULTs
pub const MF_E_STREAMSINK_REMOVED: HRESULT = 0xC00D_4A38u32 as HRESULT;
pub const MF_E_STREAMSINKS_OUT_OF_SYNC: HRESULT = 0xC00D_4A3Au32 as HRESULT;
pub const MF_E_STREAMSINKS_FIXED: HRESULT = 0xC00D_4A3Bu32 as HRESULT;
pub const MF_E_STREAMSINK_EXISTS: HRESULT = 0xC00D_4A3Cu32 as HRESULT;
pub const MF_E_SAMPLEALLOCATOR_CANCELED: HRESULT = 0xC00D_4A3Du32 as HRESULT;
pub const MF_E_SAMPLEALLOCATOR_EMPTY: HRESULT = 0xC00D_4A3Eu32 as HRESULT;
pub const MF_E_SINK_ALREADYSTOPPED: HRESULT = 0xC00D_4A3Fu32 as HRESULT;
pub const MF_E_ASF_FILESINK_BITRATE_UNKNOWN: HRESULT = 0xC00D_4A40u32 as HRESULT;
pub const MF_E_SINK_NO_STREAMS: HRESULT = 0xC00D_4A41u32 as HRESULT;
pub const MF_S_SINK_NOT_FINALIZED: HRESULT = 0x000D_4A42u32 as HRESULT;
pub const MF_E_METADATA_TOO_LONG: HRESULT = 0xC00D_4A43u32 as HRESULT;
pub const MF_E_SINK_NO_SAMPLES_PROCESSED: HRESULT = 0xC00D_4A44u32 as HRESULT;
pub const MF_E_SINK_HEADERS_NOT_FOUND: HRESULT = 0xC00D_4A45u32 as HRESULT;

// Topology & transform HRESULTs
pub const MF_E_TOPO_INVALID_OPTIONAL_NODE: HRESULT = 0xC00D_520Eu32 as HRESULT;
pub const MF_E_TOPO_CANNOT_FIND_DECRYPTOR: HRESULT = 0xC00D_5211u32 as HRESULT;
pub const MF_E_TOPO_CODEC_NOT_FOUND: HRESULT = 0xC00D_5212u32 as HRESULT;
pub const MF_E_TOPO_CANNOT_CONNECT: HRESULT = 0xC00D_5213u32 as HRESULT;
pub const MF_E_TOPO_UNSUPPORTED: HRESULT = 0xC00D_5214u32 as HRESULT;
pub const MF_E_TOPO_INVALID_TIME_ATTRIBUTES: HRESULT = 0xC00D_5215u32 as HRESULT;
pub const MF_E_TOPO_LOOPS_IN_TOPOLOGY: HRESULT = 0xC00D_5216u32 as HRESULT;
pub const MF_E_TOPO_MISSING_PRESENTATION_DESCRIPTOR: HRESULT = 0xC00D_5217u32 as HRESULT;
pub const MF_E_TOPO_MISSING_STREAM_DESCRIPTOR: HRESULT = 0xC00D_5218u32 as HRESULT;
pub const MF_E_TOPO_STREAM_DESCRIPTOR_NOT_SELECTED: HRESULT = 0xC00D_5219u32 as HRESULT;
pub const MF_E_TOPO_MISSING_SOURCE: HRESULT = 0xC00D_521Au32 as HRESULT;
pub const MF_E_TOPO_SINK_ACTIVATES_UNSUPPORTED: HRESULT = 0xC00D_521Bu32 as HRESULT;
pub const MF_E_TRANSFORM_TYPE_NOT_SET: HRESULT = 0xC00D_6D60u32 as HRESULT;
pub const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D_6D61u32 as HRESULT;
pub const MF_E_TRANSFORM_INPUT_REMAINING: HRESULT = 0xC00D_6D62u32 as HRESULT;
pub const MF_E_TRANSFORM_PROFILE_MISSING: HRESULT = 0xC00D_6D63u32 as HRESULT;
pub const MF_E_TRANSFORM_PROFILE_INVALID_OR_CORRUPT: HRESULT = 0xC00D_6D64u32 as HRESULT;
pub const MF_E_TRANSFORM_PROFILE_TRUNCATED: HRESULT = 0xC00D_6D65u32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_PID_NOT_RECOGNIZED: HRESULT = 0xC00D_6D66u32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_VARIANT_TYPE_WRONG: HRESULT = 0xC00D_6D67u32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_NOT_WRITEABLE: HRESULT = 0xC00D_6D68u32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_ARRAY_VALUE_WRONG_NUM_DIM: HRESULT = 0xC00D_6D69u32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_VALUE_SIZE_WRONG: HRESULT = 0xC00D_6D6Au32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_VALUE_OUT_OF_RANGE: HRESULT = 0xC00D_6D6Bu32 as HRESULT;
pub const MF_E_TRANSFORM_PROPERTY_VALUE_INCOMPATIBLE: HRESULT = 0xC00D_6D6Cu32 as HRESULT;
pub const MF_E_TRANSFORM_NOT_POSSIBLE_FOR_CURRENT_OUTPUT_MEDIATYPE: HRESULT =
    0xC00D_6D6Du32 as HRESULT;
pub const MF_E_TRANSFORM_NOT_POSSIBLE_FOR_CURRENT_INPUT_MEDIATYPE: HRESULT =
    0xC00D_6D6Eu32 as HRESULT;
pub const MF_E_TRANSFORM_NOT_POSSIBLE_FOR_CURRENT_MEDIATYPE_COMBINATION: HRESULT =
    0xC00D_6D6Fu32 as HRESULT;
pub const MF_E_TRANSFORM_CONFLICTS_WITH_OTHER_CURRENTLY_ENABLED_FEATURES: HRESULT =
    0xC00D_6D70u32 as HRESULT;
pub const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72u32 as HRESULT;
pub const MF_E_TRANSFORM_NOT_POSSIBLE_FOR_CURRENT_SPKR_CONFIG: HRESULT =
    0xC00D_6D73u32 as HRESULT;
pub const MF_E_TRANSFORM_CANNOT_CHANGE_MEDIATYPE_WHILE_PROCESSING: HRESULT =
    0xC00D_6D74u32 as HRESULT;
pub const MF_S_TRANSFORM_DO_NOT_PROPAGATE_EVENT: HRESULT = 0x000D_6D75u32 as HRESULT;
pub const MF_E_UNSUPPORTED_D3D_TYPE: HRESULT = 0xC00D_6D76u32 as HRESULT;
pub const MF_E_TRANSFORM_ASYNC_LOCKED: HRESULT = 0xC00D_6D77u32 as HRESULT;
pub const MF_E_TRANSFORM_CANNOT_INITIALIZE_ACM_DRIVER: HRESULT = 0xC00D_6D78u32 as HRESULT;

// Clock HRESULTs
pub const MF_E_CLOCK_NO_TIME_SOURCE: HRESULT = 0xC00D_9C41u32 as HRESULT;
pub const MF_E_CLOCK_STATE_ALREADY_SET: HRESULT = 0xC00D_9C42u32 as HRESULT;
pub const MF_E_CLOCK_NOT_SIMPLE: HRESULT = 0xC00D_9C43u32 as HRESULT;
pub const MF_S_CLOCK_STOPPED: HRESULT = 0x000D_9C44u32 as HRESULT;

/// Canonical English message table entries matching Wine 11.23 `dlls/mferror/mferror.mc`.
pub static MESSAGE_TABLE: &[(HRESULT, &'static str)] = &[
    (MF_E_PLATFORM_NOT_INITIALIZED, "Media Foundation platform is not initialized."),
    (MF_E_BUFFERTOOSMALL, "Buffer is too small."),
    (MF_E_INVALIDREQUEST, "Invalid request."),
    (MF_E_INVALIDSTREAMNUMBER, "Invalid stream number."),
    (MF_E_INVALIDMEDIATYPE, "Invalid media type."),
    (MF_E_NOTACCEPTING, "No more input is accepted."),
    (MF_E_NOT_INITIALIZED, "Object is not initialized."),
    (MF_E_UNSUPPORTED_REPRESENTATION, "Representation is not supported."),
    (MF_E_NO_MORE_TYPES, "No more types in the list of suggested media types."),
    (MF_E_UNSUPPORTED_SERVICE, "Unsupported service."),
    (MF_E_UNEXPECTED, "Unexpected error."),
    (MF_E_INVALIDNAME, "Invalid name."),
    (MF_E_INVALIDTYPE, "Invalid type."),
    (MF_E_INVALID_FILE_FORMAT, "Invalid file format."),
    (MF_E_INVALIDINDEX, "Invalid index."),
    (MF_E_INVALID_TIMESTAMP, "Invalid timestamp."),
    (MF_E_UNSUPPORTED_SCHEME, "Unsupported scheme."),
    (MF_E_UNSUPPORTED_BYTESTREAM_TYPE, "Unsupported bytestream type."),
    (MF_E_UNSUPPORTED_TIME_FORMAT, "Unsupported time format."),
    (MF_E_NO_SAMPLE_TIMESTAMP, "Timestamp is not set for the sample."),
    (MF_E_NO_SAMPLE_DURATION, "No duration set for the sample."),
    (MF_E_INVALID_STREAM_DATA, "Invalid stream data."),
    (MF_E_RT_UNAVAILABLE, "Realtime support is not available."),
    (MF_E_UNSUPPORTED_RATE, "Unsupported rate."),
    (MF_E_THINNING_UNSUPPORTED, "Unsupported thinning."),
    (MF_E_REVERSE_UNSUPPORTED, "Reversing is not supported."),
    (MF_E_UNSUPPORTED_RATE_TRANSITION, "Unsupported rate transition."),
    (MF_E_RATE_CHANGE_PREEMPTED, "Rate change was preempted."),
    (MF_E_NOT_FOUND, "Object or value wasn't found."),
    (MF_E_NOT_AVAILABLE, "Value is not available."),
    (MF_E_NO_CLOCK, "Clock is not available."),
    (MF_S_MULTIPLE_BEGIN, "Begin request has already been made."),
    (MF_E_MULTIPLE_BEGIN, "Begin request has already been made."),
    (MF_E_MULTIPLE_SUBSCRIBERS, "Multiple subscribers are not supported."),
    (MF_E_TIMER_ORPHANED, "The timer was orphaned."),
    (MF_E_STATE_TRANSITION_PENDING, "State transition is pending."),
    (MF_E_UNSUPPORTED_STATE_TRANSITION, "Unsupported state transition."),
    (MF_E_UNRECOVERABLE_ERROR_OCCURRED, "Unrecoverable error occurred."),
    (MF_E_SAMPLE_HAS_TOO_MANY_BUFFERS, "Sample has too many buffers."),
    (MF_E_SAMPLE_NOT_WRITABLE, "Sample is not writable."),
    (MF_E_INVALID_KEY, "Key is invalid."),
    (MF_E_BAD_STARTUP_VERSION, "Bad startup version."),
    (MF_E_UNSUPPORTED_CAPTION, "Unsupported caption."),
    (MF_E_INVALID_POSITION, "Invalid position."),
    (MF_E_ATTRIBUTENOTFOUND, "Attribute is not found."),
    (MF_E_PROPERTY_TYPE_NOT_ALLOWED, "Property type is not allowed."),
    (MF_E_PROPERTY_TYPE_NOT_SUPPORTED, "Property type is not supported."),
    (MF_E_PROPERTY_EMPTY, "Property is empty."),
    (MF_E_PROPERTY_NOT_EMPTY, "Property is not empty."),
    (MF_E_PROPERTY_VECTOR_NOT_ALLOWED, "Vector property is not allowed."),
    (MF_E_PROPERTY_VECTOR_REQUIRED, "Vector property is required."),
    (MF_E_OPERATION_CANCELLED, "Operation was canceled."),
    (MF_E_BYTESTREAM_NOT_SEEKABLE, "Bytestream is not seekable."),
    (MF_E_DISABLED_IN_SAFEMODE, "Platform is disabled in safe mode."),
    (MF_E_CANNOT_PARSE_BYTESTREAM, "Cannot parse bytestream."),
    (MF_E_SOURCERESOLVER_MUTUALLY_EXCLUSIVE_FLAGS, "Mutually exclusive flags passed to source resolver."),
    (MF_E_BYTESTREAM_UNKNOWN_LENGTH, "Unknown bytestream length."),
    (MF_E_INVALID_WORKQUEUE, "Invalid work queue index."),
    (MF_E_ASF_PARSINGINCOMPLETE, "Not enough data was provided to parse the ASF header."),
    (MF_E_ASF_MISSINGDATA, "ASF header or packet is missing required data."),
    (MF_E_ASF_INVALIDDATA, "ASF data is invalid."),
    (MF_E_NO_EVENTS_AVAILABLE, "No events available."),
    (MF_E_INVALID_STATE_TRANSITION, "Invalid media source state transition."),
    (MF_E_END_OF_STREAM, "End of media stream has been reached."),
    (MF_E_SHUTDOWN, "Shutdown() was called."),
    (MF_E_NO_DURATION, "Media stream has no duration set."),
    (MF_E_INVALID_FORMAT, "Media format was recognized but is invalid."),
    (MF_E_PROPERTY_NOT_FOUND, "Property wasn't found."),
    (MF_E_PROPERTY_READ_ONLY, "Property is read-only."),
    (MF_E_PROPERTY_NOT_ALLOWED, "Property is not allowed."),
    (MF_E_MEDIA_SOURCE_NOT_STARTED, "Media source is not started."),
    (MF_E_UNSUPPORTED_FORMAT, "Unsupported media format."),
    (MF_E_MEDIA_SOURCE_WRONGSTATE, "Media source is in wrong state."),
    (MF_E_MEDIA_SOURCE_NO_STREAMS_SELECTED, "No media streams were selected."),
    (MF_E_UNSUPPORTED_CHARACTERISTICS, "Unsupported media source characteristics."),
    (MF_E_STREAMSINK_REMOVED, "Stream sink was removed."),
    (MF_E_STREAMSINKS_OUT_OF_SYNC, "Stream sinks are out of sync."),
    (MF_E_STREAMSINKS_FIXED, "Media sink stream sinks set is fixed."),
    (MF_E_STREAMSINK_EXISTS, "Stream sink already exists."),
    (MF_E_SAMPLEALLOCATOR_CANCELED, "Sample allocation was canceled."),
    (MF_E_SAMPLEALLOCATOR_EMPTY, "Sample allocator is empty."),
    (MF_E_SINK_ALREADYSTOPPED, "Sink was already stopped."),
    (MF_E_ASF_FILESINK_BITRATE_UNKNOWN, "Bitrate was unknown for ASF file sink."),
    (MF_E_SINK_NO_STREAMS, "No streams were selected for the sink."),
    (MF_S_SINK_NOT_FINALIZED, "Sink has not been finalized."),
    (MF_E_METADATA_TOO_LONG, "Metadata was too long."),
    (MF_E_SINK_NO_SAMPLES_PROCESSED, "No samples were processed by the sink."),
    (MF_E_SINK_HEADERS_NOT_FOUND, "Sink was not provided with required headers."),
    (MF_E_TOPO_INVALID_OPTIONAL_NODE, "Optional node is invalid."),
    (MF_E_TOPO_CANNOT_FIND_DECRYPTOR, "Cannot find decryptor."),
    (MF_E_TOPO_CODEC_NOT_FOUND, "Codec was not found."),
    (MF_E_TOPO_CANNOT_CONNECT, "Cannot connect topology nodes."),
    (MF_E_TOPO_UNSUPPORTED, "Topology request is not supported."),
    (MF_E_TOPO_INVALID_TIME_ATTRIBUTES, "Invalid topology time attributes."),
    (MF_E_TOPO_LOOPS_IN_TOPOLOGY, "Found loops in topology."),
    (MF_E_TOPO_MISSING_PRESENTATION_DESCRIPTOR, "Presentation descriptor is missing."),
    (MF_E_TOPO_MISSING_STREAM_DESCRIPTOR, "Stream descriptor is missing."),
    (MF_E_TOPO_STREAM_DESCRIPTOR_NOT_SELECTED, "Stream descriptor is not selected."),
    (MF_E_TOPO_MISSING_SOURCE, "Source is missing."),
    (MF_E_TOPO_SINK_ACTIVATES_UNSUPPORTED, "Topology loader does not support sink activates."),
    (MF_E_TRANSFORM_TYPE_NOT_SET, "Media transform media type is not set."),
    (MF_E_TRANSFORM_NEED_MORE_INPUT, "Media transform needs more input."),
    (MF_E_CLOCK_NO_TIME_SOURCE, "Clock has no time source set."),
    (MF_E_CLOCK_STATE_ALREADY_SET, "Clock state was already set."),
    (MF_E_CLOCK_NOT_SIMPLE, "Clock is not simple."),
    (MF_S_CLOCK_STOPPED, "Clock was stopped."),
];

/// Look up the canonical English error message for a Media Foundation `HRESULT`.
pub fn lookup_message(hr: HRESULT) -> Option<&'static str> {
    MESSAGE_TABLE.iter().find(|&&(code, _)| code == hr).map(|&(_, msg)| msg)
}

// ============================================================================
// Win64 DLL Exports
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    #[test]
    fn mferror_dll_exports_and_message_lookup() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory, std::ptr::null_mut()),
                E_POINTER
            );
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            let mut out2 = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out2),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out2.is_null());
        }

        assert_eq!(
            lookup_message(MF_E_PLATFORM_NOT_INITIALIZED),
            Some("Media Foundation platform is not initialized.")
        );
        assert_eq!(lookup_message(MF_E_SHUTDOWN), Some("Shutdown() was called."));
        assert_eq!(lookup_message(MF_E_ATTRIBUTENOTFOUND), Some("Attribute is not found."));
        assert_eq!(lookup_message(MF_S_CLOCK_STOPPED), Some("Clock was stopped."));
        assert_eq!(lookup_message(0), None);
    }
}
