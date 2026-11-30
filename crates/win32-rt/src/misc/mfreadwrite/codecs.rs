//! Native Apple VideoToolbox (H.264 / HEVC) and AudioToolbox (AAC-LC) encoders
//! backing `mfreadwrite.dll!IMFSinkWriter` on both macOS and iOS.

use std::ffi::c_void;
use std::sync::Mutex;

use crate::types::{E_FAIL, E_INVALIDARG, HRESULT};

use super::MF_E_TOPO_CODEC_NOT_FOUND;

/// Video input pixel format supported by [`AppleVideoEncoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoInputFormat {
    /// 32-bit BGRA/BGRX (`MFVideoFormat_RGB32` / `MFVideoFormat_ARGB32`).
    Bgra32,
    /// 4:2:0 bi-planar Y + interleaved UV (`MFVideoFormat_NV12`).
    Nv12,
    /// 4:2:0 planar Y + U + V (`MFVideoFormat_I420`).
    I420,
    /// 4:2:2 packed Y0 U0 Y1 V0 (`MFVideoFormat_YUY2`).
    Yuy2,
}

/// Target video codec supported by [`AppleVideoEncoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoCodec {
    H264,
    Hevc,
}

/// Bitstream framing of an [`EncodedPacket`] payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PacketFraming {
    /// 4-byte big-endian length-prefixed NAL units (ISO 14496-15 AVCC/HVCC from VideoToolbox).
    LengthPrefixed,
    /// Caller-supplied passthrough bytes (may be Annex-B, AVCC/HVCC, raw PCM, or AAC).
    Passthrough,
}

/// One encoded compressed video or audio access unit.
#[derive(Clone, Debug)]
pub(crate) struct EncodedPacket {
    pub data: Vec<u8>,
    pub pts_100ns: i64,
    pub dur_100ns: i64,
    pub is_keyframe: bool,
    pub framing: PacketFraming,
}

/// Build an ISO 14496-3 2-byte AAC-LC `AudioSpecificConfig` from `(sample_rate, channels)`.
pub(crate) fn build_aac_lc_audio_specific_config(sample_rate: u32, channels: u16) -> Vec<u8> {
    const FREQ_TABLE: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let audio_object_type: u16 = 2; // AAC-LC
    let ch_cfg: u16 = match channels {
        1..=6 => channels,
        8 => 7,
        _ => 2,
    };
    if let Some(freq_idx) = FREQ_TABLE.iter().position(|&f| f == sample_rate) {
        let idx = freq_idx as u16;
        let word = (audio_object_type << 11) | (idx << 7) | (ch_cfg << 3);
        vec![(word >> 8) as u8, (word & 0xFF) as u8]
    } else {
        // Explicit 24-bit frequency (freq_idx = 0xF)
        let b0 = ((audio_object_type as u8) << 3) | 0x07;
        let b1 = 0x80 | (((sample_rate >> 17) & 0x7F) as u8);
        let b2 = ((sample_rate >> 9) & 0xFF) as u8;
        let b3 = ((sample_rate >> 1) & 0xFF) as u8;
        let b4 = (((sample_rate & 1) as u8) << 7) | (((ch_cfg as u8) & 0x0F) << 3);
        vec![b0, b1, b2, b3, b4]
    }
}

/// Build an ISO 14496-15 `avcC` decoder configuration record from raw H.264 SPS + PPS NAL units
/// (without Annex-B start codes).
pub(crate) fn build_avcc_from_sps_pps(sps_list: &[Vec<u8>], pps_list: &[Vec<u8>]) -> Option<Vec<u8>> {
    let sps0 = sps_list.first()?;
    if sps0.len() < 4 {
        return None;
    }
    let mut out = Vec::with_capacity(16 + sps0.len());
    out.push(1); // configurationVersion
    out.push(sps0[1]); // AVCProfileIndication
    out.push(sps0[2]); // profile_compatibility
    out.push(sps0[3]); // AVCLevelIndication
    out.push(0xFF); // 6 reserved '1' bits + lengthSizeMinusOne = 3 (4-byte NAL length)
    let n_sps = sps_list.len().min(31);
    out.push(0xE0 | (n_sps as u8));
    for sps in sps_list.iter().take(n_sps) {
        let len = sps.len().min(u16::MAX as usize) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&sps[..len as usize]);
    }
    let n_pps = pps_list.len().min(255);
    out.push(n_pps as u8);
    for pps in pps_list.iter().take(n_pps) {
        let len = pps.len().min(u16::MAX as usize) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&pps[..len as usize]);
    }
    Some(out)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) use apple::{AppleAudioEncoder, AppleVideoEncoder};

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple {
    use super::*;

    type OSStatus = i32;
    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CVPixelBufferRef = *mut c_void;
    type VTCompressionSessionRef = *mut c_void;
    type CMSampleBufferRef = *mut c_void;
    type CMBlockBufferRef = *mut c_void;
    type CMFormatDescriptionRef = *const c_void;
    type AudioConverterRef = *mut c_void;

    const NO_ERR: OSStatus = 0;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    const K_CM_VIDEO_CODEC_H264: u32 = u32::from_be_bytes(*b"avc1");
    const K_CM_VIDEO_CODEC_HEVC: u32 = u32::from_be_bytes(*b"hvc1");

    const K_CV_PIXEL_FORMAT_32BGRA: u32 = u32::from_be_bytes(*b"BGRA");
    const K_CV_PIXEL_FORMAT_420V: u32 = u32::from_be_bytes(*b"420v");
    const K_CV_PIXEL_FORMAT_Y420: u32 = u32::from_be_bytes(*b"y420");
    const K_CV_PIXEL_FORMAT_YUVS: u32 = u32::from_be_bytes(*b"yuvs");

    const K_CM_TIME_FLAGS_VALID: u32 = 1;
    const K_VT_ENCODE_INFO_FRAME_DROPPED: u32 = 2;

    const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const K_AUDIO_FORMAT_MPEG4_AAC: u32 = u32::from_be_bytes(*b"aac ");
    const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
    const K_AUDIO_FORMAT_FLAG_IS_SIGNED_INT: u32 = 1 << 2;
    const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
    const K_AUDIO_CONVERTER_ENCODE_BIT_RATE: u32 = u32::from_be_bytes(*b"brat");
    const K_AUDIO_CONVERTER_COMPRESSION_MAGIC_COOKIE: u32 = u32::from_be_bytes(*b"cmgc");
    const K_AUDIO_CONVERTER_MAX_OUTPUT_PACKET_SIZE: u32 = u32::from_be_bytes(*b"xops");
    const K_AUDIO_CONVERTER_PRIME_INFO: u32 = u32::from_be_bytes(*b"prim");
    /// Custom non-zero sentinel returned by `audio_input_proc` when buffered PCM is temporarily
    /// exhausted (unlike `noErr` + 0 packets, which signals permanent EOF to `AudioConverter`).
    const K_AUDIO_NO_MORE_DATA: OSStatus = 0x6E6D_6461; // 'nmda'

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    const _: () = assert!(std::mem::size_of::<CMTime>() == 24);

    const CM_TIME_INVALID: CMTime = CMTime {
        value: 0,
        timescale: 0,
        flags: 0,
        epoch: 0,
    };

    fn cm_time_from_100ns(t_100ns: i64) -> CMTime {
        CMTime {
            value: t_100ns,
            timescale: 10_000_000,
            flags: K_CM_TIME_FLAGS_VALID,
            epoch: 0,
        }
    }

    fn cm_time_to_100ns(t: CMTime) -> Option<i64> {
        if (t.flags & K_CM_TIME_FLAGS_VALID) == 0 || t.timescale <= 0 {
            return None;
        }
        let scaled = (t.value as i128) * 10_000_000i128 / (t.timescale as i128);
        Some(scaled.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioStreamBasicDescription {
        sample_rate: f64,
        format_id: u32,
        format_flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels_per_frame: u32,
        bits_per_channel: u32,
        reserved: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioBuffer {
        number_channels: u32,
        data_byte_size: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioBufferList {
        number_buffers: u32,
        buffers: [AudioBuffer; 1],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AudioStreamPacketDescription {
        start_offset: i64,
        variable_frames_in_packet: u32,
        data_byte_size: u32,
    }

    type VTCompressionOutputCallback = unsafe extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    );

    type AudioConverterComplexInputDataProc = unsafe extern "C" fn(
        in_audio_converter: AudioConverterRef,
        io_number_data_packets: *mut u32,
        io_data: *mut AudioBufferList,
        out_data_packet_description: *mut *mut AudioStreamPacketDescription,
        in_user_data: *mut c_void,
    ) -> OSStatus;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AudioConverterPrimeInfo {
        leading_frames: u32,
        trailing_frames: u32,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanFalse: CFTypeRef;
        static kCFBooleanTrue: CFTypeRef;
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
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
        fn CFDataGetLength(the_data: CFDataRef) -> isize;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferCreate(
            allocator: CFAllocatorRef,
            width: usize,
            height: usize,
            pixel_format_type: u32,
            pixel_buffer_attributes: CFDictionaryRef,
            pixel_buffer_out: *mut CVPixelBufferRef,
        ) -> OSStatus;
        fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> OSStatus;
        fn CVPixelBufferUnlockBaseAddress(
            pixel_buffer: CVPixelBufferRef,
            unlock_flags: u64,
        ) -> OSStatus;
        fn CVPixelBufferGetBaseAddress(pixel_buffer: CVPixelBufferRef) -> *mut u8;
        fn CVPixelBufferGetBytesPerRow(pixel_buffer: CVPixelBufferRef) -> usize;
        fn CVPixelBufferGetBaseAddressOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> *mut c_void;
        fn CVPixelBufferGetBytesPerRowOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> usize;
        fn CVPixelBufferRelease(pixel_buffer: CVPixelBufferRef);
    }

    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        static kCMSampleAttachmentKey_NotSync: CFStringRef;
        static kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: CFStringRef;
        fn CMSampleBufferGetDataBuffer(sbuf: CMSampleBufferRef) -> CMBlockBufferRef;
        fn CMSampleBufferGetFormatDescription(sbuf: CMSampleBufferRef) -> CMFormatDescriptionRef;
        fn CMSampleBufferGetPresentationTimeStamp(sbuf: CMSampleBufferRef) -> CMTime;
        fn CMSampleBufferGetDuration(sbuf: CMSampleBufferRef) -> CMTime;
        fn CMSampleBufferGetSampleAttachmentsArray(
            sbuf: CMSampleBufferRef,
            create_if_necessary: u8,
        ) -> CFArrayRef;
        fn CMBlockBufferGetDataLength(the_buffer: CMBlockBufferRef) -> usize;
        fn CMBlockBufferCopyDataBytes(
            the_source_buffer: CMBlockBufferRef,
            offset_to_data: usize,
            data_length: usize,
            destination: *mut c_void,
        ) -> OSStatus;
        fn CMFormatDescriptionGetExtension(
            desc: CMFormatDescriptionRef,
            extension_key: CFStringRef,
        ) -> CFTypeRef;
        fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            video_desc: CMFormatDescriptionRef,
            parameter_set_index: usize,
            parameter_set_pointer_out: *mut *const u8,
            parameter_set_size_out: *mut usize,
            parameter_set_count_out: *mut usize,
            nal_unit_header_length_out: *mut i32,
        ) -> OSStatus;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
        static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
        static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
        static kVTCompressionPropertyKey_RealTime: CFStringRef;
        static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
        fn VTCompressionSessionCreate(
            allocator: CFAllocatorRef,
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFDictionaryRef,
            source_image_buffer_attributes: CFDictionaryRef,
            compressed_data_allocator: CFAllocatorRef,
            output_callback: Option<VTCompressionOutputCallback>,
            output_callback_ref_con: *mut c_void,
            compression_session_out: *mut VTCompressionSessionRef,
        ) -> OSStatus;
        fn VTSessionSetProperty(
            session: VTCompressionSessionRef,
            property_key: CFStringRef,
            property_value: CFTypeRef,
        ) -> OSStatus;
        fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> OSStatus;
        fn VTCompressionSessionEncodeFrame(
            session: VTCompressionSessionRef,
            image_buffer: CVPixelBufferRef,
            presentation_time_stamp: CMTime,
            duration: CMTime,
            frame_properties: CFDictionaryRef,
            source_frame_refcon: *mut c_void,
            info_flags_out: *mut u32,
        ) -> OSStatus;
        fn VTCompressionSessionCompleteFrames(
            session: VTCompressionSessionRef,
            complete_until_presentation_time_stamp: CMTime,
        ) -> OSStatus;
        fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        fn AudioConverterNew(
            in_source_format: *const AudioStreamBasicDescription,
            in_destination_format: *const AudioStreamBasicDescription,
            out_audio_converter: *mut AudioConverterRef,
        ) -> OSStatus;
        fn AudioConverterDispose(in_audio_converter: AudioConverterRef) -> OSStatus;
        fn AudioConverterReset(in_audio_converter: AudioConverterRef) -> OSStatus;
        fn AudioConverterSetProperty(
            in_audio_converter: AudioConverterRef,
            in_property_id: u32,
            in_property_data_size: u32,
            in_property_data: *const c_void,
        ) -> OSStatus;
        fn AudioConverterGetPropertyInfo(
            in_audio_converter: AudioConverterRef,
            in_property_id: u32,
            out_size: *mut u32,
            out_writable: *mut u8,
        ) -> OSStatus;
        fn AudioConverterGetProperty(
            in_audio_converter: AudioConverterRef,
            in_property_id: u32,
            io_property_data_size: *mut u32,
            out_property_data: *mut c_void,
        ) -> OSStatus;
        fn AudioConverterFillComplexBuffer(
            in_audio_converter: AudioConverterRef,
            in_input_data_proc: AudioConverterComplexInputDataProc,
            in_input_data_proc_user_data: *mut c_void,
            io_output_data_packet_size: *mut u32,
            out_output_data: *mut AudioBufferList,
            out_packet_description: *mut AudioStreamPacketDescription,
        ) -> OSStatus;
    }

    struct VideoEncoderShared {
        codec: VideoCodec,
        packets: Vec<EncodedPacket>,
        /// Raw ISO BMFF `avcC` or `hvcC` configuration atom payload.
        codec_config: Option<Vec<u8>>,
        last_error: Option<OSStatus>,
    }

    unsafe extern "C" fn vt_output_callback(
        output_callback_ref_con: *mut c_void,
        _source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    ) {
        if output_callback_ref_con.is_null() {
            return;
        }
        let shared = &*(output_callback_ref_con as *const Mutex<VideoEncoderShared>);
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        if status != NO_ERR {
            if guard.last_error.is_none() {
                guard.last_error = Some(status);
            }
            return;
        }
        if (info_flags & K_VT_ENCODE_INFO_FRAME_DROPPED) != 0 || sample_buffer.is_null() {
            return;
        }

        // Extract `avcC` / `hvcC` decoder config atom once from CMFormatDescription.
        if guard.codec_config.is_none() {
            let fmt = CMSampleBufferGetFormatDescription(sample_buffer);
            if !fmt.is_null() {
                let atom_name: &[u8] = match guard.codec {
                    VideoCodec::H264 => b"avcC",
                    VideoCodec::Hevc => b"hvcC",
                };
                let atoms = CMFormatDescriptionGetExtension(
                    fmt,
                    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
                );
                if !atoms.is_null() {
                    let key = CFStringCreateWithBytes(
                        std::ptr::null(),
                        atom_name.as_ptr(),
                        atom_name.len() as isize,
                        K_CF_STRING_ENCODING_UTF8,
                        0,
                    );
                    if !key.is_null() {
                        let val = CFDictionaryGetValue(atoms, key);
                        CFRelease(key);
                        if !val.is_null() {
                            let len = CFDataGetLength(val);
                            let ptr = CFDataGetBytePtr(val);
                            if len > 0 && !ptr.is_null() {
                                let slice = std::slice::from_raw_parts(ptr, len as usize);
                                guard.codec_config = Some(slice.to_vec());
                            }
                        }
                    }
                }
                // Fallback for H.264 if sample description extension atom wasn't attached.
                if guard.codec_config.is_none() && guard.codec == VideoCodec::H264 {
                    let mut count = 0usize;
                    let mut nal_len = 0i32;
                    if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut count,
                        &mut nal_len,
                    ) == NO_ERR
                        && count >= 2
                    {
                        let mut sps_list = Vec::new();
                        let mut pps_list = Vec::new();
                        for idx in 0..count {
                            let mut p: *const u8 = std::ptr::null();
                            let mut sz = 0usize;
                            if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                                fmt,
                                idx,
                                &mut p,
                                &mut sz,
                                std::ptr::null_mut(),
                                std::ptr::null_mut(),
                            ) == NO_ERR
                                && !p.is_null()
                                && sz > 0
                            {
                                let bytes = std::slice::from_raw_parts(p, sz).to_vec();
                                let nal_type = bytes[0] & 0x1F;
                                if nal_type == 7 {
                                    sps_list.push(bytes);
                                } else if nal_type == 8 {
                                    pps_list.push(bytes);
                                }
                            }
                        }
                        if let Some(avcc) = build_avcc_from_sps_pps(&sps_list, &pps_list) {
                            guard.codec_config = Some(avcc);
                        }
                    }
                }
            }
        }

        // Determine sync/keyframe flag from attachments (absent `NotSync` => sync/keyframe).
        let mut is_keyframe = true;
        let att_arr = CMSampleBufferGetSampleAttachmentsArray(sample_buffer, 0);
        if !att_arr.is_null() && CFArrayGetCount(att_arr) > 0 {
            let dict = CFArrayGetValueAtIndex(att_arr, 0);
            if !dict.is_null() {
                let not_sync = CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
                if !not_sync.is_null() && not_sync == kCFBooleanTrue {
                    is_keyframe = false;
                }
            }
        }

        let block = CMSampleBufferGetDataBuffer(sample_buffer);
        if block.is_null() {
            return;
        }
        let total_len = CMBlockBufferGetDataLength(block);
        if total_len == 0 {
            return;
        }
        let mut data = vec![0u8; total_len];
        let copy_status =
            CMBlockBufferCopyDataBytes(block, 0, total_len, data.as_mut_ptr() as *mut c_void);
        if copy_status != NO_ERR {
            if guard.last_error.is_none() {
                guard.last_error = Some(copy_status);
            }
            return;
        }

        let pts_100ns =
            cm_time_to_100ns(CMSampleBufferGetPresentationTimeStamp(sample_buffer)).unwrap_or(0);
        let dur_100ns = cm_time_to_100ns(CMSampleBufferGetDuration(sample_buffer)).unwrap_or(0);
        guard.packets.push(EncodedPacket {
            data,
            pts_100ns,
            dur_100ns,
            is_keyframe,
            framing: PacketFraming::LengthPrefixed,
        });
    }

    pub(crate) struct AppleVideoEncoder {
        session: VTCompressionSessionRef,
        shared_ptr: *mut Mutex<VideoEncoderShared>,
        width: u32,
        height: u32,
        input_fmt: VideoInputFormat,
        force_next_keyframe: bool,
    }

    // `VTCompressionSessionRef` is thread-safe for serialized calls protected by the writer Mutex.
    unsafe impl Send for AppleVideoEncoder {}

    impl Drop for AppleVideoEncoder {
        fn drop(&mut self) {
            unsafe {
                if !self.session.is_null() {
                    // `VTCompressionSessionInvalidate` synchronizes and guarantees no further
                    // callbacks will ever run on `shared_ptr` after it returns.
                    VTCompressionSessionInvalidate(self.session);
                    CFRelease(self.session as CFTypeRef);
                    self.session = std::ptr::null_mut();
                }
                if !self.shared_ptr.is_null() {
                    drop(Box::from_raw(self.shared_ptr));
                    self.shared_ptr = std::ptr::null_mut();
                }
            }
        }
    }

    impl AppleVideoEncoder {
        pub(crate) fn new(
            codec: VideoCodec,
            input_fmt: VideoInputFormat,
            width: u32,
            height: u32,
            fps_num: u32,
            fps_den: u32,
            avg_bitrate: Option<u32>,
        ) -> Result<Self, HRESULT> {
            if width == 0 || height == 0 || width > 16384 || height > 16384 {
                return Err(E_INVALIDARG);
            }
            let codec_fourcc = match codec {
                VideoCodec::H264 => K_CM_VIDEO_CODEC_H264,
                VideoCodec::Hevc => K_CM_VIDEO_CODEC_HEVC,
            };
            let shared_ptr = Box::into_raw(Box::new(Mutex::new(VideoEncoderShared {
                codec,
                packets: Vec::new(),
                codec_config: None,
                last_error: None,
            })));
            let mut session: VTCompressionSessionRef = std::ptr::null_mut();
            let status = unsafe {
                VTCompressionSessionCreate(
                    std::ptr::null(),
                    width as i32,
                    height as i32,
                    codec_fourcc,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    Some(vt_output_callback),
                    shared_ptr as *mut c_void,
                    &mut session,
                )
            };
            if status != NO_ERR || session.is_null() {
                unsafe {
                    drop(Box::from_raw(shared_ptr));
                }
                log::warn!(
                    "mfreadwrite: VTCompressionSessionCreate({codec:?} {width}x{height}) failed OSStatus={status}"
                );
                return Err(MF_E_TOPO_CODEC_NOT_FOUND);
            }

            unsafe {
                // Disable B-frame reordering so decode timestamps equal presentation timestamps.
                let _ = VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_AllowFrameReordering,
                    kCFBooleanFalse,
                );
                let _ = VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_RealTime,
                    kCFBooleanFalse,
                );
                if let Some(bps) = avg_bitrate.filter(|&b| b > 0) {
                    let v = bps.min(i32::MAX as u32) as i32;
                    let num = CFNumberCreate(
                        std::ptr::null(),
                        K_CF_NUMBER_SINT32_TYPE,
                        (&v as *const i32) as *const c_void,
                    );
                    if !num.is_null() {
                        let _ = VTSessionSetProperty(
                            session,
                            kVTCompressionPropertyKey_AverageBitRate,
                            num,
                        );
                        CFRelease(num);
                    }
                }
                if fps_num > 0 && fps_den > 0 {
                    let fps = ((fps_num as f64 / fps_den as f64).round() as i32).clamp(1, 240);
                    let num = CFNumberCreate(
                        std::ptr::null(),
                        K_CF_NUMBER_SINT32_TYPE,
                        (&fps as *const i32) as *const c_void,
                    );
                    if !num.is_null() {
                        let _ = VTSessionSetProperty(
                            session,
                            kVTCompressionPropertyKey_ExpectedFrameRate,
                            num,
                        );
                        CFRelease(num);
                    }
                }
                let prep = VTCompressionSessionPrepareToEncodeFrames(session);
                if prep != NO_ERR {
                    VTCompressionSessionInvalidate(session);
                    CFRelease(session as CFTypeRef);
                    drop(Box::from_raw(shared_ptr));
                    log::warn!(
                        "mfreadwrite: VTCompressionSessionPrepareToEncodeFrames failed OSStatus={prep}"
                    );
                    return Err(MF_E_TOPO_CODEC_NOT_FOUND);
                }
            }

            Ok(Self {
                session,
                shared_ptr,
                width,
                height,
                input_fmt,
                force_next_keyframe: false,
            })
        }

        pub(crate) fn encode_frame(
            &mut self,
            src: &[u8],
            src_stride_opt: Option<i32>,
            pts_100ns: i64,
            dur_100ns: i64,
        ) -> Result<Vec<EncodedPacket>, HRESULT> {
            let w = self.width as usize;
            let h = self.height as usize;
            let cv_fmt = match self.input_fmt {
                VideoInputFormat::Bgra32 => K_CV_PIXEL_FORMAT_32BGRA,
                VideoInputFormat::Nv12 => K_CV_PIXEL_FORMAT_420V,
                VideoInputFormat::I420 => K_CV_PIXEL_FORMAT_Y420,
                VideoInputFormat::Yuy2 => K_CV_PIXEL_FORMAT_YUVS,
            };

            let mut pb: CVPixelBufferRef = std::ptr::null_mut();
            let cr = unsafe {
                CVPixelBufferCreate(
                    std::ptr::null(),
                    w,
                    h,
                    cv_fmt,
                    std::ptr::null(),
                    &mut pb,
                )
            };
            if cr != NO_ERR || pb.is_null() {
                return Err(E_FAIL);
            }

            let lock_st = unsafe { CVPixelBufferLockBaseAddress(pb, 0) };
            if lock_st != NO_ERR {
                unsafe { CVPixelBufferRelease(pb) };
                return Err(E_FAIL);
            }

            let copy_res = unsafe { self.copy_into_pixel_buffer(pb, src, src_stride_opt) };
            unsafe {
                let _ = CVPixelBufferUnlockBaseAddress(pb, 0);
            }
            if let Err(hr) = copy_res {
                unsafe { CVPixelBufferRelease(pb) };
                return Err(hr);
            }

            let pts = cm_time_from_100ns(pts_100ns);
            let dur = if dur_100ns > 0 {
                cm_time_from_100ns(dur_100ns)
            } else {
                CM_TIME_INVALID
            };
            let frame_props: CFDictionaryRef = if self.force_next_keyframe {
                unsafe {
                    let keys = [kVTEncodeFrameOptionKey_ForceKeyFrame as *const c_void];
                    let vals = [kCFBooleanTrue];
                    CFDictionaryCreate(
                        std::ptr::null(),
                        keys.as_ptr(),
                        vals.as_ptr(),
                        1,
                        std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                        std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
                    )
                }
            } else {
                std::ptr::null()
            };
            let mut flags_out = 0u32;
            let enc_st = unsafe {
                VTCompressionSessionEncodeFrame(
                    self.session,
                    pb,
                    pts,
                    dur,
                    frame_props,
                    std::ptr::null_mut(),
                    &mut flags_out,
                )
            };
            unsafe {
                if !frame_props.is_null() {
                    CFRelease(frame_props);
                }
                CVPixelBufferRelease(pb);
            }
            if enc_st != NO_ERR {
                return Err(E_FAIL);
            }
            self.force_next_keyframe = false;
            self.drain_packets()
        }

        unsafe fn copy_into_pixel_buffer(
            &self,
            pb: CVPixelBufferRef,
            src: &[u8],
            src_stride_opt: Option<i32>,
        ) -> Result<(), HRESULT> {
            let w = self.width as usize;
            let h = self.height as usize;
            match self.input_fmt {
                VideoInputFormat::Bgra32 | VideoInputFormat::Yuy2 => {
                    let bpp = if self.input_fmt == VideoInputFormat::Bgra32 { 4 } else { 2 };
                    let row_bytes = w.checked_mul(bpp).ok_or(E_INVALIDARG)?;
                    let signed_stride = src_stride_opt.unwrap_or(row_bytes as i32);
                    let bottom_up = signed_stride < 0;
                    let src_stride = signed_stride.unsigned_abs() as usize;
                    if src_stride < row_bytes {
                        return Err(E_INVALIDARG);
                    }
                    let min_len = src_stride
                        .checked_mul(h.saturating_sub(1))
                        .and_then(|v| v.checked_add(row_bytes))
                        .ok_or(E_INVALIDARG)?;
                    if src.len() < min_len {
                        return Err(E_INVALIDARG);
                    }
                    let dst_base = CVPixelBufferGetBaseAddress(pb);
                    let dst_stride = CVPixelBufferGetBytesPerRow(pb);
                    if dst_base.is_null() || dst_stride < row_bytes {
                        return Err(E_FAIL);
                    }
                    for y in 0..h {
                        let src_y = if bottom_up { h - 1 - y } else { y };
                        let src_off = src_y * src_stride;
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(src_off),
                            dst_base.add(y * dst_stride),
                            row_bytes,
                        );
                    }
                    Ok(())
                }
                VideoInputFormat::Nv12 => {
                    let y_stride = src_stride_opt
                        .map(|s| s.unsigned_abs() as usize)
                        .unwrap_or(w);
                    if y_stride < w {
                        return Err(E_INVALIDARG);
                    }
                    let uv_h = (h + 1) / 2;
                    let uv_row_bytes = ((w + 1) & !1).min(y_stride);
                    let y_plane_bytes = y_stride.checked_mul(h).ok_or(E_INVALIDARG)?;
                    let uv_plane_bytes = y_stride
                        .checked_mul(uv_h.saturating_sub(1))
                        .and_then(|v| v.checked_add(uv_row_bytes))
                        .ok_or(E_INVALIDARG)?;
                    if src.len() < y_plane_bytes.saturating_add(uv_plane_bytes) {
                        return Err(E_INVALIDARG);
                    }
                    let dst_y = CVPixelBufferGetBaseAddressOfPlane(pb, 0) as *mut u8;
                    let dst_y_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
                    let dst_uv = CVPixelBufferGetBaseAddressOfPlane(pb, 1) as *mut u8;
                    let dst_uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
                    if dst_y.is_null() || dst_uv.is_null() || dst_y_stride < w || dst_uv_stride < w
                    {
                        return Err(E_FAIL);
                    }
                    for y in 0..h {
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(y * y_stride),
                            dst_y.add(y * dst_y_stride),
                            w,
                        );
                    }
                    let copy_uv = uv_row_bytes.min(dst_uv_stride);
                    for y in 0..uv_h {
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(y_plane_bytes + y * y_stride),
                            dst_uv.add(y * dst_uv_stride),
                            copy_uv,
                        );
                    }
                    Ok(())
                }
                VideoInputFormat::I420 => {
                    let y_stride = src_stride_opt
                        .map(|s| s.unsigned_abs() as usize)
                        .unwrap_or(w);
                    let uv_w = (w + 1) / 2;
                    let uv_h = (h + 1) / 2;
                    let uv_stride = (y_stride + 1) / 2;
                    if y_stride < w || uv_stride < uv_w {
                        return Err(E_INVALIDARG);
                    }
                    let y_bytes = y_stride.checked_mul(h).ok_or(E_INVALIDARG)?;
                    let u_bytes = uv_stride.checked_mul(uv_h).ok_or(E_INVALIDARG)?;
                    let total = y_bytes
                        .checked_add(u_bytes)
                        .and_then(|v| v.checked_add(u_bytes))
                        .ok_or(E_INVALIDARG)?;
                    if src.len() < total {
                        return Err(E_INVALIDARG);
                    }
                    let dst_y = CVPixelBufferGetBaseAddressOfPlane(pb, 0) as *mut u8;
                    let dst_ys = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
                    let dst_u = CVPixelBufferGetBaseAddressOfPlane(pb, 1) as *mut u8;
                    let dst_us = CVPixelBufferGetBytesPerRowOfPlane(pb, 1);
                    let dst_v = CVPixelBufferGetBaseAddressOfPlane(pb, 2) as *mut u8;
                    let dst_vs = CVPixelBufferGetBytesPerRowOfPlane(pb, 2);
                    if dst_y.is_null()
                        || dst_u.is_null()
                        || dst_v.is_null()
                        || dst_ys < w
                        || dst_us < uv_w
                        || dst_vs < uv_w
                    {
                        return Err(E_FAIL);
                    }
                    for y in 0..h {
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(y * y_stride),
                            dst_y.add(y * dst_ys),
                            w,
                        );
                    }
                    for y in 0..uv_h {
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(y_bytes + y * uv_stride),
                            dst_u.add(y * dst_us),
                            uv_w,
                        );
                        std::ptr::copy_nonoverlapping(
                            src.as_ptr().add(y_bytes + u_bytes + y * uv_stride),
                            dst_v.add(y * dst_vs),
                            uv_w,
                        );
                    }
                    Ok(())
                }
            }
        }

        pub(crate) fn flush(&mut self) -> Result<Vec<EncodedPacket>, HRESULT> {
            let st = unsafe { VTCompressionSessionCompleteFrames(self.session, CM_TIME_INVALID) };
            if st != NO_ERR {
                return Err(E_FAIL);
            }
            self.drain_packets()
        }

        /// Synchronize and discard all pending unemitted frames for `IMFSinkWriter::Flush`,
        /// forcing the next encoded frame to be an independently decodable keyframe (IDR).
        pub(crate) fn discard_pending(&mut self) -> Result<(), HRESULT> {
            let st = unsafe { VTCompressionSessionCompleteFrames(self.session, CM_TIME_INVALID) };
            let shared = unsafe { &*self.shared_ptr };
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.packets.clear();
            guard.last_error = None;
            self.force_next_keyframe = true;
            if st != NO_ERR {
                return Err(E_FAIL);
            }
            Ok(())
        }

        fn drain_packets(&self) -> Result<Vec<EncodedPacket>, HRESULT> {
            let shared = unsafe { &*self.shared_ptr };
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(err) = guard.last_error.take() {
                log::warn!("mfreadwrite: VideoToolbox encode callback error OSStatus={err}");
                return Err(E_FAIL);
            }
            Ok(std::mem::take(&mut guard.packets))
        }

        pub(crate) fn codec_config(&self) -> Option<Vec<u8>> {
            let shared = unsafe { &*self.shared_ptr };
            shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .codec_config
                .clone()
        }
    }

    // ------------------------------------------------------------------------
    // Apple AudioToolbox PCM/Float -> AAC-LC encoder
    // ------------------------------------------------------------------------

    struct AudioFeedCtx<'a> {
        pcm_queue: &'a mut Vec<u8>,
        active_input_buf: &'a mut Vec<u8>,
        consumed_bytes: usize,
        frame_bytes: usize,
        channels: u32,
        eof: bool,
    }

    unsafe extern "C" fn audio_input_proc(
        _in_converter: AudioConverterRef,
        io_number_data_packets: *mut u32,
        io_data: *mut AudioBufferList,
        _out_packet_desc: *mut *mut AudioStreamPacketDescription,
        in_user_data: *mut c_void,
    ) -> OSStatus {
        let ctx = &mut *(in_user_data as *mut AudioFeedCtx<'_>);
        let avail_frames = if ctx.frame_bytes > 0 {
            ctx.pcm_queue.len() / ctx.frame_bytes
        } else {
            0
        };
        let max_frames = if ctx.frame_bytes > 0 {
            (u32::MAX as usize) / ctx.frame_bytes
        } else {
            0
        };
        let requested = (*io_number_data_packets) as usize;
        let provide = avail_frames.min(requested).min(max_frames);
        if provide == 0 {
            *io_number_data_packets = 0;
            (*io_data).number_buffers = 1;
            (*io_data).buffers[0].number_channels = ctx.channels;
            (*io_data).buffers[0].data_byte_size = 0;
            (*io_data).buffers[0].data = std::ptr::null_mut();
            return if requested == 0 || ctx.eof {
                NO_ERR
            } else {
                K_AUDIO_NO_MORE_DATA
            };
        }
        // Per Apple's AudioConverterComplexInputDataProc contract, `active_input_buf` remained
        // alive and immutable since the previous invocation and may now be safely replaced.
        let provide_bytes = provide * ctx.frame_bytes;
        ctx.active_input_buf.clear();
        ctx.active_input_buf
            .extend_from_slice(&ctx.pcm_queue[..provide_bytes]);
        ctx.pcm_queue.drain(..provide_bytes);
        ctx.consumed_bytes += provide_bytes;
        *io_number_data_packets = provide as u32;
        (*io_data).number_buffers = 1;
        (*io_data).buffers[0].number_channels = ctx.channels;
        (*io_data).buffers[0].data_byte_size = provide_bytes as u32;
        (*io_data).buffers[0].data = ctx.active_input_buf.as_mut_ptr() as *mut c_void;
        NO_ERR
    }

    pub(crate) struct AppleAudioEncoder {
        converter: AudioConverterRef,
        sample_rate: u32,
        channels: u16,
        frame_bytes: usize,
        max_out_packet_bytes: usize,
        leading_prime_frames: u32,
        pcm_queue: Vec<u8>,
        /// Dedicated storage for the buffer most recently supplied to `audio_input_proc`;
        /// kept alive and unchanged until the next callback invocation, converter reset, or drop.
        active_input_buf: Vec<u8>,
        segment_pts_100ns: Option<i64>,
        bytes_fed_in_segment: u64,
        samples_emitted: u64,
        input_bytes_total: u64,
        segment_start_input_bytes: u64,
        processed_bytes_total: u64,
        first_valid_pts_100ns: Option<i64>,
        last_valid_end_100ns: Option<i64>,
        has_emitted_packets: bool,
        audio_specific_config: Vec<u8>,
    }

    unsafe impl Send for AppleAudioEncoder {}

    impl Drop for AppleAudioEncoder {
        fn drop(&mut self) {
            if !self.converter.is_null() {
                unsafe {
                    let _ = AudioConverterDispose(self.converter);
                }
                self.converter = std::ptr::null_mut();
            }
        }
    }

    /// Extract raw AudioSpecificConfig bytes from an Apple `kAudioConverterCompressionMagicCookie`
    /// (`esds` payload) when present, falling back to [`build_aac_lc_audio_specific_config`].
    fn extract_asc_from_magic_cookie(cookie: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
        // Apple's AAC magic cookie is an ISO 14496-1 ES_Descriptor (tag 0x03) containing a
        // DecoderConfigDescriptor (tag 0x04) containing DecoderSpecificInfo (tag 0x05).
        fn read_desc_len(data: &[u8], pos: &mut usize) -> Option<usize> {
            let mut len = 0usize;
            for _ in 0..4 {
                let b = *data.get(*pos)?;
                *pos += 1;
                len = (len << 7) | ((b & 0x7F) as usize);
                if (b & 0x80) == 0 {
                    return Some(len);
                }
            }
            Some(len)
        }

        let mut i = 0usize;
        while i < cookie.len() {
            let tag = cookie[i];
            i += 1;
            let Some(len) = read_desc_len(cookie, &mut i) else {
                break;
            };
            if i + len > cookie.len() {
                break;
            }
            match tag {
                0x03 => {
                    // ES_Descriptor: skip ES_ID (2B) + flags (1B) and optional fields.
                    if len < 3 {
                        break;
                    }
                    let flags = cookie[i + 2];
                    let mut sub = i + 3;
                    if (flags & 0x80) != 0 {
                        sub += 2;
                    }
                    if (flags & 0x40) != 0 {
                        let url_len = *cookie.get(sub).unwrap_or(&0) as usize;
                        sub += 1 + url_len;
                    }
                    if (flags & 0x20) != 0 {
                        sub += 2;
                    }
                    i = sub;
                    continue;
                }
                0x04 => {
                    // DecoderConfigDescriptor: 13 fixed header bytes before child descriptors.
                    if len < 13 {
                        break;
                    }
                    i += 13;
                    continue;
                }
                0x05 => {
                    if len >= 2 {
                        return cookie[i..i + len].to_vec();
                    }
                    break;
                }
                _ => {
                    i += len;
                }
            }
        }
        build_aac_lc_audio_specific_config(sample_rate, channels)
    }

    impl AppleAudioEncoder {
        pub(crate) fn new(
            sample_rate: u32,
            channels: u16,
            bits_per_sample: u16,
            is_float: bool,
            avg_bitrate: Option<u32>,
        ) -> Result<Self, HRESULT> {
            if !(8_000..=192_000).contains(&sample_rate) || !(1..=8).contains(&channels) {
                return Err(E_INVALIDARG);
            }
            let valid_bits = if is_float {
                bits_per_sample == 32
            } else {
                matches!(bits_per_sample, 16 | 24 | 32)
            };
            if !valid_bits {
                return Err(E_INVALIDARG);
            }
            let bytes_per_sample = (bits_per_sample / 8) as u32;
            let frame_bytes = bytes_per_sample * (channels as u32);
            let src_flags = K_AUDIO_FORMAT_FLAG_IS_PACKED
                | if is_float {
                    K_AUDIO_FORMAT_FLAG_IS_FLOAT
                } else {
                    K_AUDIO_FORMAT_FLAG_IS_SIGNED_INT
                };

            let src_desc = AudioStreamBasicDescription {
                sample_rate: sample_rate as f64,
                format_id: K_AUDIO_FORMAT_LINEAR_PCM,
                format_flags: src_flags,
                bytes_per_packet: frame_bytes,
                frames_per_packet: 1,
                bytes_per_frame: frame_bytes,
                channels_per_frame: channels as u32,
                bits_per_channel: bits_per_sample as u32,
                reserved: 0,
            };
            let dst_desc = AudioStreamBasicDescription {
                sample_rate: sample_rate as f64,
                format_id: K_AUDIO_FORMAT_MPEG4_AAC,
                format_flags: 0,
                bytes_per_packet: 0,
                frames_per_packet: 1024,
                bytes_per_frame: 0,
                channels_per_frame: channels as u32,
                bits_per_channel: 0,
                reserved: 0,
            };

            let mut converter: AudioConverterRef = std::ptr::null_mut();
            let st = unsafe { AudioConverterNew(&src_desc, &dst_desc, &mut converter) };
            if st != NO_ERR || converter.is_null() {
                log::warn!(
                    "mfreadwrite: AudioConverterNew(PCM->AAC {sample_rate}Hz {channels}ch) failed OSStatus={st}"
                );
                return Err(MF_E_TOPO_CODEC_NOT_FOUND);
            }

            if let Some(bps) = avg_bitrate.filter(|&b| b > 0) {
                unsafe {
                    let _ = AudioConverterSetProperty(
                        converter,
                        K_AUDIO_CONVERTER_ENCODE_BIT_RATE,
                        std::mem::size_of::<u32>() as u32,
                        (&bps as *const u32) as *const c_void,
                    );
                }
            }

            // Query AudioToolbox compression magic cookie for exact AAC-LC AudioSpecificConfig.
            let mut cookie_size = 0u32;
            let mut writable = 0u8;
            let mut asc = build_aac_lc_audio_specific_config(sample_rate, channels);
            unsafe {
                if AudioConverterGetPropertyInfo(
                    converter,
                    K_AUDIO_CONVERTER_COMPRESSION_MAGIC_COOKIE,
                    &mut cookie_size,
                    &mut writable,
                ) == NO_ERR
                    && cookie_size > 0
                    && cookie_size <= 4096
                {
                    let mut cookie = vec![0u8; cookie_size as usize];
                    if AudioConverterGetProperty(
                        converter,
                        K_AUDIO_CONVERTER_COMPRESSION_MAGIC_COOKIE,
                        &mut cookie_size,
                        cookie.as_mut_ptr() as *mut c_void,
                    ) == NO_ERR
                    {
                        cookie.truncate(cookie_size as usize);
                        asc = extract_asc_from_magic_cookie(&cookie, sample_rate, channels);
                    }
                }
            }

            // Query maximum encoded packet size so our output buffer is always large enough.
            let mut max_pkt = 0u32;
            let mut max_pkt_sz = std::mem::size_of::<u32>() as u32;
            unsafe {
                let _ = AudioConverterGetProperty(
                    converter,
                    K_AUDIO_CONVERTER_MAX_OUTPUT_PACKET_SIZE,
                    &mut max_pkt_sz,
                    (&mut max_pkt as *mut u32) as *mut c_void,
                );
            }
            let max_out_packet_bytes = (max_pkt as usize).max(8192);

            // Query exact leading encoder priming delay (typically 2112 samples for Apple AAC-LC).
            let mut prime_info = AudioConverterPrimeInfo::default();
            let mut prime_sz = std::mem::size_of::<AudioConverterPrimeInfo>() as u32;
            let leading_prime_frames = unsafe {
                if AudioConverterGetProperty(
                    converter,
                    K_AUDIO_CONVERTER_PRIME_INFO,
                    &mut prime_sz,
                    (&mut prime_info as *mut AudioConverterPrimeInfo) as *mut c_void,
                ) == NO_ERR
                {
                    prime_info.leading_frames
                } else {
                    0
                }
            };

            Ok(Self {
                converter,
                sample_rate,
                channels,
                frame_bytes: frame_bytes as usize,
                max_out_packet_bytes,
                leading_prime_frames,
                pcm_queue: Vec::new(),
                active_input_buf: Vec::new(),
                segment_pts_100ns: None,
                bytes_fed_in_segment: 0,
                samples_emitted: 0,
                input_bytes_total: 0,
                segment_start_input_bytes: 0,
                processed_bytes_total: 0,
                first_valid_pts_100ns: None,
                last_valid_end_100ns: None,
                has_emitted_packets: false,
                audio_specific_config: asc,
            })
        }

        pub(crate) fn encode_pcm(
            &mut self,
            pcm: &[u8],
            pts_100ns: i64,
        ) -> Result<Vec<EncodedPacket>, HRESULT> {
            if pcm.is_empty() {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            match self.segment_pts_100ns {
                None => {
                    self.segment_pts_100ns = Some(pts_100ns);
                    self.segment_start_input_bytes = self.input_bytes_total;
                    self.bytes_fed_in_segment = 0;
                    self.samples_emitted = 0;
                }
                Some(seg_pts) => {
                    let frames_fed = self.bytes_fed_in_segment / (self.frame_bytes as u64);
                    let expected_pts = seg_pts.saturating_add(
                        ((frames_fed as i128 * 10_000_000i128) / (self.sample_rate as i128)) as i64,
                    );
                    // Detect forward timestamp discontinuities (> 1ms) so pauses in audio input
                    // flush the pre-gap segment cleanly and preserve A/V sync in the container.
                    let gap_100ns = pts_100ns.saturating_sub(expected_pts);
                    if gap_100ns > 10_000 {
                        out = self.encode_available_chunks(true)?;
                        let reset_st = unsafe { AudioConverterReset(self.converter) };
                        if reset_st != NO_ERR {
                            return Err(E_FAIL);
                        }
                        self.active_input_buf.clear();
                        self.segment_pts_100ns = Some(pts_100ns);
                        self.segment_start_input_bytes = self.input_bytes_total;
                        self.bytes_fed_in_segment = 0;
                        self.samples_emitted = 0;
                    }
                }
            }
            self.pcm_queue.extend_from_slice(pcm);
            self.bytes_fed_in_segment = self.bytes_fed_in_segment.saturating_add(pcm.len() as u64);
            self.input_bytes_total = self.input_bytes_total.saturating_add(pcm.len() as u64);
            if let Some(seg_pts) = self.segment_pts_100ns {
                let frames_fed = self.bytes_fed_in_segment / (self.frame_bytes as u64);
                let seg_end_100ns = seg_pts.saturating_add(
                    ((frames_fed as i128 * 10_000_000i128) / (self.sample_rate as i128)) as i64,
                );
                if self.first_valid_pts_100ns.is_none() {
                    self.first_valid_pts_100ns = Some(seg_pts);
                }
                self.last_valid_end_100ns = Some(
                    self.last_valid_end_100ns
                        .map_or(seg_end_100ns, |prev| prev.max(seg_end_100ns)),
                );
            }
            let mut more = self.encode_available_chunks(false)?;
            out.append(&mut more);
            if !out.is_empty() {
                self.has_emitted_packets = true;
            }
            Ok(out)
        }

        pub(crate) fn flush(&mut self, final_eof: bool) -> Result<Vec<EncodedPacket>, HRESULT> {
            // Do not call AudioConverterFillComplexBuffer(eof=true) when no PCM has been fed
            // since construction or Flush/discard, otherwise AudioToolbox emits silent priming frames.
            if self.segment_pts_100ns.is_none() {
                return Ok(Vec::new());
            }
            let pkts = self.encode_available_chunks(final_eof)?;
            if !pkts.is_empty() {
                self.has_emitted_packets = true;
            }
            Ok(pkts)
        }

        /// Discard all queued unencoded PCM frames and reset converter state for `IMFSinkWriter::Flush`.
        pub(crate) fn discard_pending(&mut self) -> Result<(), HRESULT> {
            self.pcm_queue.clear();
            self.segment_pts_100ns = None;
            self.bytes_fed_in_segment = 0;
            self.samples_emitted = 0;
            self.segment_start_input_bytes = self.input_bytes_total;
            self.processed_bytes_total = self.input_bytes_total;
            if !self.has_emitted_packets {
                self.first_valid_pts_100ns = None;
                self.last_valid_end_100ns = None;
            }
            let st = unsafe { AudioConverterReset(self.converter) };
            if st != NO_ERR {
                return Err(E_FAIL);
            }
            self.active_input_buf.clear();
            Ok(())
        }

        /// Monotonic byte count of all PCM input accepted by this encoder.
        pub(crate) fn input_seq(&self) -> u64 {
            self.input_bytes_total
        }

        /// Monotonic byte watermark of PCM input whose audio has actually been encoded into
        /// emitted AAC packets (past encoder priming delay or drained at EOF).
        pub(crate) fn processed_seq(&self) -> u64 {
            self.processed_bytes_total
        }

        /// Returns `(leading_prime_frames, valid_presentation_ticks)` in `sample_rate` units so
        /// the MP4 muxer can encode explicit priming/trailing trim in `edts`/`elst`.
        pub(crate) fn trim_info(&self) -> (u32, Option<u64>) {
            let valid_ticks = match (self.first_valid_pts_100ns, self.last_valid_end_100ns) {
                (Some(start), Some(end)) if end > start => {
                    let span_100ns = (end as i128 - start as i128) as u128;
                    let ticks =
                        ((span_100ns * (self.sample_rate as u128) + 5_000_000) / 10_000_000) as u64;
                    Some(ticks)
                }
                _ => None,
            };
            (self.leading_prime_frames, valid_ticks)
        }

        fn encode_available_chunks(&mut self, eof: bool) -> Result<Vec<EncodedPacket>, HRESULT> {
            let chunk_bytes = 1024usize * self.frame_bytes;
            let mut out_packets = Vec::new();
            let mut out_buf = vec![0u8; self.max_out_packet_bytes];
            let mut eof_empty_spins = 0u32;

            while eof || self.pcm_queue.len() >= chunk_bytes {
                let mut ctx = AudioFeedCtx {
                    pcm_queue: &mut self.pcm_queue,
                    active_input_buf: &mut self.active_input_buf,
                    consumed_bytes: 0,
                    frame_bytes: self.frame_bytes,
                    channels: self.channels as u32,
                    eof,
                };
                let mut num_packets = 1u32;
                let mut pkt_desc = AudioStreamPacketDescription::default();
                let mut out_list = AudioBufferList {
                    number_buffers: 1,
                    buffers: [AudioBuffer {
                        number_channels: self.channels as u32,
                        data_byte_size: out_buf.len() as u32,
                        data: out_buf.as_mut_ptr() as *mut c_void,
                    }],
                };
                let st = unsafe {
                    AudioConverterFillComplexBuffer(
                        self.converter,
                        audio_input_proc,
                        (&mut ctx as *mut AudioFeedCtx<'_>) as *mut c_void,
                        &mut num_packets,
                        &mut out_list,
                        &mut pkt_desc,
                    )
                };
                let consumed = ctx.consumed_bytes;
                if st != NO_ERR && st != K_AUDIO_NO_MORE_DATA {
                    return Err(E_FAIL);
                }
                if num_packets > 0 && pkt_desc.data_byte_size > 0 {
                    let start = pkt_desc.start_offset.max(0) as usize;
                    let len = pkt_desc.data_byte_size as usize;
                    if start + len <= out_buf.len() {
                        let base_pts = self.segment_pts_100ns.unwrap_or(0);
                        let pts = base_pts
                            + ((self.samples_emitted as i128 * 10_000_000i128)
                                / (self.sample_rate as i128)) as i64;
                        let dur = ((1024i128 * 10_000_000i128) / (self.sample_rate as i128)) as i64;
                        self.samples_emitted += 1024;
                        out_packets.push(EncodedPacket {
                            data: out_buf[start..start + len].to_vec(),
                            pts_100ns: pts,
                            dur_100ns: dur,
                            is_keyframe: true,
                            framing: PacketFraming::Passthrough,
                        });
                    }
                }
                if st == K_AUDIO_NO_MORE_DATA {
                    break;
                }
                if num_packets == 0 {
                    if !eof || consumed == 0 {
                        break;
                    }
                    eof_empty_spins += 1;
                    if eof_empty_spins > 64 {
                        break;
                    }
                }
            }
            if eof {
                // Any leftover sub-frame partial trailing bytes cannot form a PCM frame.
                self.pcm_queue.clear();
                self.processed_bytes_total = self.input_bytes_total;
            } else {
                let bytes_fed_to_converter = self
                    .bytes_fed_in_segment
                    .saturating_sub(self.pcm_queue.len() as u64);
                let emitted_payload_frames = self
                    .samples_emitted
                    .saturating_sub(self.leading_prime_frames as u64);
                let emitted_payload_bytes =
                    emitted_payload_frames.saturating_mul(self.frame_bytes as u64);
                let seg_processed = emitted_payload_bytes.min(bytes_fed_to_converter);
                let new_processed = self
                    .segment_start_input_bytes
                    .saturating_add(seg_processed);
                self.processed_bytes_total = self.processed_bytes_total.max(new_processed);
            }
            Ok(out_packets)
        }

        pub(crate) fn audio_specific_config(&self) -> &[u8] {
            &self.audio_specific_config
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn audio_input_proc_preserves_active_buffer_until_next_invocation() {
            let mut enc = AppleAudioEncoder::new(48_000, 2, 16, false, Some(128_000))
                .expect("AudioConverter AAC encoder");
            let frame_bytes = enc.frame_bytes;
            assert_eq!(frame_bytes, 4);

            // Feed enough PCM to trigger AudioConverterFillComplexBuffer and populate `active_input_buf`.
            let chunk1: Vec<u8> = (0..(4096 * frame_bytes))
                .map(|i| ((i.wrapping_mul(13)) & 0xFF) as u8)
                .collect();
            let _ = enc.encode_pcm(&chunk1, 0).expect("encode first PCM chunk");
            assert!(
                !enc.active_input_buf.is_empty(),
                "audio_input_proc should have populated active_input_buf"
            );

            let prev_ptr = enc.active_input_buf.as_ptr();
            let prev_bytes = enc.active_input_buf.clone();

            // Appending more PCM (< 1024 frames so FillComplexBuffer is not invoked) must leave
            // `active_input_buf`'s backing allocation and bytes completely untouched.
            let small_chunk = vec![0xA5u8; 256 * frame_bytes];
            let pts_after = ((4096i128 * 10_000_000i128) / 48_000i128) as i64;
            let _ = enc
                .encode_pcm(&small_chunk, pts_after)
                .expect("append sub-chunk PCM");
            assert_eq!(enc.active_input_buf.as_ptr(), prev_ptr);
            assert_eq!(enc.active_input_buf, prev_bytes);

            // Returning K_AUDIO_NO_MORE_DATA on empty queue must also keep the previous buffer intact.
            let mut empty_queue = Vec::new();
            let mut ctx_empty = AudioFeedCtx {
                pcm_queue: &mut empty_queue,
                active_input_buf: &mut enc.active_input_buf,
                consumed_bytes: 0,
                frame_bytes,
                channels: 2,
                eof: false,
            };
            let mut req_pkts = 1024u32;
            let mut io_list = AudioBufferList {
                number_buffers: 1,
                buffers: [AudioBuffer {
                    number_channels: 2,
                    data_byte_size: 0,
                    data: std::ptr::null_mut(),
                }],
            };
            let st_empty = unsafe {
                audio_input_proc(
                    std::ptr::null_mut(),
                    &mut req_pkts,
                    &mut io_list,
                    std::ptr::null_mut(),
                    (&mut ctx_empty as *mut AudioFeedCtx<'_>) as *mut c_void,
                )
            };
            assert_eq!(st_empty, K_AUDIO_NO_MORE_DATA);
            assert_eq!(req_pkts, 0);
            assert!(io_list.buffers[0].data.is_null());
            assert_eq!(enc.active_input_buf.as_ptr(), prev_ptr);
            assert_eq!(enc.active_input_buf, prev_bytes);

            // A subsequent callback invocation with queued PCM replaces `active_input_buf` and drains
            // only the provided bytes from `pcm_queue`.
            let mut queued = vec![0x3Cu8; 32 * frame_bytes];
            let mut ctx_next = AudioFeedCtx {
                pcm_queue: &mut queued,
                active_input_buf: &mut enc.active_input_buf,
                consumed_bytes: 0,
                frame_bytes,
                channels: 2,
                eof: false,
            };
            let mut req_next = 16u32;
            let st_next = unsafe {
                audio_input_proc(
                    std::ptr::null_mut(),
                    &mut req_next,
                    &mut io_list,
                    std::ptr::null_mut(),
                    (&mut ctx_next as *mut AudioFeedCtx<'_>) as *mut c_void,
                )
            };
            assert_eq!(st_next, NO_ERR);
            assert_eq!(req_next, 16);
            assert_eq!(io_list.buffers[0].data_byte_size, (16 * frame_bytes) as u32);
            assert_eq!(
                io_list.buffers[0].data,
                enc.active_input_buf.as_mut_ptr() as *mut c_void
            );
            assert_eq!(enc.active_input_buf, vec![0x3Cu8; 16 * frame_bytes]);
            assert_eq!(queued.len(), 16 * frame_bytes);

            // Reset clears `active_input_buf` only after `AudioConverterReset`.
            enc.discard_pending().expect("discard_pending reset");
            assert!(enc.active_input_buf.is_empty());
        }
    }
}
