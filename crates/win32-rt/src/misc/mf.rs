//! Microsoft Media Foundation pipeline objects in `mf.dll`.
//!
//! The factories build on [`crate::misc::mfplat`] and expose the following COM interfaces.
//! - `MFCreateSourceResolver` handles local files, byte streams and registered handlers.
//! - Aggregate and sequencer sources share presentation and stream descriptors.
//! - Transcode topologies connect registered encoders to typed media sinks.
//! - The standard quality manager handles timing and quality events from clocked pipelines.
//! - `MFCreateSampleCopierMFT` (synchronous video sample and metadata copier)
//! - `MFCreateTopologyNode` (`IMFTopologyNode` inheriting `IMFAttributes`)
//! - `MFCreateTopology` (`IMFTopology` inheriting `IMFAttributes` + `IMFCollection`)
//! - `MFCreateSampleGrabberSinkActivate` (`IMFActivate` -> `IMFMediaSink` + `IMFStreamSink`
//!   + `IMFClockStateSink` + `IMFShutdown`, invoking `IMFSampleGrabberSinkCallback[2]`)
//! - `MFCreateMediaSession` (`IMFMediaSession` inheriting `IMFMediaEventGenerator` +
//!   `IMFPresentationClock` + `IMFGetService`)

mod aggregate;
mod asf207;
pub use asf207::MFCreateASFByteStreamPlugin;
// @exports MFCreateASFByteStreamPlugin
mod nsc234;
mod processor347;
pub use processor347::MFCreateMediaProcessor;
// @exports MFCreateMediaProcessor
pub use nsc234::MFCreateLPCMByteStreamPlugin;
// @exports MFCreateLPCMByteStreamPlugin
mod asf_activation;
mod asf_index;
mod asf_selector;
mod audio_renderer;
pub(crate) mod compressed_audio;
mod credential_cache;
mod device_source;
mod media_helpers;
mod media73;
// @exports AppendPropVariant ConvertPropVariant CopyPropertyStore ExtractPropVariant MFReadSequencerSegmentOffset
pub use media73::{
    AppendPropVariant, ConvertPropVariant, CopyPropertyStore, ExtractPropVariant,
    MFReadSequencerSegmentOffset,
};
mod net_scheme_plugin;
mod plugin124;
mod audio150;
pub use audio150::MFCreateSAMIByteStreamPlugin;
// @exports MFCreateSAMIByteStreamPlugin
pub use plugin124::{MFCreateFileBlockMap, MFCreateFileSchemePlugin};
// @exports MFCreateFileBlockMap MFCreateFileSchemePlugin
mod pmp;
mod pmp530;
pub use pmp530::MFCreatePMPHost;
// @exports MFCreatePMPHost
mod proxy;
mod quality;
mod remote_desktop;
mod sample_copier;
mod sample_grabber;
mod sequencer;
mod seq523;
pub(super) use seq523::retire_streams;
pub use seq523::MFCreateSequencerSourceRemoteStream;
// @exports MFCreateSequencerSourceRemoteStream
mod session;
mod mf182;
mod url196;
mod http269;
mod nsc440;
mod cache_async;
mod cache440;
pub use cache440::MFCreateByteCacheFile;
// @exports MFCreateByteCacheFile
mod playlist440;
pub use playlist440::MFCreateCacheManager;
// @exports MFCreateCacheManager
pub use nsc440::MFCreateNSCByteStreamPlugin;
// @exports MFCreateNSCByteStreamPlugin
pub use http269::{MFCreateHttpSchemePlugin, MFCreateSecureHttpSchemePlugin};
// @exports MFCreateHttpSchemePlugin MFCreateSecureHttpSchemePlugin
pub use url196::MFCreateUrlmonSchemePlugin;
// @exports MFCreateUrlmonSchemePlugin
pub use mf182::MFGetMultipleServiceProviders;
// @exports MFGetMultipleServiceProviders
pub mod source_reader;
pub(crate) mod source_resolver;
mod topo_loader;
mod topology;
mod transcode;
mod transcode_sink;
mod transcode_topology;
mod video_renderer;
mod wave_source;
mod wm_encoder;

pub(crate) use transcode::writer_encoder;
pub(crate) use wave_source::{open_indexed_stream, open_mp4_stream, IndexedSample, IndexedStream};

use std::ffi::c_void;

use crate::com::{guid, ComPtr, Guid};
use crate::types::{BOOL, HRESULT};

pub use aggregate::MFCreateAggregateSource;
// @exports MFCreateAggregateSource
pub use asf_activation::{MFCreateASFMediaSinkActivate, MFCreateASFStreamingMediaSinkActivate};
// @exports MFCreateASFMediaSinkActivate MFCreateASFStreamingMediaSinkActivate
pub use asf_index::MFCreateASFIndexerByteStream;
// @exports MFCreateASFIndexerByteStream
pub use asf_selector::MFCreateASFStreamSelector;
// @exports MFCreateASFStreamSelector
pub use audio_renderer::{MFCreateAudioRenderer, MFCreateAudioRendererActivate};
// @exports MFCreateAudioRenderer MFCreateAudioRendererActivate
pub use credential_cache::MFCreateCredentialCache;
// @exports MFCreateCredentialCache
pub use device_source::{MFCreateDeviceSource, MFCreateDeviceSourceActivate, MFEnumDeviceSources};
// @exports MFCreateDeviceSource MFCreateDeviceSourceActivate MFEnumDeviceSources
pub use net_scheme_plugin::MFCreateNetSchemePlugin;
// @exports MFCreateNetSchemePlugin
pub use pmp::{MFCreatePMPMediaSession, MFCreatePMPServer};
// @exports MFCreatePMPMediaSession MFCreatePMPServer
pub use remote_desktop::MFCreateRemoteDesktopPlugin;
// @exports MFCreateRemoteDesktopPlugin

// The Windows SDK exposes these factories through mf.dll. Keep the exact
// entry points used by the split sink DLLs (mfidl.h and wmcontainer.h).
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "MFCreate3GPMediaSink", ptr: crate::Ptr(super::mfmp4srcsnk::MFCreate3GPMediaSink as *const ()) },
    crate::Export { name: "MFCreateASFContentInfo", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFContentInfo as *const ()) },
    crate::Export { name: "MFCreateASFIndexer", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFIndexer as *const ()) },
    crate::Export { name: "MFCreateASFMediaSink", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFMediaSink as *const ()) },
    crate::Export { name: "MFCreateASFStreamingMediaSink", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFStreamingMediaSink as *const ()) },
    crate::Export { name: "MFCreateASFMultiplexer", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFMultiplexer as *const ()) },
    crate::Export { name: "MFCreateASFProfile", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFProfile as *const ()) },
    crate::Export { name: "MFCreateASFProfileFromPresentationDescriptor", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFProfileFromPresentationDescriptor as *const ()) },
    crate::Export { name: "MFCreateASFSplitter", ptr: crate::Ptr(super::mfasfsrcsnk::MFCreateASFSplitter as *const ()) },
    crate::Export { name: "MFCreateFMPEG4MediaSink", ptr: crate::Ptr(super::mfmp4srcsnk::MFCreateFMPEG4MediaSink as *const ()) },
    crate::Export { name: "MFCreateMP3ByteStreamPlugin", ptr: crate::Ptr(super::mfsrcsnk::create_mp3_plugin as *const ()) },
    crate::Export { name: "MFCreateMP3MediaSink", ptr: crate::Ptr(super::mfmp4srcsnk::MFCreateMP3MediaSink as *const ()) },
    crate::Export { name: "MFCreateMPEG4MediaSink", ptr: crate::Ptr(super::mfmp4srcsnk::MFCreateMPEG4MediaSink as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Media Foundation Pipeline Constants, HRESULTs & IIDs (mfidl.h / mfobjects.h)
// ============================================================================

pub use super::mferror::MF_E_UNSUPPORTED_TIME_FORMAT;
pub const MF_E_END_OF_STREAM: HRESULT = 0xC00D_3E84u32 as HRESULT;
pub const MF_E_TOPO_UNSUPPORTED: HRESULT = 0xC00D_5214u32 as HRESULT;
pub const MF_E_CLOCK_NO_TIME_SOURCE: HRESULT = 0xC00D_9C41u32 as HRESULT;
pub const MF_E_CLOCK_NOT_SIMPLE: HRESULT = 0xC00D_9C43u32 as HRESULT;

// MF_TOPOLOGY_TYPE
pub const MF_TOPOLOGY_OUTPUT_NODE: u32 = 0;
pub const MF_TOPOLOGY_SOURCESTREAM_NODE: u32 = 1;
pub const MF_TOPOLOGY_TRANSFORM_NODE: u32 = 2;
pub const MF_TOPOLOGY_TEE_NODE: u32 = 3;

// Media sink characteristics (_MF_MEDIA_SINK_CHARACTERISTICS, mfidl.h)
pub const MEDIASINK_FIXED_STREAMS: u32 = 0x0000_0001;
pub const MEDIASINK_RATELESS: u32 = 0x0000_0004;

// Media Session flags & capabilities (mfapi.h)
pub const MFSESSION_SETTOPOLOGY_IMMEDIATE: u32 = 0x0000_0001;
pub const MFSESSION_SETTOPOLOGY_NORESOLUTION: u32 = 0x0000_0002;
pub const MFSESSION_SETTOPOLOGY_CLEAR_CURRENT: u32 = 0x0000_0004;
pub const MFSESSION_GETFULLTOPOLOGY_CURRENT: u32 = 0x0000_0001;
pub const MFSESSIONCAP_START: u32 = 0x0000_0001;
pub const MFSESSIONCAP_PAUSE: u32 = 0x0000_0004;
pub const PRESENTATION_CURRENT_POSITION: i64 = i64::MAX;

// Media Session & Stream Sink MediaEventType values (mfobjects.h)
pub const ME_ERROR: u32 = 1;
pub const ME_SESSION_TOPOLOGY_SET: u32 = 101;
pub const ME_SESSION_TOPOLOGIES_CLEARED: u32 = 102;
pub const ME_SESSION_STARTED: u32 = 103;
pub const ME_SESSION_PAUSED: u32 = 104;
pub const ME_SESSION_STOPPED: u32 = 105;
pub const ME_SESSION_CLOSED: u32 = 106;
pub const ME_SESSION_ENDED: u32 = 107;
pub const ME_SESSION_TOPOLOGY_STATUS: u32 = 111;

pub const ME_NEW_STREAM: u32 = 205;
pub const ME_UPDATED_STREAM: u32 = 206;
pub const ME_SOURCE_STOPPED: u32 = 207;
pub const ME_STREAM_STOPPED: u32 = 208;
pub const ME_SOURCE_PAUSED: u32 = 209;
pub const ME_STREAM_PAUSED: u32 = 210;
pub const ME_END_OF_PRESENTATION: u32 = 211;
pub const ME_END_OF_STREAM: u32 = 212;
pub const ME_MEDIA_SAMPLE: u32 = 213;

pub const ME_STREAM_SINK_STARTED: u32 = 301;
pub const ME_STREAM_SINK_STOPPED: u32 = 302;
pub const ME_STREAM_SINK_PAUSED: u32 = 303;
pub const ME_STREAM_SINK_REQUEST_SAMPLE: u32 = 305;
pub const ME_STREAM_SINK_MARKER: u32 = 306;

// MF_TOPOSTATUS values (mfapi.h)
pub const MF_TOPOSTATUS_READY: u32 = 100;
pub const MF_TOPOSTATUS_STARTED_SOURCE: u32 = 200;
pub const MF_TOPOSTATUS_ENDED: u32 = 400;

// Attribute GUIDs
pub const MF_EVENT_TOPOLOGY_STATUS: Guid = guid("30c5018d-9a53-454b-ad9e-6d5f8fa7c43b");
pub const MF_TOPONODE_SOURCE: Guid = guid("835c58ec-e075-4bc7-bcba-4de000df9ae6");
pub const MF_TOPONODE_PRESENTATION_DESCRIPTOR: Guid = guid("835c58ed-e075-4bc7-bcba-4de000df9ae6");
pub const MF_TOPONODE_STREAM_DESCRIPTOR: Guid = guid("835c58ee-e075-4bc7-bcba-4de000df9ae6");
pub const MF_TOPONODE_STREAMID: Guid = guid("14932f9b-9087-4bb4-8412-5167145cbe04");
pub const MF_SAMPLEGRABBERSINK_IGNORE_CLOCK: Guid = guid("0efda2c0-2b69-4e2e-ab8d-46dcbff7d25d");
pub const MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET: Guid =
    guid("62e3d776-8100-4e03-a6e8-bd3857ac9c47");

// Interface IDs (verified against mfidl.h)
pub const IID_IMFTopologyNode: Guid = guid("83cf873a-f6da-4bc8-823f-bacfd55dc430");
pub const IID_IMFTopology: Guid = guid("83cf873a-f6da-4bc8-823f-bacfd55dc433");
pub const IID_IMFMediaSession: Guid = guid("90377834-21d0-4dee-8214-ba2e3e6c1127");
pub const IID_IMFMediaSource: Guid = guid("279a808d-aec7-40c8-9c6b-a6b492c78a66");
pub const IID_IMFMediaStream: Guid = guid("d182108f-4ec6-443f-aa42-a71106ec825f");
pub const IID_IMFClock: Guid = guid("2eb1e945-18b8-4139-9b1a-d5d584818530");
pub const IID_IMFPresentationTimeSource: Guid = guid("7ff12cce-f76f-41c2-863b-1666c8e5e139");
pub const IID_IMFPresentationClock: Guid = guid("868ce85c-8ea9-4f55-ab82-b009a910a805");
pub const IID_IMFClockStateSink: Guid = guid("f6696e82-74f7-4f3d-a178-8a5e09c3659f");
pub const IID_IMFMediaSink: Guid = guid("6ef2a660-47c0-4666-b13d-cbb717f2fa2c");
pub const IID_IMFStreamSink: Guid = guid("0a97b3cf-8e7c-4a3d-8f8c-0c843dc247fb");
pub const IID_IMFSampleGrabberSinkCallback: Guid = guid("8c7b80bf-ee42-4b59-b1df-55668e1bdca8");
pub const IID_IMFSampleGrabberSinkCallback2: Guid = guid("ca86aa50-c46e-429e-ab27-16d6ac6844cb");

/// Direct mfsrcsnk byte-stream handlers must match their advertised codec.
pub(crate) unsafe fn open_audio_stream(
    stream: *mut c_void,
    mp3: bool,
) -> Result<ComPtr, HRESULT> {
    let stream = ComPtr::retain(stream).ok_or(crate::types::E_POINTER)?;
    let handler = if mp3 { wave_source::Handler::Mp3 } else { wave_source::Handler::Wave };
    wave_source::open_type(&stream, handler)
}

/// Own a successful interface result immediately, including on later errors.
pub(crate) unsafe fn receive_com(
    call: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> Result<ComPtr, HRESULT> {
    let mut value = std::ptr::null_mut();
    let hr = call(&mut value);
    if hr < 0 {
        Err(hr)
    } else {
        ComPtr::from_raw(value).ok_or(super::mfplat::E_UNEXPECTED)
    }
}

pub(crate) fn check_hr(hr: HRESULT) -> Result<(), HRESULT> {
    if hr < 0 { Err(hr) } else { Ok(()) }
}

/// Build the empty collection exposed by mfplat.dll from the same implementation
/// used by IMFTopology::GetSourceNodeCollection and GetOutputNodeCollection.
pub(crate) unsafe fn create_collection(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return crate::types::E_POINTER;
    }
    out.write_unaligned(topology::create_collection(Vec::new()));
    crate::types::S_OK
}

// ============================================================================
// Win64 Export Facade
// ============================================================================

/// mfidl.h's named-store factory returns INamedPropertyStore directly.
pub unsafe extern "win64" fn CreateNamedPropertyStore(out: *mut *mut c_void) -> HRESULT {
    const IID_NAMED_PROPERTY_STORE: Guid = guid("71604b0f-97b0-4764-8577-2f13e98a1422");
    super::propsys::create_memory_property_store(&IID_NAMED_PROPERTY_STORE, out)
}

pub unsafe extern "win64" fn MFCreateSourceResolver(out: *mut *mut c_void) -> HRESULT {
    source_resolver::create(out)
}

pub unsafe extern "win64" fn MFCreateProxyLocator(
    protocol: *const u16,
    properties: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    proxy::create(protocol, properties, out)
}

pub unsafe extern "win64" fn MFCreateStandardQualityManager(out: *mut *mut c_void) -> HRESULT {
    quality::create(out)
}

pub unsafe extern "win64" fn MFCreateAC3MediaSink(
    stream: *mut c_void,
    audio_type: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    super::mfmp4srcsnk::create_audio_sink(compressed_audio::Kind::Ac3, stream, audio_type, out)
}

pub unsafe extern "win64" fn MFCreateADTSMediaSink(
    stream: *mut c_void,
    audio_type: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    super::mfmp4srcsnk::create_audio_sink(compressed_audio::Kind::Adts, stream, audio_type, out)
}

pub unsafe extern "win64" fn MFCreateTranscodeProfile(out: *mut *mut c_void) -> HRESULT {
    transcode::create_profile(out)
}

pub unsafe extern "win64" fn MFCreateWMAEncoderActivate(
    media_type: *mut c_void,
    config: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    wm_encoder::create(media_type, config, out, false)
}

pub unsafe extern "win64" fn MFCreateWMVEncoderActivate(
    media_type: *mut c_void,
    config: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    wm_encoder::create(media_type, config, out, true)
}

pub unsafe extern "win64" fn MFCreateTranscodeSinkActivate(out: *mut *mut c_void) -> HRESULT {
    transcode_sink::create(out)
}

pub unsafe extern "win64" fn MFCreateTranscodeTopology(
    source: *mut c_void,
    name: *const u16,
    profile: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    transcode_topology::create(source, name, profile, out)
}

pub unsafe extern "win64" fn MFTranscodeGetAudioOutputAvailableTypes(
    subtype: *const Guid,
    flags: u32,
    config: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    transcode::audio_types(subtype, flags, config, out)
}

pub unsafe extern "win64" fn MFGetSupportedMimeTypes(out: *mut u8) -> HRESULT {
    source_resolver::handler_strings(out, false)
}

pub unsafe extern "win64" fn MFGetSupportedSchemes(out: *mut u8) -> HRESULT {
    source_resolver::handler_strings(out, true)
}

pub unsafe extern "win64" fn MFCreatePresentationDescriptorFromASFProfile(
    profile: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    super::mfasfsrcsnk::presentation_descriptor_from_profile(profile, out)
}

pub unsafe extern "win64" fn MFCreateSampleCopierMFT(out: *mut *mut c_void) -> HRESULT {
    sample_copier::create(out)
}

pub unsafe extern "win64" fn MFCreateSimpleTypeHandler(out: *mut *mut c_void) -> HRESULT {
    media_helpers::create_simple_type_handler(out)
}

pub unsafe extern "win64" fn MFRequireProtectedEnvironment(descriptor: *mut c_void) -> HRESULT {
    media_helpers::require_protected_environment(descriptor)
}

pub unsafe extern "win64" fn MFCreateSequencerSource(
    reserved: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    sequencer::create(reserved, out)
}

pub unsafe extern "win64" fn MFCreateSequencerSegmentOffset(
    id: u32,
    offset: i64,
    variant: *mut u8,
) -> HRESULT {
    media_helpers::create_segment_offset(id, offset, variant)
}

pub unsafe extern "win64" fn MFCreateTopologyNode(
    node_type: u32,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    topology::create_topology_node(node_type, pp_node)
}

pub unsafe extern "win64" fn MFCreateTopology(pp_topo: *mut *mut c_void) -> HRESULT {
    topology::create_topology(pp_topo)
}

pub unsafe extern "win64" fn MFCreateSampleGrabberSinkActivate(
    p_imf_media_type: *mut c_void,
    p_imf_sample_grabber_sink_callback: *mut c_void,
    pp_iactivate: *mut *mut c_void,
) -> HRESULT {
    sample_grabber::create_sample_grabber_sink_activate(
        p_imf_media_type,
        p_imf_sample_grabber_sink_callback,
        pp_iactivate,
    )
}

pub unsafe extern "win64" fn MFCreateMediaSession(
    p_configuration: *mut c_void,
    pp_media_session: *mut *mut c_void,
) -> HRESULT {
    session::create_media_session(p_configuration, pp_media_session)
}

pub unsafe extern "win64" fn MFCreatePresentationClock(
    pp_presentation_clock: *mut *mut c_void,
) -> HRESULT {
    session::create_presentation_clock_out(pp_presentation_clock)
}

pub unsafe extern "win64" fn MFCreateTopoLoader(pp_obj: *mut *mut c_void) -> HRESULT {
    topo_loader::create_topo_loader(pp_obj)
}

pub unsafe extern "win64" fn MFGetService(
    punk_object: *mut c_void,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    topo_loader::mf_get_service(punk_object, guid_service, riid, ppv_object)
}

pub unsafe extern "win64" fn MFShutdownObject(p_unk: *mut c_void) -> HRESULT {
    topo_loader::mf_shutdown_object(p_unk)
}

pub unsafe extern "win64" fn MFGetTopoNodeCurrentType(
    p_node: *mut c_void,
    dw_stream_index: u32,
    f_output: BOOL,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    topo_loader::mf_get_topo_node_current_type(p_node, dw_stream_index, f_output, pp_type)
}

pub unsafe extern "win64" fn MFCreateVideoRenderer(
    riid_renderer: *const Guid,
    pp_video_renderer: *mut *mut c_void,
) -> HRESULT {
    video_renderer::create_video_renderer(riid_renderer, pp_video_renderer)
}

pub unsafe extern "win64" fn MFCreateVideoRendererActivate(
    hwnd_video: usize,
    pp_activate: *mut *mut c_void,
) -> HRESULT {
    video_renderer::create_video_renderer_activate(hwnd_video, pp_activate)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
pub(crate) mod tests;
