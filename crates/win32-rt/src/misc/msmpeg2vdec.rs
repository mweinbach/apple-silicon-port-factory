// Ported from Wine 11.23 dlls/msmpeg2vdec/ (LGPL-2.1-or-later)
//! `msmpeg2vdec.dll`: Microsoft H.264 / MPEG-2 Video Decoder MFT
//! (`CLSID_MSH264DecoderMFT`, `CLSID_CMPEG2VidDecoderDS`).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    read_mf_sample, write_mf_sample, MFT_OUTPUT_DATA_BUFFER_INCOMPLETE,
    MFT_OUTPUT_STATUS_SAMPLE_READY,
};
use crate::misc::mf::source_reader::MftOutputDataBuffer;
use crate::misc::mferror::{
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use crate::misc::mfplat::format_helpers::{
    make_fourcc, mediatype_guid, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO, MF_VIDEO_FORMAT_I420, MF_VIDEO_FORMAT_IYUV,
    MF_VIDEO_FORMAT_NV12, MF_VIDEO_FORMAT_YUY2, MF_VIDEO_FORMAT_YV12,
};
use crate::misc::mfplat::{
    MFCalculateImageSize, MFCreateAttributes, MFCreateMediaType, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_FIXED_SIZE_SAMPLES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::misc::msauddecmft::IID_IMFTransform;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "?GetSurface@CVIDEOfilter@@QEAAJHPEAEJ@Z",
        ptr: crate::Ptr(cvideo_get_surface as *const ()),
    },
    crate::Export {
        name: "?GetSurfaceSize@CVIDEOfilter@@QEAAJHPEAJ@Z",
        ptr: crate::Ptr(cvideo_get_surface_size as *const ()),
    },
    crate::Export {
        name: "?LoadSurface@CVIDEOfilter@@QEAAJHPEAEK@Z",
        ptr: crate::Ptr(cvideo_load_surface as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs, Subtypes & MFT Attribute GUIDs
// ============================================================================

pub const CLSID_MSH264DecoderMFT: Guid = guid("62ce7e72-4c71-4d20-b15d-452831a87d9d");
pub const CLSID_CMPEG2VidDecoderDS: Guid = guid("212690fb-83e5-4526-8fd7-74478b7939cd");

pub const MF_VIDEO_FORMAT_H264: Guid = mediatype_guid(make_fourcc(b'H', b'2', b'6', b'4'));
pub const MF_VIDEO_FORMAT_H264_ES: Guid = guid("3f40f4f0-5622-4ff8-b6d8-a17a584bee5e");
pub const MF_VIDEO_FORMAT_MPEG2: Guid = guid("e06d8026-db46-11cf-b4d1-00805f6cbbea");

const MF_SA_D3D_AWARE: Guid = guid("eaa35c29-775e-488e-9b61-b3283e49583b");
const MF_SA_D3D11_AWARE: Guid = guid("206b4fc8-fcf9-4c51-afe3-9764369e33a0");
const MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE: Guid = guid("53476a11-3f13-49fb-ac42-ee2733c96741");
const MF_MT_MPEG_SEQUENCE_HEADER: Guid = guid("b03e6d68-a7de-4e76-828c-6b9031521942");

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;
const MFT_INPUT_STATUS_ACCEPT_DATA: u32 = 0x0000_0001;
const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 0x0000_0001;
const MFT_MESSAGE_SET_D3D_MANAGER: u32 = 0x0000_0002;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const H264_INPUT_SUBTYPES: &[Guid] = &[MF_VIDEO_FORMAT_H264, MF_VIDEO_FORMAT_H264_ES];
const H264_OUTPUT_SUBTYPES: &[Guid] = &[
    MF_VIDEO_FORMAT_NV12,
    MF_VIDEO_FORMAT_YV12,
    MF_VIDEO_FORMAT_IYUV,
    MF_VIDEO_FORMAT_I420,
    MF_VIDEO_FORMAT_YUY2,
];

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Wrapper & MediaType Helpers
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    unsafe fn retain(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            com_call_add_ref(ptr);
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    unsafe fn clone_raw(&self) -> *mut c_void {
        let p = self.as_ptr();
        com_call_add_ref(p);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

unsafe fn attr_get_guid(obj: *mut c_void, key: &Guid) -> Option<Guid> {
    let mut g = Guid::ZERO;
    if com_call_slot(obj, 10, key as *const Guid as u64, (&mut g as *mut Guid) as u64, 0) >= 0 {
        Some(g)
    } else {
        None
    }
}

unsafe fn attr_get_u64(obj: *mut c_void, key: &Guid) -> Option<u64> {
    let mut v = 0u64;
    if com_call_slot(obj, 8, key as *const Guid as u64, (&mut v as *mut u64) as u64, 0) >= 0 {
        Some(v)
    } else {
        None
    }
}

unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) {
    let _ = com_call_slot(obj, 24, key as *const Guid as u64, val as *const Guid as u64, 0);
}

unsafe fn attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) {
    let _ = com_call_slot(obj, 21, key as *const Guid as u64, val as u64, 0);
}

unsafe fn attr_set_u64(obj: *mut c_void, key: &Guid, val: u64) {
    let _ = com_call_slot(obj, 22, key as *const Guid as u64, val, 0);
}

unsafe fn attr_get_blob(obj: *mut c_void, key: &Guid) -> Option<Vec<u8>> {
    let mut size = 0u32;
    let hr = com_call_slot(obj, 14, key as *const Guid as u64, (&mut size as *mut u32) as u64, 0);
    if hr < 0 || size == 0 || size > 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let mut got = 0u32;
    let hr = com_call_slot_raw(
        obj,
        15,
        &[
            key as *const Guid as u64,
            buf.as_mut_ptr() as u64,
            size as u64,
            (&mut got as *mut u32) as u64,
        ],
    )?;
    if (hr as i32) < 0 {
        return None;
    }
    buf.truncate((got as usize).min(buf.len()));
    Some(buf)
}

// ============================================================================
// H.264 NALU Parsing, YUV420 Output Packing & Apple VideoToolbox Decoder
// ============================================================================

pub(in crate::misc) struct DecodedYuv420Frame {
    pub(in crate::misc) width: u32,
    pub(in crate::misc) height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

impl DecodedYuv420Frame {
    pub(in crate::misc) fn pack_to_subtype(&self, subtype: &Guid) -> Option<Vec<u8>> {
        let w = self.width as usize;
        let h = self.height as usize;
        let cw = (w + 1) / 2;
        let ch = (h + 1) / 2;
        if w == 0 || h == 0 || self.y.len() < w * h || self.u.len() < cw * ch || self.v.len() < cw * ch {
            return None;
        }
        if *subtype == MF_VIDEO_FORMAT_NV12 {
            let mut out = vec![0u8; w * h + w * ch];
            out[..w * h].copy_from_slice(&self.y[..w * h]);
            let uv_dst = &mut out[w * h..];
            for row in 0..ch {
                let d_row = row * w;
                let s_row = row * cw;
                for col in 0..cw {
                    let dst_off = d_row + col * 2;
                    if dst_off + 1 < uv_dst.len() {
                        uv_dst[dst_off] = self.u[s_row + col];
                        uv_dst[dst_off + 1] = self.v[s_row + col];
                    }
                }
            }
            Some(out)
        } else if *subtype == MF_VIDEO_FORMAT_IYUV || *subtype == MF_VIDEO_FORMAT_I420 {
            let mut out = Vec::with_capacity(w * h + cw * ch * 2);
            out.extend_from_slice(&self.y[..w * h]);
            out.extend_from_slice(&self.u[..cw * ch]);
            out.extend_from_slice(&self.v[..cw * ch]);
            Some(out)
        } else if *subtype == MF_VIDEO_FORMAT_YV12 {
            let mut out = Vec::with_capacity(w * h + cw * ch * 2);
            out.extend_from_slice(&self.y[..w * h]);
            out.extend_from_slice(&self.v[..cw * ch]);
            out.extend_from_slice(&self.u[..cw * ch]);
            Some(out)
        } else if *subtype == MF_VIDEO_FORMAT_YUY2 {
            let mut out = vec![0u8; w * h * 2];
            for y in 0..h {
                let cy = (y / 2).min(ch - 1);
                let mut x = 0usize;
                while x + 1 < w {
                    let cx = (x / 2).min(cw - 1);
                    let off = (y * w + x) * 2;
                    out[off] = self.y[y * w + x];
                    out[off + 1] = self.u[cy * cw + cx];
                    out[off + 2] = self.y[y * w + x + 1];
                    out[off + 3] = self.v[cy * cw + cx];
                    x += 2;
                }
            }
            Some(out)
        } else {
            None
        }
    }
}

fn split_annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    let mut nalus = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (_, payload_start) = starts[idx];
        let payload_end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            data.len()
        };
        if payload_start < payload_end {
            nalus.push(&data[payload_start..payload_end]);
        }
    }
    nalus
}

fn split_avcc_length_prefixed(data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut nalus = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if len == 0 || pos.checked_add(len)? > data.len() {
            return None;
        }
        nalus.push(&data[pos..pos + len]);
        pos += len;
    }
    (pos == data.len() && !nalus.is_empty()).then_some(nalus)
}

fn parse_h264_nalus(data: &[u8]) -> Vec<&[u8]> {
    let annex_b = split_annex_b_nalus(data);
    if !annex_b.is_empty() {
        return annex_b;
    }
    split_avcc_length_prefixed(data).unwrap_or_default()
}

fn extract_sps_pps_from_extradata(data: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut sps = None;
    let mut pps = None;
    let annex_b = split_annex_b_nalus(data);
    if !annex_b.is_empty() {
        for nalu in annex_b {
            match nalu[0] & 0x1F {
                7 => sps = Some(nalu.to_vec()),
                8 => pps = Some(nalu.to_vec()),
                _ => {}
            }
        }
        return (sps, pps);
    }
    // ISO/IEC 14496-15 AVCDecoderConfigurationRecord (`avcC`)
    if data.len() >= 7 && data[0] == 1 {
        let mut pos = 5usize;
        let num_sps = (data[pos] & 0x1F) as usize;
        pos += 1;
        for _ in 0..num_sps {
            if pos + 2 > data.len() {
                return (sps, pps);
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                return (sps, pps);
            }
            if sps.is_none() && len > 0 {
                sps = Some(data[pos..pos + len].to_vec());
            }
            pos += len;
        }
        if pos >= data.len() {
            return (sps, pps);
        }
        let num_pps = data[pos] as usize;
        pos += 1;
        for _ in 0..num_pps {
            if pos + 2 > data.len() {
                return (sps, pps);
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                return (sps, pps);
            }
            if pps.is_none() && len > 0 {
                pps = Some(data[pos..pos + len].to_vec());
            }
            pos += len;
        }
    }
    (sps, pps)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(in crate::misc) mod vt_h264 {
    use super::DecodedYuv420Frame;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::sync::Mutex;

    type OSStatus = i32;
    type CFAllocatorRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CMFormatDescriptionRef = *const c_void;
    type CMBlockBufferRef = *mut c_void;
    type CMSampleBufferRef = *mut c_void;
    type VTDecompressionSessionRef = *mut c_void;
    type CVImageBufferRef = *mut c_void;
    type CVPixelBufferRef = *mut c_void;
    type VTDecodeFrameFlags = u32;
    type VTDecodeInfoFlags = u32;
    type CMItemCount = isize;

    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
    const K_CV_PIXEL_FORMAT_420_PLANAR: i32 = u32::from_be_bytes(*b"y420") as i32;
    const K_CV_PIXEL_FORMAT_420_BIPLANAR: i32 = u32::from_be_bytes(*b"420v") as i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    const K_CM_TIME_INVALID: CMTime = CMTime {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMSampleTimingInfo {
        duration: CMTime,
        presentation_time_stamp: CMTime,
        decode_time_stamp: CMTime,
    }

    type VTDecompressionOutputCallback = unsafe extern "C" fn(
        decompression_output_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: VTDecodeInfoFlags,
        image_buffer: CVImageBufferRef,
        presentation_time_stamp: CMTime,
        presentation_duration: CMTime,
    );

    #[repr(C)]
    struct VTDecompressionOutputCallbackRecord {
        decompression_output_callback: VTDecompressionOutputCallback,
        decompression_output_ref_con: *mut c_void,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: CFAllocatorRef;
        static kCFAllocatorNull: CFAllocatorRef;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;

        fn CFRelease(cf: CFTypeRef);
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> CFDictionaryRef;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        static kCVPixelBufferPixelFormatTypeKey: CFStringRef;

        fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVPixelBufferRef, unlock_flags: u64) -> i32;
        fn CVPixelBufferGetPlaneCount(pixel_buffer: CVPixelBufferRef) -> usize;
        fn CVPixelBufferGetWidthOfPlane(pixel_buffer: CVPixelBufferRef, plane_index: usize) -> usize;
        fn CVPixelBufferGetHeightOfPlane(pixel_buffer: CVPixelBufferRef, plane_index: usize) -> usize;
        fn CVPixelBufferGetBytesPerRowOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> usize;
        fn CVPixelBufferGetBaseAddressOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> *mut c_void;
    }

    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            allocator: CFAllocatorRef,
            parameter_set_count: usize,
            parameter_set_pointers: *const *const u8,
            parameter_set_sizes: *const usize,
            nal_unit_header_length: i32,
            format_description_out: *mut CMFormatDescriptionRef,
        ) -> OSStatus;

        fn CMBlockBufferCreateWithMemoryBlock(
            structure_allocator: CFAllocatorRef,
            memory_block: *mut c_void,
            block_length: usize,
            block_allocator: CFAllocatorRef,
            custom_block_source: *const c_void,
            offset_to_data: usize,
            data_length: usize,
            flags: u32,
            block_buffer_out: *mut CMBlockBufferRef,
        ) -> OSStatus;

        fn CMSampleBufferCreateReady(
            allocator: CFAllocatorRef,
            data_buffer: CMBlockBufferRef,
            format_description: CMFormatDescriptionRef,
            num_samples: CMItemCount,
            num_sample_timing_entries: CMItemCount,
            sample_timing_array: *const CMSampleTimingInfo,
            num_sample_size_entries: CMItemCount,
            sample_size_array: *const usize,
            sample_buffer_out: *mut CMSampleBufferRef,
        ) -> OSStatus;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTDecompressionSessionCreate(
            allocator: CFAllocatorRef,
            video_format_description: CMFormatDescriptionRef,
            video_decoder_specification: CFDictionaryRef,
            destination_image_buffer_attributes: CFDictionaryRef,
            output_callback: *const c_void,
            decompression_session_out: *mut VTDecompressionSessionRef,
        ) -> OSStatus;

        fn VTDecompressionSessionDecodeFrame(
            session: VTDecompressionSessionRef,
            sample_buffer: CMSampleBufferRef,
            decode_flags: VTDecodeFrameFlags,
            source_frame_ref_con: *mut c_void,
            info_flags_out: *mut VTDecodeInfoFlags,
        ) -> OSStatus;

        fn VTDecompressionSessionFinishDelayedFrames(session: VTDecompressionSessionRef) -> OSStatus;
        fn VTDecompressionSessionWaitForAsynchronousFrames(
            session: VTDecompressionSessionRef,
        ) -> OSStatus;
        fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    }

    struct VtSink {
        frames: Mutex<VecDeque<DecodedYuv420Frame>>,
        last_status: Mutex<OSStatus>,
    }

    unsafe extern "C" fn vt_output_cb(
        decompression_output_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        _info_flags: VTDecodeInfoFlags,
        image_buffer: CVImageBufferRef,
        pts: CMTime,
        dur: CMTime,
    ) {
        if decompression_output_ref_con.is_null() {
            return;
        }
        let sink = &*(decompression_output_ref_con as *const VtSink);
        *sink.last_status.lock().unwrap_or_else(|e| e.into_inner()) = status;
        if status != 0 || image_buffer.is_null() {
            return;
        }
        if CVPixelBufferLockBaseAddress(image_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) != 0 {
            return;
        }
        let plane_count = CVPixelBufferGetPlaneCount(image_buffer);
        let y_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 0) as *const u8;
        let w = CVPixelBufferGetWidthOfPlane(image_buffer, 0);
        let h = CVPixelBufferGetHeightOfPlane(image_buffer, 0);
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 0);
        let frame = if !y_ptr.is_null() && w > 0 && h > 0 && y_stride >= w {
            let cw = (w + 1) / 2;
            let ch = (h + 1) / 2;
            let mut y_plane = vec![0u8; w * h];
            for row in 0..h {
                let s = std::slice::from_raw_parts(y_ptr.add(row * y_stride), w);
                y_plane[row * w..(row + 1) * w].copy_from_slice(s);
            }
            let mut u_plane = vec![128u8; cw * ch];
            let mut v_plane = vec![128u8; cw * ch];
            let chroma_ok = if plane_count >= 3 {
                let u_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 1) as *const u8;
                let u_w = CVPixelBufferGetWidthOfPlane(image_buffer, 1).min(cw);
                let u_h = CVPixelBufferGetHeightOfPlane(image_buffer, 1).min(ch);
                let u_s = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 1);
                let v_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 2) as *const u8;
                let v_w = CVPixelBufferGetWidthOfPlane(image_buffer, 2).min(cw);
                let v_h = CVPixelBufferGetHeightOfPlane(image_buffer, 2).min(ch);
                let v_s = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 2);
                if !u_ptr.is_null() && !v_ptr.is_null() && u_s >= u_w && v_s >= v_w {
                    for row in 0..u_h {
                        let s = std::slice::from_raw_parts(u_ptr.add(row * u_s), u_w);
                        u_plane[row * cw..row * cw + u_w].copy_from_slice(s);
                    }
                    for row in 0..v_h {
                        let s = std::slice::from_raw_parts(v_ptr.add(row * v_s), v_w);
                        v_plane[row * cw..row * cw + v_w].copy_from_slice(s);
                    }
                    true
                } else {
                    false
                }
            } else if plane_count == 2 {
                let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 1) as *const u8;
                let uv_w = CVPixelBufferGetWidthOfPlane(image_buffer, 1).min(cw);
                let uv_h = CVPixelBufferGetHeightOfPlane(image_buffer, 1).min(ch);
                let uv_s = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 1);
                if !uv_ptr.is_null() && uv_s >= uv_w * 2 {
                    for row in 0..uv_h {
                        let s = std::slice::from_raw_parts(uv_ptr.add(row * uv_s), uv_w * 2);
                        for col in 0..uv_w {
                            u_plane[row * cw + col] = s[col * 2];
                            v_plane[row * cw + col] = s[col * 2 + 1];
                        }
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if chroma_ok {
                let has_ts = source_frame_ref_con as usize != 0;
                Some(DecodedYuv420Frame {
                    width: w as u32,
                    height: h as u32,
                    y: y_plane,
                    u: u_plane,
                    v: v_plane,
                    timestamp: if has_ts && (pts.flags & 1) != 0 {
                        Some(pts.value)
                    } else {
                        None
                    },
                    duration: if (dur.flags & 1) != 0 && dur.value > 0 {
                        Some(dur.value)
                    } else {
                        None
                    },
                })
            } else {
                None
            }
        } else {
            None
        };
        CVPixelBufferUnlockBaseAddress(image_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY);
        if let Some(f) = frame {
            sink.frames
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_back(f);
        }
    }

    pub struct VtH264Decoder {
        sps: Vec<u8>,
        pps: Vec<u8>,
        format_desc: CMFormatDescriptionRef,
        session: VTDecompressionSessionRef,
        sink: *mut VtSink,
        next_synth_pts: i64,
    }

    unsafe impl Send for VtH264Decoder {}

    impl VtH264Decoder {
        pub fn new() -> Self {
            let sink = Box::into_raw(Box::new(VtSink {
                frames: Mutex::new(VecDeque::new()),
                last_status: Mutex::new(0),
            }));
            Self {
                sps: Vec::new(),
                pps: Vec::new(),
                format_desc: std::ptr::null(),
                session: std::ptr::null_mut(),
                sink,
                next_synth_pts: 1,
            }
        }

        unsafe fn teardown_session(&mut self) {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session as CFTypeRef);
                self.session = std::ptr::null_mut();
            }
            if !self.format_desc.is_null() {
                CFRelease(self.format_desc as CFTypeRef);
                self.format_desc = std::ptr::null();
            }
        }

        unsafe fn create_session(
            format_desc: CMFormatDescriptionRef,
            sink: *mut VtSink,
        ) -> Result<VTDecompressionSessionRef, String> {
            let cb = VTDecompressionOutputCallbackRecord {
                decompression_output_callback: vt_output_cb,
                decompression_output_ref_con: sink as *mut c_void,
            };
            let mut session: VTDecompressionSessionRef = std::ptr::null_mut();
            let mut last_st = -1;
            for fmt_val in [K_CV_PIXEL_FORMAT_420_PLANAR, K_CV_PIXEL_FORMAT_420_BIPLANAR] {
                let num = CFNumberCreate(
                    kCFAllocatorDefault,
                    K_CF_NUMBER_SINT32_TYPE,
                    &fmt_val as *const i32 as *const c_void,
                );
                let keys = [kCVPixelBufferPixelFormatTypeKey as *const c_void];
                let vals = [num as *const c_void];
                let attrs = CFDictionaryCreate(
                    kCFAllocatorDefault,
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks as *const u8,
                    &kCFTypeDictionaryValueCallBacks as *const u8,
                );
                last_st = VTDecompressionSessionCreate(
                    kCFAllocatorDefault,
                    format_desc,
                    std::ptr::null(),
                    attrs,
                    (&cb as *const VTDecompressionOutputCallbackRecord).cast::<c_void>(),
                    &mut session,
                );
                if !attrs.is_null() {
                    CFRelease(attrs);
                }
                if !num.is_null() {
                    CFRelease(num);
                }
                if last_st == 0 && !session.is_null() {
                    return Ok(session);
                }
            }
            Err(format!("VTDecompressionSessionCreate(H264) failed (OSStatus {last_st})"))
        }

        pub fn configure(&mut self, sps: &[u8], pps: &[u8]) -> Result<(), String> {
            if sps.is_empty() || pps.is_empty() {
                return Err("empty SPS or PPS".into());
            }
            if !self.session.is_null() && self.sps == sps && self.pps == pps {
                return Ok(());
            }
            unsafe {
                self.teardown_session();
                let ptrs = [sps.as_ptr(), pps.as_ptr()];
                let sizes = [sps.len(), pps.len()];
                let mut fmt: CMFormatDescriptionRef = std::ptr::null();
                let st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    kCFAllocatorDefault,
                    2,
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut fmt,
                );
                if st != 0 || fmt.is_null() {
                    return Err(format!(
                        "CMVideoFormatDescriptionCreateFromH264ParameterSets failed (OSStatus {st})"
                    ));
                }
                let session = match Self::create_session(fmt, self.sink) {
                    Ok(s) => s,
                    Err(e) => {
                        CFRelease(fmt);
                        return Err(e);
                    }
                };
                self.format_desc = fmt;
                self.session = session;
                self.sps = sps.to_vec();
                self.pps = pps.to_vec();
                Ok(())
            }
        }

        pub fn decode_avcc_au(
            &mut self,
            avcc_au: &[u8],
            timestamp: Option<i64>,
            duration: Option<i64>,
        ) -> Result<Vec<DecodedYuv420Frame>, String> {
            if self.session.is_null() || self.format_desc.is_null() {
                return Err("VideoToolbox H.264 session not configured".into());
            }
            if avcc_au.len() < 5 {
                return Err("AVCC access unit too short".into());
            }
            unsafe {
                let mut block_buf: CMBlockBufferRef = std::ptr::null_mut();
                let st = CMBlockBufferCreateWithMemoryBlock(
                    kCFAllocatorDefault,
                    avcc_au.as_ptr() as *mut c_void,
                    avcc_au.len(),
                    kCFAllocatorNull,
                    std::ptr::null(),
                    0,
                    avcc_au.len(),
                    0,
                    &mut block_buf,
                );
                if st != 0 || block_buf.is_null() {
                    return Err(format!("CMBlockBufferCreateWithMemoryBlock failed (OSStatus {st})"));
                }
                let pts_val = timestamp.unwrap_or_else(|| {
                    let v = self.next_synth_pts;
                    self.next_synth_pts = self.next_synth_pts.wrapping_add(333_333).max(1);
                    v
                });
                let timing = CMSampleTimingInfo {
                    duration: match duration {
                        Some(d) if d > 0 => CMTime {
                            value: d,
                            timescale: 10_000_000,
                            flags: 1,
                            epoch: 0,
                        },
                        _ => K_CM_TIME_INVALID,
                    },
                    presentation_time_stamp: CMTime {
                        value: pts_val,
                        timescale: 10_000_000,
                        flags: 1,
                        epoch: 0,
                    },
                    decode_time_stamp: K_CM_TIME_INVALID,
                };
                let sample_size = avcc_au.len();
                let mut sample_buf: CMSampleBufferRef = std::ptr::null_mut();
                let st2 = CMSampleBufferCreateReady(
                    kCFAllocatorDefault,
                    block_buf,
                    self.format_desc,
                    1,
                    1,
                    &timing,
                    1,
                    &sample_size,
                    &mut sample_buf,
                );
                if st2 != 0 || sample_buf.is_null() {
                    CFRelease(block_buf as CFTypeRef);
                    return Err(format!("CMSampleBufferCreateReady failed (OSStatus {st2})"));
                }

                let sink = &*self.sink;
                *sink.last_status.lock().unwrap_or_else(|e| e.into_inner()) = 0;
                let has_ts_tag = usize::from(timestamp.is_some()) as *mut c_void;
                let mut info_flags: VTDecodeInfoFlags = 0;
                let mut st3 = VTDecompressionSessionDecodeFrame(
                    self.session,
                    sample_buf,
                    0,
                    has_ts_tag,
                    &mut info_flags,
                );
                let cb_st = *sink.last_status.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(st3, -12903 | -12911) || matches!(cb_st, -12903 | -12911) {
                    if let Ok(new_s) = Self::create_session(self.format_desc, self.sink) {
                        if !self.session.is_null() {
                            VTDecompressionSessionInvalidate(self.session);
                            CFRelease(self.session as CFTypeRef);
                        }
                        self.session = new_s;
                        *sink.last_status.lock().unwrap_or_else(|e| e.into_inner()) = 0;
                        info_flags = 0;
                        st3 = VTDecompressionSessionDecodeFrame(
                            self.session,
                            sample_buf,
                            0,
                            has_ts_tag,
                            &mut info_flags,
                        );
                    }
                }
                CFRelease(sample_buf as CFTypeRef);
                CFRelease(block_buf as CFTypeRef);

                let final_cb_st = *sink.last_status.lock().unwrap_or_else(|e| e.into_inner());
                if st3 != 0 {
                    return Err(format!("VTDecompressionSessionDecodeFrame failed (OSStatus {st3})"));
                }
                if final_cb_st != 0 {
                    return Err(format!("VideoToolbox output callback failed (OSStatus {final_cb_st})"));
                }
                let mut out = Vec::new();
                let mut q = sink.frames.lock().unwrap_or_else(|e| e.into_inner());
                while let Some(f) = q.pop_front() {
                    out.push(f);
                }
                Ok(out)
            }
        }

        pub fn drain(&mut self) -> Vec<DecodedYuv420Frame> {
            let mut out = Vec::new();
            unsafe {
                if !self.session.is_null() {
                    let _ = VTDecompressionSessionFinishDelayedFrames(self.session);
                    let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
                }
                let sink = &*self.sink;
                let mut q = sink.frames.lock().unwrap_or_else(|e| e.into_inner());
                while let Some(f) = q.pop_front() {
                    out.push(f);
                }
            }
            out
        }

        pub fn flush(&mut self) {
            let _ = self.drain();
        }
    }

    impl Drop for VtH264Decoder {
        fn drop(&mut self) {
            unsafe {
                self.teardown_session();
                if !self.sink.is_null() {
                    drop(Box::from_raw(self.sink));
                    self.sink = std::ptr::null_mut();
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub(in crate::misc) mod vt_h264 {
    use super::DecodedYuv420Frame;
    pub struct VtH264Decoder;
    impl VtH264Decoder {
        pub fn new() -> Self {
            Self
        }
        pub fn configure(&mut self, _sps: &[u8], _pps: &[u8]) -> Result<(), String> {
            Err("VideoToolbox H.264 decoding requires macOS or iOS".into())
        }
        pub fn decode_avcc_au(
            &mut self,
            _avcc_au: &[u8],
            _timestamp: Option<i64>,
            _duration: Option<i64>,
        ) -> Result<Vec<DecodedYuv420Frame>, String> {
            Err("VideoToolbox H.264 decoding requires macOS or iOS".into())
        }
        pub fn drain(&mut self) -> Vec<DecodedYuv420Frame> {
            Vec::new()
        }
        pub fn flush(&mut self) {}
    }
}

unsafe fn clone_mt(src: *mut c_void) -> Result<Arc<OwnedCom>, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut dst);
    if hr < 0 || dst.is_null() {
        return Err(if hr < 0 { hr } else { E_OUTOFMEMORY });
    }
    let chr = com_call_slot(src, 32, dst as u64, 0, 0);
    if chr < 0 {
        com_call_release(dst);
        return Err(chr);
    }
    OwnedCom::from_raw(dst).ok_or(E_OUTOFMEMORY)
}

// ============================================================================
// H.264 / MPEG-2 Video Decoder MFT (`IMFTransform`, 26 slots)
// ============================================================================

struct H264MftState {
    input_type: Option<Arc<OwnedCom>>,
    output_type: Option<Arc<OwnedCom>>,
    output_subtype: Guid,
    attributes: Arc<OwnedCom>,
    d3d_manager: Option<Arc<OwnedCom>>,
    width: u32,
    height: u32,
    frame_rate: u64,
    pixel_aspect: u64,
    draining: bool,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    decoder: vt_h264::VtH264Decoder,
    decoded_output: VecDeque<DecodedYuv420Frame>,
}

#[repr(C)]
struct H264DecoderMftObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<H264MftState>,
}

#[inline]
unsafe fn h264_ref<'a>(this: usize) -> Option<&'a H264DecoderMftObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const H264DecoderMftObj))
    }
}

unsafe extern "win64" fn h264_qi(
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
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IMFTransform {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn h264_add_ref(this: usize) -> u32 {
    h264_ref(this).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn h264_release(this: usize) -> u32 {
    let Some(obj) = h264_ref(this) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut H264DecoderMftObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn h264_get_stream_limits(
    this: usize,
    p_in_min: *mut u32,
    p_in_max: *mut u32,
    p_out_min: *mut u32,
    p_out_max: *mut u32,
) -> HRESULT {
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if p_in_min.is_null() || p_in_max.is_null() || p_out_min.is_null() || p_out_max.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_in_min, 1);
    std::ptr::write_unaligned(p_in_max, 1);
    std::ptr::write_unaligned(p_out_min, 1);
    std::ptr::write_unaligned(p_out_max, 1);
    S_OK
}

unsafe extern "win64" fn h264_get_stream_count(
    this: usize,
    pc_in: *mut u32,
    pc_out: *mut u32,
) -> HRESULT {
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pc_in, 1);
    std::ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn h264_get_stream_ids(
    _this: usize,
    _in_sz: u32,
    _p_in: *mut u32,
    _out_sz: u32,
    _p_out: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_get_input_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    std::ptr::write_bytes(p_info, 0, 24);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0x0000_0001); // MFT_INPUT_STREAM_WHOLE_SAMPLES
    S_OK
}

unsafe extern "win64" fn h264_get_output_stream_info(
    this: usize,
    stream_id: u32,
    p_info: *mut u8,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (w, h, out_mt) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.width.max(16), st.height.max(16), st.output_type.clone())
    };
    let subtype = out_mt
        .and_then(|m| attr_get_guid(m.as_ptr(), &MF_MT_SUBTYPE))
        .unwrap_or(MF_VIDEO_FORMAT_NV12);
    let mut img_size = w.saturating_mul(h).saturating_mul(3) / 2;
    let _ = MFCalculateImageSize(&subtype, w, h, &mut img_size);
    std::ptr::write_unaligned(p_info as *mut u32, 0x0000_0203); // WHOLE_SAMPLES | SINGLE_SAMPLE_PER_BUFFER | CAN_PROVIDE_SAMPLES
    std::ptr::write_unaligned(p_info.add(4) as *mut u32, img_size);
    std::ptr::write_unaligned(p_info.add(8) as *mut u32, 0);
    S_OK
}

unsafe extern "win64" fn h264_get_attributes(this: usize, pp_attrs: *mut *mut c_void) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    let attrs = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).attributes);
    std::ptr::write_unaligned(pp_attrs, attrs.clone_raw());
    S_OK
}

unsafe extern "win64" fn h264_get_stream_attrs(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn h264_delete_input_stream(_this: usize, _id: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_add_input_streams(
    _this: usize,
    _c_streams: u32,
    _p_ids: *const u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_get_input_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if h264_ref(this).is_none() {
        return E_INVALIDARG;
    }
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(subtype) = H264_INPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, subtype);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn h264_get_output_available_type(
    this: usize,
    stream_id: u32,
    type_index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let (w, h, fr, par) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        (st.width, st.height, st.frame_rate, st.pixel_aspect)
    };
    let Some(&subtype) = H264_OUTPUT_SUBTYPES.get(type_index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr < 0 || mt.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    attr_set_guid(mt, &MF_MT_SUBTYPE, &subtype);
    attr_set_u64(mt, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
    attr_set_u64(mt, &MF_MT_FRAME_RATE, fr);
    attr_set_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO, par);
    attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2); // MFVideoInterlace_Progressive
    attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    attr_set_u32(mt, &MF_MT_FIXED_SIZE_SAMPLES, 1);
    std::ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn h264_set_input_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let (old_in, old_out) = {
                let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                st.sps = None;
                st.pps = None;
                st.decoded_output.clear();
                st.decoder.flush();
                (st.input_type.take(), st.output_type.take())
            };
            drop(old_in);
            drop(old_out);
        }
        return S_OK;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    if major != Some(MF_MEDIA_TYPE_VIDEO)
        || !subtype.is_some_and(|s| H264_INPUT_SUBTYPES.contains(&s))
    {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let fs = attr_get_u64(p_type, &MF_MT_FRAME_SIZE).unwrap_or((1280u64 << 32) | 720);
    let fr = attr_get_u64(p_type, &MF_MT_FRAME_RATE).unwrap_or((30u64 << 32) | 1);
    let par = attr_get_u64(p_type, &MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1u64 << 32) | 1);
    let seq_hdr = attr_get_blob(p_type, &MF_MT_MPEG_SEQUENCE_HEADER);
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.width = ((fs >> 32) as u32).max(16);
        st.height = ((fs & 0xFFFF_FFFF) as u32).max(16);
        st.frame_rate = fr;
        st.pixel_aspect = par;
        st.sps = None;
        st.pps = None;
        st.decoded_output.clear();
        st.decoder.flush();
        if let Some(ref hdr) = seq_hdr {
            let (sps, pps) = extract_sps_pps_from_extradata(hdr);
            if let Some(s) = sps {
                st.sps = Some(s);
            }
            if let Some(p) = pps {
                st.pps = Some(p);
            }
        }
        st.input_type.replace(cloned)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn h264_set_output_type(
    this: usize,
    stream_id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let old = obj
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .output_type
                .take();
            drop(old);
        }
        return S_OK;
    }
    if obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .is_none()
    {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let major = attr_get_guid(p_type, &MF_MT_MAJOR_TYPE);
    let subtype = attr_get_guid(p_type, &MF_MT_SUBTYPE);
    let Some(sub_guid) = subtype.filter(|s| H264_OUTPUT_SUBTYPES.contains(s)) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    if major != Some(MF_MEDIA_TYPE_VIDEO) {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let cloned = match clone_mt(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.output_subtype = sub_guid;
        st.output_type.replace(cloned)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn h264_get_input_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn h264_get_output_current_type(
    this: usize,
    stream_id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let mt = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_type
        .clone();
    let Some(mt) = mt else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match clone_mt(mt.as_ptr()) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c.clone_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn h264_get_input_status(
    this: usize,
    stream_id: u32,
    pdw_flags: *mut u32,
) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let flags = if st.input_type.is_some()
        && st.output_type.is_some()
        && !st.draining
        && st.decoded_output.len() < 16
    {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn h264_get_output_status(this: usize, pdw_flags: *mut u32) -> HRESULT {
    if pdw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let flags = if !st.decoded_output.is_empty() {
        MFT_OUTPUT_STATUS_SAMPLE_READY
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_flags, flags);
    S_OK
}

unsafe extern "win64" fn h264_set_output_bounds(
    _this: usize,
    _lower: i64,
    _upper: i64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_process_event(
    _this: usize,
    _stream_id: u32,
    _p_event: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn h264_process_message(
    this: usize,
    msg: u32,
    param: usize,
) -> HRESULT {
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if msg == MFT_MESSAGE_SET_D3D_MANAGER {
        let new_mgr = OwnedCom::retain(param as *mut c_void);
        let old_mgr = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut st.d3d_manager, new_mgr)
        };
        drop(old_mgr);
        return S_OK;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => {
            st.draining = false;
            st.decoded_output.clear();
            st.decoder.flush();
        }
        MFT_MESSAGE_COMMAND_DRAIN => {
            st.draining = true;
            let drained = st.decoder.drain();
            for frame in drained {
                st.width = frame.width;
                st.height = frame.height;
                st.decoded_output.push_back(frame);
            }
        }
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING | MFT_MESSAGE_NOTIFY_START_OF_STREAM => {
            st.draining = false;
        }
        _ => {}
    }
    S_OK
}

unsafe extern "win64" fn h264_process_input(
    this: usize,
    stream_id: u32,
    p_sample: *mut c_void,
    flags: u32,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    if flags != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if stream_id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }

    // Validate transform readiness before reading sample buffers via COM.
    {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.draining || st.decoded_output.len() >= 16 {
            return MF_E_NOTACCEPTING;
        }
    }

    let Some((raw_bytes, ts, dur)) = read_mf_sample(p_sample) else {
        return E_INVALIDARG;
    };
    if raw_bytes.is_empty() {
        return S_OK;
    }

    let nalus = parse_h264_nalus(&raw_bytes);
    if nalus.is_empty() {
        log::warn!(
            target: "msmpeg2vdec",
            "ProcessInput: sample ({} bytes) contained no valid H.264 Annex-B or AVCC NALUs",
            raw_bytes.len()
        );
        return E_FAIL;
    }

    let mut avcc_au = Vec::with_capacity(raw_bytes.len() + 16);
    let mut new_sps: Option<Vec<u8>> = None;
    let mut new_pps: Option<Vec<u8>> = None;
    for nalu in nalus {
        let nalu_type = nalu[0] & 0x1F;
        match nalu_type {
            7 => new_sps = Some(nalu.to_vec()),
            8 => new_pps = Some(nalu.to_vec()),
            1..=5 => {
                avcc_au.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
                avcc_au.extend_from_slice(nalu);
            }
            _ => {}
        }
    }

    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input_type.is_none() || st.output_type.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if let Some(s) = new_sps {
        st.sps = Some(s);
    }
    if let Some(p) = new_pps {
        st.pps = Some(p);
    }
    if avcc_au.is_empty() {
        // Pure parameter-set/AUD/SEI access unit: stored SPS/PPS cleanly; no picture slice yet.
        return S_OK;
    }
    let (Some(sps), Some(pps)) = (st.sps.clone(), st.pps.clone()) else {
        // Wait for initial SPS/PPS before decoding slices (standard H.264 stream join).
        return S_OK;
    };
    if let Err(e) = st.decoder.configure(&sps, &pps) {
        log::warn!(target: "msmpeg2vdec", "ProcessInput: VideoToolbox H.264 init failed: {e}");
        return E_FAIL;
    }
    match st.decoder.decode_avcc_au(&avcc_au, ts, dur) {
        Ok(frames) => {
            for frame in frames {
                st.width = frame.width;
                st.height = frame.height;
                st.decoded_output.push_back(frame);
            }
            S_OK
        }
        Err(e) => {
            log::warn!(target: "msmpeg2vdec", "ProcessInput: VideoToolbox H.264 decode failed: {e}");
            E_FAIL
        }
    }
}

unsafe extern "win64" fn h264_process_output(
    this: usize,
    _flags: u32,
    c_output_buffers: u32,
    p_output_samples: *mut u8,
    pdw_status: *mut u32,
) -> HRESULT {
    if pdw_status.is_null() || p_output_samples.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status, 0);
    let Some(obj) = h264_ref(this) else {
        return E_INVALIDARG;
    };
    if c_output_buffers == 0 {
        return E_INVALIDARG;
    }
    let (frame, out_subtype, remaining) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type.is_none() || st.output_type.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let Some(frame) = st.decoded_output.pop_front() else {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        };
        (frame, st.output_subtype, !st.decoded_output.is_empty())
    };
    let Some(packed) = frame.pack_to_subtype(&out_subtype) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    let out_ptr = p_output_samples as *mut MftOutputDataBuffer;
    let mut out_buf = std::ptr::read_unaligned(out_ptr);
    out_buf.dw_status = if remaining {
        MFT_OUTPUT_DATA_BUFFER_INCOMPLETE
    } else {
        0
    };
    let hr = write_mf_sample(&mut out_buf.p_sample, &packed, frame.timestamp, frame.duration);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(out_ptr, out_buf);
    S_OK
}

fn h264_mft_vtable() -> &'static [usize; 26] {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            h264_qi as *const () as usize,
            h264_add_ref as *const () as usize,
            h264_release as *const () as usize,
            h264_get_stream_limits as *const () as usize,
            h264_get_stream_count as *const () as usize,
            h264_get_stream_ids as *const () as usize,
            h264_get_input_stream_info as *const () as usize,
            h264_get_output_stream_info as *const () as usize,
            h264_get_attributes as *const () as usize,
            h264_get_stream_attrs as *const () as usize,
            h264_get_stream_attrs as *const () as usize,
            h264_delete_input_stream as *const () as usize,
            h264_add_input_streams as *const () as usize,
            h264_get_input_available_type as *const () as usize,
            h264_get_output_available_type as *const () as usize,
            h264_set_input_type as *const () as usize,
            h264_set_output_type as *const () as usize,
            h264_get_input_current_type as *const () as usize,
            h264_get_output_current_type as *const () as usize,
            h264_get_input_status as *const () as usize,
            h264_get_output_status as *const () as usize,
            h264_set_output_bounds as *const () as usize,
            h264_process_event as *const () as usize,
            h264_process_message as *const () as usize,
            h264_process_input as *const () as usize,
            h264_process_output as *const () as usize,
        ])
    })
}

unsafe fn create_h264_decoder_mft(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (riid, ppv);
        return E_NOTIMPL;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut attrs: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateAttributes(&mut attrs, 8);
        if hr < 0 || attrs.is_null() {
            return if hr < 0 { hr } else { E_OUTOFMEMORY };
        }
        attr_set_u32(attrs, &MF_SA_D3D_AWARE, 1);
        attr_set_u32(attrs, &MF_SA_D3D11_AWARE, 1);
        attr_set_u32(attrs, &MFT_SUPPORT_DYNAMIC_FORMAT_CHANGE, 1);
        let Some(attrs_owned) = OwnedCom::from_raw(attrs) else {
            return E_OUTOFMEMORY;
        };
        let obj = Box::new(H264DecoderMftObj {
            vtbl: h264_mft_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            state: Mutex::new(H264MftState {
                input_type: None,
                output_type: None,
                output_subtype: MF_VIDEO_FORMAT_NV12,
                attributes: attrs_owned,
                d3d_manager: None,
                width: 1280,
                height: 720,
                frame_rate: (30u64 << 32) | 1,
                pixel_aspect: (1u64 << 32) | 1,
                draining: false,
                sps: None,
                pps: None,
                decoder: vt_h264::VtH264Decoder::new(),
                decoded_output: VecDeque::new(),
            }),
        });
        let ptr = Box::into_raw(obj) as *mut c_void;
        let qhr = com_call_qi(ptr, riid, ppv);
        com_call_release(ptr);
        qhr
    }
}

// ============================================================================
// IClassFactory & CVIDEOfilter C++ Mangled Exports
// ============================================================================

#[repr(C)]
struct H264FactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if this == 0 {
        return E_INVALIDARG;
    }
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*(this as *const H264FactoryObj)).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    if this == 0 {
        0
    } else {
        (*(this as *const H264FactoryObj)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    let prev = (*(this as *const H264FactoryObj)).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut H264FactoryObj);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn cf_create_instance(
    _this: usize,
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_h264_decoder_mft(riid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: usize, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let mut cur = SERVER_LOCKS.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_sub(1);
            match SERVER_LOCKS.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
    S_OK
}

fn h264_cf_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn cvideo_get_surface(
    _this: *mut c_void,
    _idx: i32,
    _buf: *mut u8,
    _len: i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cvideo_get_surface_size(
    _this: *mut c_void,
    _idx: i32,
    p_size: *mut i32,
) -> HRESULT {
    if !p_size.is_null() {
        std::ptr::write_unaligned(p_size, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cvideo_load_surface(
    _this: *mut c_void,
    _idx: i32,
    _buf: *mut u8,
    _len: u32,
) -> HRESULT {
    E_NOTIMPL
}

// ============================================================================
// Exported Functions (`msmpeg2vdec.dll`)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_MSH264DecoderMFT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = Box::new(H264FactoryObj {
        vtbl: h264_cf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let hr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn GetH264DecoderFunctionTable(pp_table: *mut *mut c_void) -> HRESULT {
    if !pp_table.is_null() {
        write_null_out(pp_table);
    }
    E_NOTIMPL
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_decoder_mft_negotiation_and_d3d_attributes() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut tbl: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetH264DecoderFunctionTable(&mut tbl), E_NOTIMPL);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSH264DecoderMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // Check D3D11 aware attribute
            let mut attrs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 8, (&mut attrs as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            let mut d3d11 = 0u32;
            assert_eq!(
                com_call_slot(
                    attrs,
                    7,
                    &MF_SA_D3D11_AWARE as *const Guid as u64,
                    (&mut d3d11 as *mut u32) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(d3d11, 1);

            // Configure H264 1920x1080 input -> verify NV12 output preserves dimensions
            let mut in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 13, 0, 0, (&mut in_mt as *mut *mut c_void) as u64),
                S_OK
            );
            attr_set_u64(in_mt, &MF_MT_FRAME_SIZE, (1920u64 << 32) | 1080);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);

            let mut out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(attr_get_guid(out_mt, &MF_MT_SUBTYPE), Some(MF_VIDEO_FORMAT_NV12));
            assert_eq!(
                attr_get_u64(out_mt, &MF_MT_FRAME_SIZE),
                Some((1920u64 << 32) | 1080)
            );
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);

            let mut out_info = [0u8; 12];
            assert_eq!(
                com_call_slot(mft, 7, 0, out_info.as_mut_ptr() as u64, 0),
                S_OK
            );
            let cb_size = u32::from_le_bytes([out_info[4], out_info[5], out_info[6], out_info[7]]);
            assert_eq!(cb_size, 1920 * 1080 * 3 / 2);

            // Unsupported MPEG-2 class and input subtype fail honestly.
            let mut mpeg2_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CMPEG2VidDecoderDS, &IID_IClassFactory, &mut mpeg2_cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
            let mut mpeg2_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mpeg2_mt), S_OK);
            attr_set_guid(mpeg2_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            attr_set_guid(mpeg2_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_MPEG2);
            assert_eq!(com_call_slot(mft, 15, 0, mpeg2_mt as u64, 0), MF_E_INVALIDMEDIATYPE);
            com_call_release(mpeg2_mt);

            com_call_release(out_mt);
            com_call_release(in_mt);
            com_call_release(attrs);
            com_call_release(mft);
            com_call_release(cf);
        }
    }

    #[test]
    fn h264_decoder_mft_decodes_real_h264_frames_via_videotoolbox() {
        unsafe {
            // 1. Encode a 64x64 IYUV frame with uniform Y=200, U=90, V=170 into valid H.264 Annex-B
            //    using `mfh264enc`'s CLSID_MSH264EncoderMFT.
            let (w, h) = (64usize, 64usize);
            let mut iyuv = Vec::with_capacity(w * h * 3 / 2);
            iyuv.resize(w * h, 200u8);
            iyuv.resize(w * h + (w / 2) * (h / 2), 90u8);
            iyuv.resize(w * h * 3 / 2, 170u8);

            let mut enc_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::misc::mfh264enc::DllGetClassObject(
                    &crate::misc::mfh264enc::CLSID_MSH264EncoderMFT,
                    &IID_IClassFactory,
                    &mut enc_cf,
                ),
                S_OK
            );
            let mut enc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    enc_cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut enc as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let mut enc_in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut enc_in_mt), S_OK);
            attr_set_guid(enc_in_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            attr_set_guid(enc_in_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_IYUV);
            attr_set_u64(enc_in_mt, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
            assert_eq!(com_call_slot(enc, 15, 0, enc_in_mt as u64, 0), S_OK);

            let mut enc_out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut enc_out_mt), S_OK);
            attr_set_guid(enc_out_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            attr_set_guid(enc_out_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_H264);
            attr_set_u64(enc_out_mt, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
            assert_eq!(com_call_slot(enc, 16, 0, enc_out_mt as u64, 0), S_OK);

            let mut raw_sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                write_mf_sample(&mut raw_sample, &iyuv, Some(1_000_000), Some(333_333)),
                S_OK
            );
            assert_eq!(com_call_slot(enc, 24, 0, raw_sample as u64, 0), S_OK);

            let mut enc_odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: std::ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: std::ptr::null_mut(),
            };
            let mut enc_status = 0u32;
            let enc_hr = com_call_slot_raw(
                enc,
                25,
                &[
                    0,
                    1,
                    (&mut enc_odb as *mut MftOutputDataBuffer) as u64,
                    (&mut enc_status as *mut u32) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(enc_hr, S_OK);
            assert!(!enc_odb.p_sample.is_null());

            // 2. Feed the encoded H.264 sample into CLSID_MSH264DecoderMFT and decode to NV12.
            let mut dec_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSH264DecoderMFT, &IID_IClassFactory, &mut dec_cf),
                S_OK
            );
            let mut dec: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dec_cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    (&mut dec as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let mut dec_in_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut dec_in_mt), S_OK);
            attr_set_guid(dec_in_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            attr_set_guid(dec_in_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_H264);
            attr_set_u64(dec_in_mt, &MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
            assert_eq!(com_call_slot(dec, 15, 0, dec_in_mt as u64, 0), S_OK);

            let mut dec_out_mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(dec, 14, 0, 0, (&mut dec_out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(dec, 16, 0, dec_out_mt as u64, 0), S_OK);

            // Corrupt non-H.264 garbage must return E_FAIL instead of silently discarding input.
            let mut bad_sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(write_mf_sample(&mut bad_sample, b"not_h264_bytes", None, None), S_OK);
            assert_eq!(com_call_slot(dec, 24, 0, bad_sample as u64, 0), E_FAIL);
            com_call_release(bad_sample);

            // ProcessInput with real H.264 sample decodes a frame ready for ProcessOutput.
            assert_eq!(com_call_slot(dec, 24, 0, enc_odb.p_sample as u64, 0), S_OK);

            let mut out_flags = 0u32;
            assert_eq!(
                com_call_slot(dec, 20, (&mut out_flags as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(out_flags, MFT_OUTPUT_STATUS_SAMPLE_READY);

            let mut dec_odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: std::ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: std::ptr::null_mut(),
            };
            let mut dec_status = 0u32;
            let dec_hr = com_call_slot_raw(
                dec,
                25,
                &[
                    0,
                    1,
                    (&mut dec_odb as *mut MftOutputDataBuffer) as u64,
                    (&mut dec_status as *mut u32) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(dec_hr, S_OK);
            assert!(!dec_odb.p_sample.is_null());

            let (nv12, out_ts, out_dur) =
                read_mf_sample(dec_odb.p_sample).expect("decoded NV12 sample must be readable");
            assert_eq!(nv12.len(), w * h * 3 / 2);
            assert_eq!(out_ts, Some(1_000_000));
            assert_eq!(out_dur, Some(333_333));
            // Verify luma and interleaved UV pixels match the encoded I_PCM values.
            assert!((nv12[0] as i32 - 200).abs() <= 2, "Y[0]={}", nv12[0]);
            assert!(
                (nv12[w * h / 2 + w / 2] as i32 - 200).abs() <= 2,
                "Y[center]={}",
                nv12[w * h / 2 + w / 2]
            );
            assert!((nv12[w * h] as i32 - 90).abs() <= 2, "U[0]={}", nv12[w * h]);
            assert!((nv12[w * h + 1] as i32 - 170).abs() <= 2, "V[0]={}", nv12[w * h + 1]);

            // Subsequent ProcessOutput returns MF_E_TRANSFORM_NEED_MORE_INPUT once drained.
            let mut dec_odb2 = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: std::ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: std::ptr::null_mut(),
            };
            let dec_hr2 = com_call_slot_raw(
                dec,
                25,
                &[
                    0,
                    1,
                    (&mut dec_odb2 as *mut MftOutputDataBuffer) as u64,
                    (&mut dec_status as *mut u32) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(dec_hr2, MF_E_TRANSFORM_NEED_MORE_INPUT);

            com_call_release(dec_odb.p_sample);
            com_call_release(dec_out_mt);
            com_call_release(dec_in_mt);
            com_call_release(dec);
            com_call_release(dec_cf);
            com_call_release(enc_odb.p_sample);
            com_call_release(raw_sample);
            com_call_release(enc_out_mt);
            com_call_release(enc_in_mt);
            com_call_release(enc);
            com_call_release(enc_cf);
        }
    }
}
