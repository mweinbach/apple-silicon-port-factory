//! Windows Media Foundation Read/Write (`mfreadwrite.dll`).
//!
//! Opens supported local audio and video files, registered handler URLs,
//! byte streams and IMFMediaSource objects through IMFSourceReader.
//! Wraps existing media sinks with an event-driven IMFSinkWriterEx,
//! including passthrough, PCM conversion and synchronous registered encoders.
//! Implements `MFCreateSinkWriterFromURL` returning a real `IMFSinkWriter` /
//! `IMFSinkWriterEx` COM object backed by Apple VideoToolbox (H.264/HEVC),
//! Apple AudioToolbox (AAC-LC), and pure-Rust ISO BMFF MP4 / RIFF WAVE / RIFF AVI
//! container muxers writing to host files or guest `IMFByteStream`s.

mod codecs;
mod media_sink;
mod muxer;
pub(crate) use muxer::sink::{Mp4Mode, Mp4Sink};
mod writer;

use std::ffi::c_void;

use crate::com::{guid, Guid};
use crate::types::HRESULT;
use crate::Export;

pub const EXTRA_EXPORTS: &[Export] = &[];
pub const ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Verified Windows SDK (`mfreadwrite.h` / `mfapi.h` / `mfobjects.h`) Constants
// ============================================================================

pub const IID_IMFSinkWriter: Guid = guid("3137f1cd-fe5e-4805-a5d8-fb477448cb3d");
pub const IID_IMFSinkWriterEx: Guid = guid("588d72ab-5bc1-496a-8714-b70617141b25");
pub const IID_IMFSinkWriterCallback: Guid = guid("666f76de-33d2-41b9-a458-29ed0a972c58");
pub const IID_IMFByteStream: Guid = guid("ad4c1b00-4bf7-422f-9175-756693d9130d");

pub const MF_SINK_WRITER_ASYNC_CALLBACK: Guid = guid("48cb183e-7b0b-46f4-822e-5e1d2dda4354");
pub const MF_SINK_WRITER_D3D_MANAGER: Guid = guid("ec822da2-e1e9-4b29-a0d8-563c719f5269");
pub const MF_READWRITE_ENABLE_AUTOFINALIZE: Guid = guid("dd7ca129-8cd1-4dc5-9dde-ce168675de61");
pub const MF_TRANSCODE_CONTAINERTYPE: Guid = guid("150ff23f-4abc-478b-ac4f-e1916fba1cca");

pub const MFTranscodeContainerType_MPEG4: Guid = guid("dc6cd05d-b9d0-40ef-bd35-fa622c1ab28a");
pub const MFTranscodeContainerType_FMPEG4: Guid = guid("9ba876f1-419f-4b77-a1e0-35959d9d4004");
pub const MFTranscodeContainerType_WAVE: Guid = guid("64c3453c-0f26-4741-be63-87bdf8bb935b");
pub const MFTranscodeContainerType_AVI: Guid = guid("7edfe8af-402f-4d76-a33c-619fd157d0f1");

pub const MFMediaType_Audio: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
pub const MFMediaType_Video: Guid = guid("73646976-0000-0010-8000-00aa00389b71");

pub const MFVideoFormat_H264: Guid = guid("34363248-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_HEVC: Guid = guid("43564548-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_NV12: Guid = guid("3231564e-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_I420: Guid = guid("30323449-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_YUY2: Guid = guid("32595559-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_RGB32: Guid = guid("00000016-0000-0010-8000-00aa00389b71");
pub const MFVideoFormat_ARGB32: Guid = guid("00000015-0000-0010-8000-00aa00389b71");

pub const MFAudioFormat_PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");
pub const MFAudioFormat_Float: Guid = guid("00000003-0000-0010-8000-00aa00389b71");
pub const MFAudioFormat_AAC: Guid = guid("00001610-0000-0010-8000-00aa00389b71");

pub const MF_MT_FRAME_SIZE: Guid = guid("1652c33d-d6b2-4012-b834-72030849a37d");
pub const MF_MT_FRAME_RATE: Guid = guid("c459a2e8-3d2c-4e44-b132-fee5156c7bb0");
pub const MF_MT_AVG_BITRATE: Guid = guid("20332624-fb0d-4d9e-bd0d-cbf6786c102e");
pub const MF_MT_DEFAULT_STRIDE: Guid = guid("644b4e48-1e02-4516-b0eb-c01ca9d49ac6");
pub const MF_MT_MPEG_SEQUENCE_HEADER: Guid = guid("3c036de7-3ad0-4c9e-9216-ee6d6ac21cb3");
pub const MF_MT_AUDIO_NUM_CHANNELS: Guid = guid("37e48bf5-645e-4c5b-89de-ada9e29b696a");
pub const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = guid("5faeeae7-0290-4c31-9e8a-c534f68d9dba");
pub const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid = guid("1aab75c8-cfef-451c-ab95-ac034b8e1731");
pub const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = guid("f2deb57f-40fa-4764-aa33-ed4f2d1ff669");
pub const MF_MT_AAC_PAYLOAD_TYPE: Guid = guid("bfbabe79-7434-4d1c-94f0-72a3b9e17188");

pub const MFSampleExtension_CleanPoint: Guid = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");

pub const MF_SINK_WRITER_ALL_STREAMS: u32 = 0xFFFF_FFFE;
pub const MF_SINK_WRITER_MEDIASINK: u32 = 0xFFFF_FFFF;

pub const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
pub const MF_E_NOT_INITIALIZED: HRESULT = 0xC00D_36B6u32 as HRESULT;
pub const MF_E_UNSUPPORTED_BYTESTREAM_TYPE: HRESULT = 0xC00D_36C4u32 as HRESULT;
pub const MF_E_SINK_NO_STREAMS: HRESULT = 0xC00D_4A41u32 as HRESULT;
pub const MF_E_TOPO_CODEC_NOT_FOUND: HRESULT = 0xC00D_5212u32 as HRESULT;

/// Exact Windows x64 `MF_SINK_WRITER_STATISTICS` ABI layout (112 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MfSinkWriterStatistics {
    pub cb: u32,
    pub ll_last_timestamp_received: i64,
    pub ll_last_timestamp_encoded: i64,
    pub ll_last_timestamp_processed: i64,
    pub ll_last_stream_tick_received: i64,
    pub ll_last_sink_sample_request: i64,
    pub qw_num_samples_received: u64,
    pub qw_num_samples_encoded: u64,
    pub qw_num_samples_processed: u64,
    pub qw_num_stream_ticks_received: u64,
    pub dw_byte_count_queued: u32,
    pub qw_byte_count_processed: u64,
    pub dw_num_outstanding_sink_sample_requests: u32,
    pub dw_average_sample_rate_received: u32,
    pub dw_average_sample_rate_encoded: u32,
    pub dw_average_sample_rate_processed: u32,
}

const _: () = {
    assert!(std::mem::size_of::<MfSinkWriterStatistics>() == 112);
    assert!(std::mem::offset_of!(MfSinkWriterStatistics, cb) == 0);
    assert!(std::mem::offset_of!(MfSinkWriterStatistics, ll_last_timestamp_received) == 8);
    assert!(std::mem::offset_of!(MfSinkWriterStatistics, dw_byte_count_queued) == 80);
    assert!(std::mem::offset_of!(MfSinkWriterStatistics, qw_byte_count_processed) == 88);
    assert!(std::mem::offset_of!(MfSinkWriterStatistics, dw_average_sample_rate_processed) == 108);
};

// ============================================================================
// Win64 Export Facade
// ============================================================================

pub unsafe extern "win64" fn MFCreateSourceReaderFromURL(
    url: *const u16,
    attributes: *mut c_void,
    reader: *mut *mut c_void,
) -> HRESULT {
    super::mf::source_resolver::create_reader(None, url, attributes, reader)
}

pub unsafe extern "win64" fn MFCreateSourceReaderFromByteStream(
    stream: *mut c_void,
    attributes: *mut c_void,
    reader: *mut *mut c_void,
) -> HRESULT {
    super::mf::source_resolver::create_reader(Some(stream), std::ptr::null(), attributes, reader)
}

/// Entry point corresponding to Wine 12.0-rc2 dlls/mfreadwrite/reader.c.
/// The reader owns its source unless the disconnect attribute is set.
pub unsafe extern "win64" fn MFCreateSourceReaderFromMediaSource(
    source: *mut c_void,
    attributes: *mut c_void,
    reader: *mut *mut c_void,
) -> HRESULT {
    super::mf::source_reader::create_source_reader_from_media_source(source, attributes, reader)
}

pub unsafe extern "win64" fn MFCreateSinkWriterFromMediaSink(
    sink: *mut c_void,
    attributes: *mut c_void,
    writer: *mut *mut c_void,
) -> HRESULT {
    media_sink::create(sink, attributes, writer)
}

pub unsafe extern "win64" fn MFCreateSinkWriterFromURL(
    pwsz_output_url: *const u16,
    p_byte_stream: *mut c_void,
    p_attributes: *mut c_void,
    pp_sink_writer: *mut *mut c_void,
) -> HRESULT {
    writer::create_sink_writer_from_url(pwsz_output_url, p_byte_stream, p_attributes, pp_sink_writer)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests;
