//! Universal `KB2v` hardware-HEVC video container format & offline Apple `VideoToolbox` transcoder.
//!
//! Layout:
//! - `[0x00..0x2c]`: standard 44-byte [`Bk2FileHeader`] with `magic = *b"KB2v"`.
//!   Keeping the exact 44-byte prefix + `"KB2"` 3-byte magic ensures game engines that sniff
//!   `KB2*` headers or read `width`/`height`/`frames` directly before calling `bink2w64.dll`
//!   accept `KB2v` streams transparently.
//! - `[0x2c..0x44]`: 24-byte [`Kb2vMeta`] (`tag = *b"HEVC"`, `version = 1`, `vps_len`, `sps_len`,
//!   `pps_len`, `reserved = 0`).
//! - `[0x44..0x44 + align4(vps_len + sps_len + pps_len)]`: raw VPS, SPS, PPS NAL units (no start
//!   codes) padded with zeroes to a 4-byte boundary.
//! - `[tables_off..tables_off + (frames + 1) * 4]`: standard Bink 2 32-bit frame offset table
//!   (`(byte_offset & !3) | keyframe_bit`), compatible with `expand_frame_offsets`.
//! - `[data_off..]`: 4-byte-aligned HVCC access units (`[u32_be(nal_len)][nal_bytes]...`), directly
//!   decodable frame-by-frame via Apple `VideoToolbox` (`VTDecompressionSession`).

use crate::stream::{is_bink2_magic, Bink2StreamDecoder, Bk2FileHeader};

pub const KB2V_MAGIC: [u8; 4] = *b"KB2v";
pub const KB2V_HEVC_TAG: [u8; 4] = *b"HEVC";
pub const KB2V_VERSION: u32 = 1;
pub const KB2V_META_SIZE: usize = 24;

#[inline]
pub fn is_kb2v_magic(fourcc: u32) -> bool {
    fourcc.to_le_bytes() == KB2V_MAGIC
}

#[inline]
pub fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// 24-byte secondary header immediately following [`Bk2FileHeader`] at offset `0x2c`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kb2vMeta {
    pub tag: [u8; 4],  // b"HEVC"
    pub version: u32,  // 1
    pub vps_len: u32,
    pub sps_len: u32,
    pub pps_len: u32,
    pub reserved: u32,
}

const _: () = assert!(std::mem::size_of::<Kb2vMeta>() == KB2V_META_SIZE);

impl Kb2vMeta {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < KB2V_META_SIZE {
            return None;
        }
        let u = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let meta = Self {
            tag: bytes[0..4].try_into().unwrap(),
            version: u(4),
            vps_len: u(8),
            sps_len: u(12),
            pps_len: u(16),
            reserved: u(20),
        };
        if meta.tag != KB2V_HEVC_TAG || meta.version != KB2V_VERSION {
            return None;
        }
        if meta.vps_len == 0 || meta.sps_len == 0 || meta.pps_len == 0 {
            return None;
        }
        if meta.vps_len > 65536 || meta.sps_len > 65536 || meta.pps_len > 65536 {
            return None;
        }
        Some(meta)
    }

    pub fn to_bytes(&self) -> [u8; KB2V_META_SIZE] {
        let mut out = [0u8; KB2V_META_SIZE];
        out[0..4].copy_from_slice(&self.tag);
        out[4..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..12].copy_from_slice(&self.vps_len.to_le_bytes());
        out[12..16].copy_from_slice(&self.sps_len.to_le_bytes());
        out[16..20].copy_from_slice(&self.pps_len.to_le_bytes());
        out[20..24].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    pub fn param_sets_padded_len(&self) -> usize {
        align4(self.vps_len as usize + self.sps_len as usize + self.pps_len as usize)
    }
}

/// One HEVC access unit in HVCC 4-byte-length-prefixed format.
#[derive(Clone, Debug)]
pub struct HevcAccessUnit {
    pub is_keyframe: bool,
    pub hvcc_bytes: Vec<u8>,
}

/// Parsed HEVC elementary stream split into parameter sets + per-frame HVCC packets.
#[derive(Clone, Debug)]
pub struct ParsedHevcStream {
    pub vps: Vec<u8>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub frames: Vec<HevcAccessUnit>,
}

/// Parse an Annex-B HEVC elementary stream (e.g. from `ffmpeg -f hevc`, encoded with `-bf 0`)
/// into VPS/SPS/PPS parameter sets and per-frame HVCC 4-byte-length-prefixed access units.
pub fn parse_annex_b_hevc(data: &[u8]) -> Result<ParsedHevcStream, String> {
    // Locate all Annex-B start codes (`00 00 00 01` or `00 00 01`).
    let mut nal_spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let n = data.len();
    let mut cur_start: Option<usize> = None;

    while i + 2 < n {
        let sc_len = if i + 3 < n
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            4
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else {
            0
        };
        if sc_len > 0 {
            if let Some(s) = cur_start {
                let mut e = i;
                while e > s && data[e - 1] == 0 {
                    e -= 1;
                }
                if e > s {
                    nal_spans.push((s, e));
                }
            }
            cur_start = Some(i + sc_len);
            i += sc_len;
        } else {
            i += 1;
        }
    }
    if let Some(s) = cur_start {
        if n > s {
            nal_spans.push((s, n));
        }
    }

    let mut vps: Option<Vec<u8>> = None;
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut frames: Vec<HevcAccessUnit> = Vec::new();

    for (s, e) in nal_spans {
        let nal = &data[s..e];
        if nal.len() < 2 {
            continue;
        }
        let nal_type = (nal[0] >> 1) & 0x3f;
        match nal_type {
            32 => {
                if vps.is_none() {
                    vps = Some(nal.to_vec());
                }
            }
            33 => {
                if sps.is_none() {
                    sps = Some(nal.to_vec());
                }
            }
            34 => {
                if pps.is_none() {
                    pps = Some(nal.to_vec());
                }
            }
            // AUD (35), EOS (36), EOB (37), FD (38), SEI (39, 40) — omit from VCL frame payload.
            35..=63 => {}
            // VCL slice NAL units (0..=31).
            0..=31 => {
                let first_slice = nal.len() >= 3 && (nal[2] & 0x80) != 0;
                let is_irap = (16..=21).contains(&nal_type);
                if first_slice || frames.is_empty() {
                    let mut hvcc = Vec::with_capacity(4 + nal.len());
                    hvcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    hvcc.extend_from_slice(nal);
                    frames.push(HevcAccessUnit {
                        is_keyframe: is_irap,
                        hvcc_bytes: hvcc,
                    });
                } else if let Some(last) = frames.last_mut() {
                    if is_irap {
                        last.is_keyframe = true;
                    }
                    last.hvcc_bytes
                        .extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    last.hvcc_bytes.extend_from_slice(nal);
                }
            }
            _ => {}
        }
    }

    let vps = vps.ok_or("HEVC stream missing VPS (NAL type 32)")?;
    let sps = sps.ok_or("HEVC stream missing SPS (NAL type 33)")?;
    let pps = pps.ok_or("HEVC stream missing PPS (NAL type 34)")?;
    if frames.is_empty() {
        return Err("HEVC stream contained zero VCL video frames".to_string());
    }

    Ok(ParsedHevcStream {
        vps,
        sps,
        pps,
        frames,
    })
}

/// Mux a [`ParsedHevcStream`] into a self-contained `KB2v` byte buffer.
pub fn build_kb2v(
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
    full_range: bool,
    stream: &ParsedHevcStream,
) -> Result<Vec<u8>, String> {
    if stream.frames.is_empty() {
        return Err("cannot build KB2v with 0 frames".to_string());
    }
    let frame_count = stream.frames.len() as u32;
    let meta = Kb2vMeta {
        tag: KB2V_HEVC_TAG,
        version: KB2V_VERSION,
        vps_len: stream.vps.len() as u32,
        sps_len: stream.sps.len() as u32,
        pps_len: stream.pps.len() as u32,
        reserved: 0,
    };

    let ps_padded = meta.param_sets_padded_len();
    let tables_off = 0x2c + KB2V_META_SIZE + ps_padded;
    let tables_bytes = (frame_count as usize + 1) * 4;
    let data_start = tables_off + tables_bytes;

    let mut offsets: Vec<u32> = Vec::with_capacity(frame_count as usize + 1);
    let mut cur_off = data_start as u64;
    let mut largest_frame = 0u32;

    for au in &stream.frames {
        let aligned_len = align4(au.hvcc_bytes.len());
        largest_frame = largest_frame.max(aligned_len as u32);
        let entry = ((cur_off as u32) & !3) | if au.is_keyframe { 1 } else { 0 };
        offsets.push(entry);
        cur_off += aligned_len as u64;
    }
    offsets.push((cur_off as u32) & !3);

    let total_len = cur_off as usize;
    let mut out = Vec::with_capacity(total_len);

    let hdr = Bk2FileHeader {
        magic: KB2V_MAGIC,
        file_size_minus_8: (total_len.saturating_sub(8)) as u32,
        frames: frame_count,
        largest_frame_size: largest_frame,
        frames_dup: frame_count,
        width,
        height,
        fps_num: fps_num.max(1),
        fps_den: fps_den.max(1),
        video_flags: if full_range { 0x10 } else { 0x00 },
        num_tracks: 0,
    };
    out.extend_from_slice(&hdr.to_bytes());
    out.extend_from_slice(&meta.to_bytes());
    out.extend_from_slice(&stream.vps);
    out.extend_from_slice(&stream.sps);
    out.extend_from_slice(&stream.pps);
    while out.len() < tables_off {
        out.push(0);
    }
    for off in &offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    for au in &stream.frames {
        out.extend_from_slice(&au.hvcc_bytes);
        let pad = align4(au.hvcc_bytes.len()) - au.hvcc_bytes.len();
        for _ in 0..pad {
            out.push(0);
        }
    }

    debug_assert_eq!(out.len(), total_len);
    Ok(out)
}

/// Compute aspect-preserving, even target dimensions capped to `max_height` (0 = keep original).
pub fn compute_target_video_dims(src_w: u32, src_h: u32, max_height: u32) -> (u32, u32) {
    let even_w = ((src_w + 1) & !1).max(16);
    let even_h = ((src_h + 1) & !1).max(16);
    if max_height == 0 || even_h <= max_height {
        return (even_w, even_h);
    }
    let dst_h = (max_height & !1).max(16);
    let scaled_w = ((even_w as u64 * dst_h as u64) + (even_h as u64 / 2)) / (even_h as u64);
    let dst_w = (((scaled_w as u32) + 1) & !1).max(16);
    (dst_w, dst_h)
}

/// Options for offline `KB2* -> KB2v` hardware HEVC transcoding.
#[derive(Clone, Debug)]
pub struct HevcTranscodeOptions {
    /// Maximum output vertical resolution (e.g. `1080` or `720`; `0` = preserve original height).
    pub max_height: u32,
    /// Target video bitrate in kbps (e.g. `5000` for 1080p High, `3000` for 720p Compact).
    pub bitrate_kbps: u32,
    /// Keyframe interval in frames (default `60`, i.e. 2 s at 30 fps for fast seeking).
    pub gop_size: u32,
    /// Minimum input size in bytes to consider transcoding (default `512 KiB`).
    pub min_input_bytes: usize,
}

impl Default for HevcTranscodeOptions {
    fn default() -> Self {
        Self {
            max_height: 1080,
            bitrate_kbps: 5000,
            gop_size: 60,
            min_input_bytes: 512 * 1024,
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod vt_encode {
    use super::{HevcAccessUnit, ParsedHevcStream};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;

    type OSStatus = i32;
    type Boolean = u8;
    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CMFormatDescriptionRef = *const c_void;
    type CMBlockBufferRef = *mut c_void;
    type CMSampleBufferRef = *mut c_void;
    type CVImageBufferRef = *mut c_void;
    type CVPixelBufferRef = *mut c_void;
    type VTCompressionSessionRef = *mut c_void;
    type VTEncodeInfoFlags = u32;

    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 13;
    const K_CM_VIDEO_CODEC_TYPE_HEVC: u32 = u32::from_be_bytes(*b"hvc1");
    const K_CV_PIXEL_FORMAT_420_PLANAR: u32 = u32::from_be_bytes(*b"y420");
    const K_CV_PIXEL_FORMAT_420_PLANAR_FULL: u32 = u32::from_be_bytes(*b"f420");
    const K_CM_TIME_FLAGS_VALID: u32 = 1;
    const K_VT_ENCODE_INFO_FRAME_DROPPED: u32 = 1 << 1;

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

    type VTCompressionOutputCallback = unsafe extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: VTEncodeInfoFlags,
        sample_buffer: CMSampleBufferRef,
    );

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: CFAllocatorRef;
        static kCFBooleanFalse: CFBooleanRef;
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
        fn CFDictionaryGetValueIfPresent(
            the_dict: CFDictionaryRef,
            key: *const c_void,
            value: *mut *const c_void,
        ) -> Boolean;
        fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
        fn CFBooleanGetValue(boolean: CFBooleanRef) -> Boolean;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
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
        static kCMSampleAttachmentKey_NotSync: CFStringRef;

        fn CMSampleBufferGetFormatDescription(sbuf: CMSampleBufferRef) -> CMFormatDescriptionRef;
        fn CMSampleBufferGetDataBuffer(sbuf: CMSampleBufferRef) -> CMBlockBufferRef;
        fn CMSampleBufferGetSampleAttachmentsArray(
            sbuf: CMSampleBufferRef,
            create_if_necessary: Boolean,
        ) -> CFArrayRef;
        fn CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
            video_desc: CMFormatDescriptionRef,
            parameter_set_index: usize,
            parameter_set_pointer_out: *mut *const u8,
            parameter_set_size_out: *mut usize,
            parameter_set_count_out: *mut usize,
            nal_unit_header_length_out: *mut i32,
        ) -> OSStatus;
        fn CMBlockBufferGetDataLength(the_buffer: CMBlockBufferRef) -> usize;
        fn CMBlockBufferCopyDataBytes(
            the_source_buffer: CMBlockBufferRef,
            offset_to_data: usize,
            data_length: usize,
            destination: *mut c_void,
        ) -> OSStatus;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
        static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
        static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
        static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
        static kVTCompressionPropertyKey_RealTime: CFStringRef;
        static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
        static kVTCompressionPropertyKey_PixelTransferProperties: CFStringRef;
        static kVTProfileLevel_HEVC_Main_AutoLevel: CFStringRef;
        static kVTPixelTransferPropertyKey_ScalingMode: CFStringRef;
        static kVTScalingMode_Normal: CFStringRef;

        fn VTCompressionSessionCreate(
            allocator: CFAllocatorRef,
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFDictionaryRef,
            source_image_buffer_attributes: CFDictionaryRef,
            compressed_data_allocator: CFAllocatorRef,
            output_callback: VTCompressionOutputCallback,
            output_callback_ref_con: *mut c_void,
            compression_session_out: *mut VTCompressionSessionRef,
        ) -> OSStatus;
        fn VTSessionSetProperty(
            session: CFTypeRef,
            property_key: CFStringRef,
            property_value: CFTypeRef,
        ) -> OSStatus;
        fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> OSStatus;
        fn VTCompressionSessionEncodeFrame(
            session: VTCompressionSessionRef,
            image_buffer: CVImageBufferRef,
            presentation_time_stamp: CMTime,
            duration: CMTime,
            frame_properties: CFDictionaryRef,
            source_frame_ref_con: *mut c_void,
            info_flags_out: *mut VTEncodeInfoFlags,
        ) -> OSStatus;
        fn VTCompressionSessionCompleteFrames(
            session: VTCompressionSessionRef,
            complete_until_presentation_time_stamp: CMTime,
        ) -> OSStatus;
        fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
    }

    #[derive(Default)]
    struct EncodeState {
        vps: Vec<u8>,
        sps: Vec<u8>,
        pps: Vec<u8>,
        frames: Vec<HevcAccessUnit>,
        error: Option<String>,
    }

    struct SessionGuard(VTCompressionSessionRef);

    impl Drop for SessionGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = VTCompressionSessionCompleteFrames(self.0, K_CM_TIME_INVALID);
                    VTCompressionSessionInvalidate(self.0);
                    CFRelease(self.0.cast());
                }
            }
        }
    }

    unsafe extern "C" fn output_callback(
        refcon: *mut c_void,
        _source_frame_refcon: *mut c_void,
        status: OSStatus,
        info_flags: VTEncodeInfoFlags,
        sample_buffer: CMSampleBufferRef,
    ) {
        let mutex = &*(refcon as *const Mutex<EncodeState>);
        let mut st = mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.error.is_some() {
            return;
        }
        if status != 0 {
            st.error = Some(format!("VideoToolbox encode failed (OSStatus {status})"));
            return;
        }
        if (info_flags & K_VT_ENCODE_INFO_FRAME_DROPPED) != 0 || sample_buffer.is_null() {
            st.error = Some("VideoToolbox dropped an encoded HEVC frame".to_string());
            return;
        }
        if st.vps.is_empty() || st.sps.is_empty() || st.pps.is_empty() {
            let fmt = CMSampleBufferGetFormatDescription(sample_buffer);
            if fmt.is_null() {
                st.error = Some("CMSampleBufferGetFormatDescription returned null".to_string());
                return;
            }
            let mut ps_count = 0usize;
            let mut nal_hdr_len = 0i32;
            let rc = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                fmt,
                0,
                null_mut(),
                null_mut(),
                &mut ps_count,
                &mut nal_hdr_len,
            );
            if rc != 0 {
                st.error = Some(format!(
                    "CMVideoFormatDescriptionGetHEVCParameterSetAtIndex failed (OSStatus {rc})"
                ));
                return;
            }
            if nal_hdr_len != 4 {
                st.error = Some(format!(
                    "unexpected HEVC NAL unit length prefix size {nal_hdr_len} (expected 4)"
                ));
                return;
            }
            for idx in 0..ps_count {
                let mut ptr: *const u8 = null();
                let mut size = 0usize;
                let rc = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    fmt,
                    idx,
                    &mut ptr,
                    &mut size,
                    null_mut(),
                    null_mut(),
                );
                if rc != 0 || ptr.is_null() || size == 0 {
                    st.error = Some(format!(
                        "failed reading HEVC parameter set {idx} (OSStatus {rc})"
                    ));
                    return;
                }
                let nal = std::slice::from_raw_parts(ptr, size);
                match (nal[0] >> 1) & 0x3f {
                    32 if st.vps.is_empty() => st.vps.extend_from_slice(nal),
                    33 if st.sps.is_empty() => st.sps.extend_from_slice(nal),
                    34 if st.pps.is_empty() => st.pps.extend_from_slice(nal),
                    _ => {}
                }
            }
        }

        let mut is_keyframe = true;
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample_buffer, 0);
        if !attachments.is_null() && CFArrayGetCount(attachments) > 0 {
            let dict = CFArrayGetValueAtIndex(attachments, 0);
            if !dict.is_null() {
                let mut not_sync: *const c_void = null();
                if CFDictionaryGetValueIfPresent(
                    dict,
                    kCMSampleAttachmentKey_NotSync.cast(),
                    &mut not_sync,
                ) != 0
                    && !not_sync.is_null()
                {
                    is_keyframe = CFBooleanGetValue(not_sync) == 0;
                }
            }
        }

        let bb = CMSampleBufferGetDataBuffer(sample_buffer);
        if bb.is_null() {
            st.error = Some("CMSampleBufferGetDataBuffer returned null".to_string());
            return;
        }
        let len = CMBlockBufferGetDataLength(bb);
        let mut hvcc_bytes = vec![0u8; len];
        if len > 0 {
            let rc = CMBlockBufferCopyDataBytes(bb, 0, len, hvcc_bytes.as_mut_ptr().cast());
            if rc != 0 {
                st.error = Some(format!("CMBlockBufferCopyDataBytes failed (OSStatus {rc})"));
                return;
            }
        }
        st.frames.push(HevcAccessUnit {
            is_keyframe,
            hvcc_bytes,
        });
    }

    unsafe fn set_prop(session: VTCompressionSessionRef, key: CFStringRef, val: CFTypeRef, name: &str) -> Result<(), String> {
        let rc = VTSessionSetProperty(session.cast(), key, val);
        if rc != 0 {
            Err(format!("VTSessionSetProperty({name}) failed (OSStatus {rc})"))
        } else {
            Ok(())
        }
    }

    unsafe fn set_i32(session: VTCompressionSessionRef, key: CFStringRef, val: i32, name: &str) -> Result<(), String> {
        let num = CFNumberCreate(kCFAllocatorDefault, K_CF_NUMBER_SINT32_TYPE, (&val as *const i32).cast());
        if num.is_null() {
            return Err(format!("CFNumberCreate failed for {name}"));
        }
        let res = set_prop(session, key, num, name);
        CFRelease(num);
        res
    }

    unsafe fn set_f64(session: VTCompressionSessionRef, key: CFStringRef, val: f64, name: &str) -> Result<(), String> {
        let num = CFNumberCreate(kCFAllocatorDefault, K_CF_NUMBER_FLOAT64_TYPE, (&val as *const f64).cast());
        if num.is_null() {
            return Err(format!("CFNumberCreate failed for {name}"));
        }
        let res = set_prop(session, key, num, name);
        CFRelease(num);
        res
    }

    unsafe fn copy_plane(
        pb: CVPixelBufferRef,
        plane: usize,
        src: &[u8],
        row_w: usize,
        rows: usize,
    ) -> Result<(), String> {
        let dst = CVPixelBufferGetBaseAddressOfPlane(pb, plane) as *mut u8;
        let stride = CVPixelBufferGetBytesPerRowOfPlane(pb, plane);
        if dst.is_null() || stride < row_w {
            return Err(format!("invalid CVPixelBuffer plane {plane} layout (stride {stride} < {row_w})"));
        }
        for r in 0..rows {
            std::ptr::copy_nonoverlapping(src.as_ptr().add(r * row_w), dst.add(r * stride), row_w);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        fps_num: u32,
        fps_den: u32,
        full_range: bool,
        bitrate_kbps: u32,
        gop_size: u32,
        mut next_frame: impl FnMut(&mut Vec<u8>) -> Result<bool, String>,
    ) -> Result<ParsedHevcStream, String> {
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || src_w % 2 != 0 || src_h % 2 != 0 {
            return Err(format!("invalid YUV420p dimensions {src_w}x{src_h} -> {dst_w}x{dst_h}"));
        }
        let sw = src_w as usize;
        let sh = src_h as usize;
        let y_bytes = sw.checked_mul(sh).ok_or("frame size overflow")?;
        let cw = sw / 2;
        let ch = sh / 2;
        let uv_bytes = cw.checked_mul(ch).ok_or("chroma size overflow")?;
        let expected_frame_bytes = y_bytes + 2 * uv_bytes;
        let pix_fmt = if full_range {
            K_CV_PIXEL_FORMAT_420_PLANAR_FULL
        } else {
            K_CV_PIXEL_FORMAT_420_PLANAR
        };

        // Heap-pin state so the pointer stays valid until SessionGuard drops first.
        let state = Box::new(Mutex::new(EncodeState::default()));
        let mut raw_session: VTCompressionSessionRef = null_mut();
        let rc = unsafe {
            VTCompressionSessionCreate(
                kCFAllocatorDefault,
                dst_w as i32,
                dst_h as i32,
                K_CM_VIDEO_CODEC_TYPE_HEVC,
                null(),
                null(),
                null(),
                output_callback,
                (&*state as *const Mutex<EncodeState> as *mut Mutex<EncodeState>).cast(),
                &mut raw_session,
            )
        };
        if rc != 0 || raw_session.is_null() {
            return Err(format!("VTCompressionSessionCreate(HEVC) failed (OSStatus {rc})"));
        }
        let session = SessionGuard(raw_session);

        unsafe {
            set_prop(session.0, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse, "AllowFrameReordering")?;
            set_prop(session.0, kVTCompressionPropertyKey_RealTime, kCFBooleanFalse, "RealTime")?;
            set_prop(session.0, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel, "ProfileLevel")?;
            set_i32(session.0, kVTCompressionPropertyKey_MaxKeyFrameInterval, gop_size.clamp(1, i32::MAX as u32) as i32, "MaxKeyFrameInterval")?;
            let bps = bitrate_kbps.saturating_mul(1000).min(i32::MAX as u32) as i32;
            set_i32(session.0, kVTCompressionPropertyKey_AverageBitRate, bps, "AverageBitRate")?;
            let fps = (fps_num.max(1) as f64) / (fps_den.max(1) as f64);
            set_f64(session.0, kVTCompressionPropertyKey_ExpectedFrameRate, fps, "ExpectedFrameRate")?;
            if dst_w != src_w || dst_h != src_h {
                let keys = [kVTPixelTransferPropertyKey_ScalingMode.cast()];
                let vals = [kVTScalingMode_Normal.cast()];
                let dict = CFDictionaryCreate(
                    kCFAllocatorDefault,
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                );
                if dict.is_null() {
                    return Err("CFDictionaryCreate failed for PixelTransferProperties".to_string());
                }
                let res = set_prop(session.0, kVTCompressionPropertyKey_PixelTransferProperties, dict, "PixelTransferProperties");
                CFRelease(dict);
                res?;
            }
            let prep = VTCompressionSessionPrepareToEncodeFrames(session.0);
            if prep != 0 {
                return Err(format!("VTCompressionSessionPrepareToEncodeFrames failed (OSStatus {prep})"));
            }
        }

        let timescale = fps_num.clamp(1, i32::MAX as u32) as i32;
        let step = i64::from(fps_den.max(1));
        let duration = CMTime {
            value: step,
            timescale,
            flags: K_CM_TIME_FLAGS_VALID,
            epoch: 0,
        };
        let mut frame_buf = Vec::new();
        let mut frame_idx = 0i64;
        while next_frame(&mut frame_buf)? {
            if frame_buf.len() != expected_frame_bytes {
                return Err(format!(
                    "unexpected YUV420p frame size {} (expected {expected_frame_bytes} for {src_w}x{src_h})",
                    frame_buf.len()
                ));
            }
            let mut pb: CVPixelBufferRef = null_mut();
            let rc = unsafe { CVPixelBufferCreate(kCFAllocatorDefault, sw, sh, pix_fmt, null(), &mut pb) };
            if rc != 0 || pb.is_null() {
                return Err(format!("CVPixelBufferCreate failed (OSStatus {rc})"));
            }
            let copy_res = unsafe {
                let lock = CVPixelBufferLockBaseAddress(pb, 0);
                if lock != 0 {
                    Err(format!("CVPixelBufferLockBaseAddress failed (OSStatus {lock})"))
                } else {
                    let r = copy_plane(pb, 0, &frame_buf[..y_bytes], sw, sh)
                        .and_then(|()| copy_plane(pb, 1, &frame_buf[y_bytes..y_bytes + uv_bytes], cw, ch))
                        .and_then(|()| copy_plane(pb, 2, &frame_buf[y_bytes + uv_bytes..], cw, ch));
                    let _ = CVPixelBufferUnlockBaseAddress(pb, 0);
                    r
                }
            };
            if let Err(e) = copy_res {
                unsafe { CFRelease(pb.cast()) };
                return Err(e);
            }
            let pts = CMTime {
                value: frame_idx.saturating_mul(step),
                timescale,
                flags: K_CM_TIME_FLAGS_VALID,
                epoch: 0,
            };
            let enc = unsafe {
                VTCompressionSessionEncodeFrame(session.0, pb, pts, duration, null(), null_mut(), null_mut())
            };
            unsafe { CFRelease(pb.cast()) };
            if enc != 0 {
                return Err(format!("VTCompressionSessionEncodeFrame failed (OSStatus {enc})"));
            }
            frame_idx += 1;
        }

        let complete = unsafe { VTCompressionSessionCompleteFrames(session.0, K_CM_TIME_INVALID) };
        drop(session);
        if complete != 0 {
            return Err(format!("VTCompressionSessionCompleteFrames failed (OSStatus {complete})"));
        }

        let st = state.into_inner().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = st.error {
            return Err(e);
        }
        if st.vps.is_empty() || st.sps.is_empty() || st.pps.is_empty() {
            return Err("VideoToolbox HEVC stream missing VPS, SPS, or PPS parameter set".to_string());
        }
        Ok(ParsedHevcStream {
            vps: st.vps,
            sps: st.sps,
            pps: st.pps,
            frames: st.frames,
        })
    }
}

/// Encode tightly packed planar YUV420p frames (`src_w * src_h * 3 / 2` bytes each: Y, Cb, Cr)
/// into HVCC 4-byte-length-prefixed HEVC (with VPS/SPS/PPS and zero B-frames) using Apple's
/// `VideoToolbox` (`VTCompressionSession`), scaling to `dst_w × dst_h` when needed.
#[allow(clippy::too_many_arguments)]
pub fn encode_yuv420p_to_hevc(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fps_num: u32,
    fps_den: u32,
    full_range: bool,
    bitrate_kbps: u32,
    gop_size: u32,
    next_frame: impl FnMut(&mut Vec<u8>) -> Result<bool, String>,
) -> Result<ParsedHevcStream, String> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        vt_encode::encode(
            src_w,
            src_h,
            dst_w,
            dst_h,
            fps_num,
            fps_den,
            full_range,
            bitrate_kbps,
            gop_size,
            next_frame,
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (src_w, src_h, dst_w, dst_h, fps_num, fps_den, full_range, bitrate_kbps, gop_size, next_frame);
        Err("VideoToolbox HEVC encoding is only available on Apple platforms".to_string())
    }
}

/// Result of attempting to transcode a Bink 2 byte buffer to `KB2v` hardware HEVC.
#[derive(Clone, Debug)]
pub enum TranscodeOutcome {
    Transcoded {
        bytes: Vec<u8>,
        orig_w: u32,
        orig_h: u32,
        new_w: u32,
        new_h: u32,
        frames: u32,
    },
    Skipped(&'static str),
}

/// Transcode a raw `KB2f..KB2n` stream into `KB2v` hardware HEVC using our native Rust Bink 2
/// decoder and Apple `VideoToolbox` (`VTCompressionSession`) directly (zero temp files or CLI tools).
pub fn transcode_bink2_to_kb2v(
    input_kb2: &[u8],
    opts: &HevcTranscodeOptions,
) -> Result<TranscodeOutcome, String> {
    if input_kb2.len() < opts.min_input_bytes {
        return Ok(TranscodeOutcome::Skipped("below min_input_bytes"));
    }
    let Some(hdr) = Bk2FileHeader::parse(input_kb2) else {
        return Ok(TranscodeOutcome::Skipped("not a Bink file"));
    };
    if !is_bink2_magic(hdr.fourcc()) {
        return Ok(TranscodeOutcome::Skipped("not KB2f..KB2n"));
    }
    if hdr.frames < 2 {
        return Ok(TranscodeOutcome::Skipped("single-frame video"));
    }
    if hdr.num_tracks != 0 {
        return Ok(TranscodeOutcome::Skipped("has embedded audio tracks"));
    }
    if hdr.has_alpha() {
        return Ok(TranscodeOutcome::Skipped("has alpha plane"));
    }
    if hdr.has_hdr() {
        return Ok(TranscodeOutcome::Skipped("has HDR plane"));
    }

    let mut dec = Bink2StreamDecoder::open(input_kb2)?;
    let orig_w = dec.width;
    let orig_h = dec.height;
    let src_yuv_w = dec.yuv_width;
    let src_yuv_h = dec.yuv_height;
    let (dst_w, dst_h) = compute_target_video_dims(orig_w, orig_h, opts.max_height);
    let fps_num = hdr.fps_num.max(1);
    let fps_den = hdr.fps_den.max(1);
    let full_range = hdr.is_full_range();
    let total_frames = dec.total_frames();

    // Scale bitrate softly down for smaller resolutions (e.g. small UI/effect videos).
    let pixel_ratio = ((dst_w as f64) * (dst_h as f64)) / (1920.0 * 1080.0);
    let effective_kbps = ((opts.bitrate_kbps as f64) * pixel_ratio.clamp(0.15, 1.5))
        .round()
        .max(400.0) as u32;

    let parsed = encode_yuv420p_to_hevc(
        src_yuv_w,
        src_yuv_h,
        dst_w,
        dst_h,
        fps_num,
        fps_den,
        full_range,
        effective_kbps,
        opts.gop_size.max(1),
        |buf| dec.decode_next_yuv420p(buf),
    )?;
    if parsed.frames.len() != total_frames {
        return Err(format!(
            "HEVC frame count mismatch: decoded {} frames from KB2, VideoToolbox produced {}",
            total_frames,
            parsed.frames.len()
        ));
    }

    let kb2v = build_kb2v(dst_w, dst_h, fps_num, fps_den, full_range, &parsed)?;
    if kb2v.len() >= input_kb2.len() {
        return Ok(TranscodeOutcome::Skipped("HEVC output not smaller than input"));
    }

    Ok(TranscodeOutcome::Transcoded {
        bytes: kb2v,
        orig_w,
        orig_h,
        new_w: dst_w,
        new_h: dst_h,
        frames: total_frames as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::expand_frame_offsets;

    #[test]
    fn annex_b_parse_and_kb2v_roundtrip() {
        // Synthetic Annex-B stream: VPS(32), SPS(33), PPS(34), SEI(39), IDR(20) w/ 2 slices, TRAIL(1)
        let mut annex = Vec::new();
        let push_nal = |dst: &mut Vec<u8>, bytes: &[u8]| {
            dst.extend_from_slice(&[0, 0, 0, 1]);
            dst.extend_from_slice(bytes);
        };
        push_nal(&mut annex, &[32 << 1, 1, 0xAA, 0xBB]); // VPS
        push_nal(&mut annex, &[33 << 1, 1, 0xCC, 0xDD, 0xEE]); // SPS
        push_nal(&mut annex, &[34 << 1, 1, 0x11]); // PPS
        push_nal(&mut annex, &[39 << 1, 1, 0x99]); // Prefix SEI (skipped)
        push_nal(&mut annex, &[20 << 1, 1, 0x80, 0x01, 0x02]); // IDR slice 0 (first_slice=1)
        push_nal(&mut annex, &[20 << 1, 1, 0x00, 0x03]); // IDR slice 1 (continuation)
        push_nal(&mut annex, &[1 << 1, 1, 0x80, 0x04, 0x05, 0x06]); // P-frame

        let parsed = parse_annex_b_hevc(&annex).unwrap();
        assert_eq!(parsed.vps, &[32 << 1, 1, 0xAA, 0xBB]);
        assert_eq!(parsed.sps, &[33 << 1, 1, 0xCC, 0xDD, 0xEE]);
        assert_eq!(parsed.pps, &[34 << 1, 1, 0x11]);
        assert_eq!(parsed.frames.len(), 2);
        assert!(parsed.frames[0].is_keyframe);
        assert!(!parsed.frames[1].is_keyframe);
        // Frame 0 holds two length-prefixed NALs: (4+5) + (4+4) = 17 bytes.
        assert_eq!(parsed.frames[0].hvcc_bytes.len(), 17);

        let kb2v = build_kb2v(1920, 1080, 30, 1, true, &parsed).unwrap();
        let hdr = Bk2FileHeader::parse(&kb2v).unwrap();
        assert_eq!(hdr.magic, KB2V_MAGIC);
        assert_eq!(hdr.width, 1920);
        assert_eq!(hdr.height, 1080);
        assert_eq!(hdr.frames, 2);
        assert_eq!(hdr.video_flags, 0x10);
        assert_eq!(hdr.file_size_minus_8 as usize + 8, kb2v.len());

        let meta = Kb2vMeta::parse(&kb2v[0x2c..]).unwrap();
        assert_eq!(meta.vps_len, 4);
        assert_eq!(meta.sps_len, 5);
        assert_eq!(meta.pps_len, 3);

        let tables_off = 0x2c + KB2V_META_SIZE + meta.param_sets_padded_len();
        let raw_offs: Vec<u32> = (0..=2)
            .map(|i| {
                u32::from_le_bytes(kb2v[tables_off + i * 4..tables_off + i * 4 + 4].try_into().unwrap())
            })
            .collect();
        let (expanded, _, _) = expand_frame_offsets(2, &raw_offs, 30).unwrap();
        assert_eq!(expanded[0] & 1, 1); // keyframe
        assert_eq!(expanded[1] & 1, 0); // P-frame
        assert_eq!(expanded[2] as usize, kb2v.len());
    }

    #[test]
    fn target_video_dims_preserve_aspect_and_even() {
        assert_eq!(compute_target_video_dims(2560, 1440, 1080), (1920, 1080));
        assert_eq!(compute_target_video_dims(2560, 1440, 720), (1280, 720));
        assert_eq!(compute_target_video_dims(1920, 1080, 1080), (1920, 1080));
        assert_eq!(compute_target_video_dims(1563, 1080, 1080), (1564, 1080));
        assert_eq!(compute_target_video_dims(2084, 1440, 1080), (1564, 1080));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_encodes_hvcc_hevc_native_and_scaled() {
        for (sw, sh, dw, dh, full_range) in [
            (64u32, 64u32, 64u32, 64u32, true),
            (128, 64, 64, 32, false),
        ] {
            let mut idx = 0u32;
            let total = 4u32;
            let parsed = encode_yuv420p_to_hevc(
                sw,
                sh,
                dw,
                dh,
                30,
                1,
                full_range,
                800,
                30,
                |buf| {
                    if idx >= total {
                        return Ok(false);
                    }
                    let y = (60 + idx * 40) as u8;
                    let cb = (100 + idx * 10) as u8;
                    let cr = (150 - idx * 10) as u8;
                    buf.clear();
                    buf.resize((sw * sh) as usize, y);
                    buf.resize(buf.len() + ((sw / 2) * (sh / 2)) as usize, cb);
                    buf.resize(buf.len() + ((sw / 2) * (sh / 2)) as usize, cr);
                    idx += 1;
                    Ok(true)
                },
            )
            .expect("VideoToolbox HEVC encode");
            assert_eq!((parsed.vps[0] >> 1) & 0x3f, 32);
            assert_eq!((parsed.sps[0] >> 1) & 0x3f, 33);
            assert_eq!((parsed.pps[0] >> 1) & 0x3f, 34);
            assert_eq!(parsed.frames.len(), total as usize);
            assert!(parsed.frames[0].is_keyframe);
            for frame in &parsed.frames {
                let mut pos = 0usize;
                assert!(!frame.hvcc_bytes.is_empty());
                while pos < frame.hvcc_bytes.len() {
                    let nlen = u32::from_be_bytes(
                        frame.hvcc_bytes[pos..pos + 4].try_into().unwrap(),
                    ) as usize;
                    assert!(nlen > 0);
                    pos += 4 + nlen;
                    assert!(pos <= frame.hvcc_bytes.len());
                }
                assert_eq!(pos, frame.hvcc_bytes.len());
            }
            let kb2v = build_kb2v(dw, dh, 30, 1, full_range, &parsed).unwrap();
            let hdr = Bk2FileHeader::parse(&kb2v).unwrap();
            assert_eq!((hdr.width, hdr.height, hdr.frames), (dw, dh, total));
        }
    }
}
