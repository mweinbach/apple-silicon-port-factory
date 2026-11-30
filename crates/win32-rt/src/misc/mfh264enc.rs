// Ported from Wine 11.23 dlls/mfh264enc/ (LGPL-2.1-or-later)

//! `mfh264enc.dll`: Microsoft H.264 Video Encoder Media Foundation Transform
//! (`CLSID_MSH264EncoderMFT`).
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Implements a full 26-slot `IMFTransform` accepting
//! `IYUV`, `YV12`, `NV12`, and `YUY2` video frames and producing standards-compliant
//! H.264 Annex-B bitstreams (`SPS` + `PPS` + `IDR` `I_PCM` slice NALUs).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    create_video_mf_media_type, decode_frame_to_rgba, encode_rgba_to_frame, mf_attr_get_guid,
    mf_attr_get_u32, mf_attr_get_u64, mf_attr_set_guid, mf_attr_set_u32, mf_attr_set_u64,
    parse_video_mf_media_type, read_mf_sample, write_mf_sample, MftInputStreamInfo,
    VideoPixelFormat, VideoStreamSpec, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION,
    MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_INPUT_STREAM_WHOLE_SAMPLES,
    MFT_OUTPUT_STATUS_SAMPLE_READY, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};
use crate::misc::mfplat::format_helpers::{
    make_fourcc, mediatype_guid, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_PIXEL_ASPECT_RATIO,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MFCreateMediaType, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER,
    MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE,
};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_MSH264EncoderMFT: Guid = guid("6ca50344-051a-4ded-9779-a43305165e35");
pub const MF_VIDEO_FORMAT_H264: Guid = mediatype_guid(make_fourcc(b'H', b'2', b'6', b'4'));
const MF_MT_AVG_BITRATE: Guid = guid("20332624-fb0d-4d9e-bd0d-cbf6786c102e");
const MFSAMPLE_EXTENSION_CLEAN_POINT: Guid = guid("9cdf01d8-a0f0-43ba-b077-eaa06cbd728a");

const H264_INPUT_FORMATS: &[VideoPixelFormat] = &[
    VideoPixelFormat::Iyuv,
    VideoPixelFormat::Yv12,
    VideoPixelFormat::Nv12,
    VideoPixelFormat::Yuy2,
];

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Pure-Rust H.264 Baseline Annex-B I_PCM Bitstream Encoder
// ============================================================================

struct BitBuf {
    bytes: Vec<u8>,
    cur: u8,
    nbits: u8,
}

impl BitBuf {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            nbits: 0,
        }
    }

    fn write_bits(&mut self, val: u32, count: u8) {
        for i in (0..count).rev() {
            let bit = ((val >> i) & 1) as u8;
            self.cur = (self.cur << 1) | bit;
            self.nbits += 1;
            if self.nbits == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.nbits = 0;
            }
        }
    }

    fn write_ue(&mut self, val: u32) {
        let code_num = (val as u64) + 1;
        let bits = 64 - code_num.leading_zeros() as u8;
        let leading_zeros = bits - 1;
        self.write_bits(0, leading_zeros);
        self.write_bits(code_num as u32, bits);
    }

    fn write_se(&mut self, val: i32) {
        let mapped = if val <= 0 {
            ((-val) as u32).saturating_mul(2)
        } else {
            (val as u32).saturating_mul(2).saturating_sub(1)
        };
        self.write_ue(mapped);
    }

    fn align_zero(&mut self) {
        if self.nbits != 0 {
            let rem = 8 - self.nbits;
            self.write_bits(0, rem);
        }
    }

    fn write_rbsp_trailing_bits(&mut self) {
        self.write_bits(1, 1);
        self.align_zero();
    }

    fn push_aligned_byte(&mut self, b: u8) {
        debug_assert_eq!(self.nbits, 0);
        self.bytes.push(b);
    }

    fn into_annex_b_nalu(self, nal_header: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + 16);
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, nal_header]);
        let mut zero_run = 0u32;
        for b in self.bytes {
            if zero_run >= 2 && b <= 0x03 {
                out.push(0x03); // Emulation prevention byte
                zero_run = 0;
            }
            out.push(b);
            if b == 0 {
                zero_run += 1;
            } else {
                zero_run = 0;
            }
        }
        out
    }
}

fn build_h264_sps(width: usize, height: usize) -> Vec<u8> {
    let mb_w = (width + 15) / 16;
    let mb_h = (height + 15) / 16;
    let crop_right = (mb_w * 16 - width) / 2;
    let crop_bottom = (mb_h * 16 - height) / 2;
    let has_crop = crop_right > 0 || crop_bottom > 0;

    let mut bb = BitBuf::new();
    bb.write_bits(66, 8); // profile_idc = Baseline (66)
    bb.write_bits(0xC0, 8); // constraint_set0_flag | constraint_set1_flag
    bb.write_bits(31, 8); // level_idc = 3.1
    bb.write_ue(0); // seq_parameter_set_id
    bb.write_ue(0); // log2_max_frame_num_minus4
    bb.write_ue(2); // pic_order_cnt_type = 2
    bb.write_ue(0); // max_num_ref_frames
    bb.write_bits(0, 1); // gaps_in_frame_num_value_allowed_flag
    bb.write_ue(mb_w.saturating_sub(1) as u32);
    bb.write_ue(mb_h.saturating_sub(1) as u32);
    bb.write_bits(1, 1); // frame_mbs_only_flag
    bb.write_bits(0, 1); // direct_8x8_inference_flag
    bb.write_bits(u32::from(has_crop), 1); // frame_cropping_flag
    if has_crop {
        bb.write_ue(0); // left
        bb.write_ue(crop_right as u32);
        bb.write_ue(0); // top
        bb.write_ue(crop_bottom as u32);
    }
    bb.write_bits(0, 1); // vui_parameters_present_flag
    bb.write_rbsp_trailing_bits();
    bb.into_annex_b_nalu(0x67) // nal_ref_idc=3, nal_unit_type=7 (SPS)
}

fn build_h264_pps() -> Vec<u8> {
    let mut bb = BitBuf::new();
    bb.write_ue(0); // pic_parameter_set_id
    bb.write_ue(0); // seq_parameter_set_id
    bb.write_bits(0, 1); // entropy_coding_mode_flag = CAVLC
    bb.write_bits(0, 1); // bottom_field_pic_order_in_frame_present_flag
    bb.write_ue(0); // num_slice_groups_minus1
    bb.write_ue(0); // num_ref_idx_l0_default_active_minus1
    bb.write_ue(0); // num_ref_idx_l1_default_active_minus1
    bb.write_bits(0, 1); // weighted_pred_flag
    bb.write_bits(0, 2); // weighted_bipred_idc
    bb.write_se(0); // pic_init_qp_minus26
    bb.write_se(0); // pic_init_qs_minus26
    bb.write_se(0); // chroma_qp_index_offset
    bb.write_bits(0, 1); // deblocking_filter_control_present_flag
    bb.write_bits(0, 1); // constrained_intra_pred_flag
    bb.write_bits(0, 1); // redundant_pic_cnt_present_flag
    bb.write_rbsp_trailing_bits();
    bb.into_annex_b_nalu(0x68) // nal_ref_idc=3, nal_unit_type=8 (PPS)
}

/// Encode an IYUV (YUV420p) frame as a valid Annex-B H.264 access unit (SPS + PPS + IDR I_PCM).
fn encode_yuv420p_to_h264_annex_b(
    width: usize,
    height: usize,
    iyuv: &[u8],
    idr_pic_id: u32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let y_size = width.checked_mul(height)?;
    let cw = (width + 1) / 2;
    let ch = (height + 1) / 2;
    let c_size = cw.checked_mul(ch)?;
    if iyuv.len() < y_size.checked_add(c_size.checked_mul(2)?)? {
        return None;
    }
    let y_plane = &iyuv[..y_size];
    let u_plane = &iyuv[y_size..y_size + c_size];
    let v_plane = &iyuv[y_size + c_size..y_size + 2 * c_size];

    let mut out = build_h264_sps(width, height);
    out.extend_from_slice(&build_h264_pps());

    let mb_w = (width + 15) / 16;
    let mb_h = (height + 15) / 16;

    let mut bb = BitBuf::new();
    bb.write_ue(0); // first_mb_in_slice
    bb.write_ue(7); // slice_type = I (all I slices)
    bb.write_ue(0); // pic_parameter_set_id
    bb.write_bits(0, 4); // frame_num (IDR = 0)
    bb.write_ue(idr_pic_id & 0xFFFF); // idr_pic_id
    bb.write_bits(0, 1); // no_output_of_prior_pics_flag
    bb.write_bits(0, 1); // long_term_reference_flag
    bb.write_se(0); // slice_qp_delta

    for mby in 0..mb_h {
        for mbx in 0..mb_w {
            bb.write_ue(25); // mb_type = I_PCM
            bb.align_zero();
            // 16x16 luma samples
            for dy in 0..16 {
                let sy = (mby * 16 + dy).min(height - 1);
                for dx in 0..16 {
                    let sx = (mbx * 16 + dx).min(width - 1);
                    bb.push_aligned_byte(y_plane[sy * width + sx]);
                }
            }
            // 8x8 Cb samples
            for dy in 0..8 {
                let sy = (mby * 8 + dy).min(ch - 1);
                for dx in 0..8 {
                    let sx = (mbx * 8 + dx).min(cw - 1);
                    bb.push_aligned_byte(u_plane[sy * cw + sx]);
                }
            }
            // 8x8 Cr samples
            for dy in 0..8 {
                let sy = (mby * 8 + dy).min(ch - 1);
                for dx in 0..8 {
                    let sx = (mbx * 8 + dx).min(cw - 1);
                    bb.push_aligned_byte(v_plane[sy * cw + sx]);
                }
            }
        }
    }
    bb.write_rbsp_trailing_bits();
    out.extend_from_slice(&bb.into_annex_b_nalu(0x65)); // nal_ref_idc=3, nal_unit_type=5 (IDR)
    Some(out)
}

// ============================================================================
// Lock-Safe COM Attributes Wrapper & H.264 Encoder MFT State
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            Some(Arc::new(Self(p as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

#[derive(Clone)]
struct H264OutputSpec {
    width: usize,
    height: usize,
    frame_rate: u64,
    pixel_aspect: u64,
    bitrate: u32,
}

struct EncodedAccessUnit {
    data: Vec<u8>,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct H264EncState {
    input: Option<VideoStreamSpec>,
    output: Option<H264OutputSpec>,
    attrs: Option<Arc<OwnedCom>>,
    pending_out: VecDeque<EncodedAccessUnit>,
    idr_counter: u32,
}

struct H264EncInner {
    state: Mutex<H264EncState>,
}

type PH264Enc = *mut ComObj<H264EncInner>;

fn h264_enc_vtbl() -> *const usize {
    static V: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            mft_qi as *const () as usize,
            com_add_ref::<H264EncInner> as *const () as usize,
            mft_release as *const () as usize,
            mft_get_stream_limits as *const () as usize,
            mft_get_stream_count as *const () as usize,
            mft_get_stream_ids as *const () as usize,
            mft_get_input_stream_info as *const () as usize,
            mft_get_output_stream_info as *const () as usize,
            mft_get_attributes as *const () as usize,
            mft_get_input_stream_attributes as *const () as usize,
            mft_get_output_stream_attributes as *const () as usize,
            mft_delete_input_stream as *const () as usize,
            mft_add_input_streams as *const () as usize,
            mft_get_input_available_type as *const () as usize,
            mft_get_output_available_type as *const () as usize,
            mft_set_input_type as *const () as usize,
            mft_set_output_type as *const () as usize,
            mft_get_input_current_type as *const () as usize,
            mft_get_output_current_type as *const () as usize,
            mft_get_input_status as *const () as usize,
            mft_get_output_status as *const () as usize,
            mft_set_output_bounds as *const () as usize,
            mft_process_event as *const () as usize,
            mft_process_message as *const () as usize,
            mft_process_input as *const () as usize,
            mft_process_output as *const () as usize,
        ]
    })
}

unsafe fn create_h264_encoder(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let mut attrs_ptr: *mut c_void = ptr::null_mut();
    let hr = MFCreateAttributes(&mut attrs_ptr, 2);
    if hr != S_OK || attrs_ptr.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let attrs = OwnedCom::from_raw(attrs_ptr);

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        h264_enc_vtbl(),
        H264EncInner {
            state: Mutex::new(H264EncState {
                input: None,
                output: None,
                attrs,
                pending_out: VecDeque::new(),
                idr_counter: 0,
            }),
        },
    );
    let hr = com_call_qi(obj as *mut c_void, iid, out);
    mft_release(obj);
    hr
}

unsafe extern "win64" fn mft_qi(
    this: PH264Enc,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFTransform])
}

unsafe extern "win64" fn mft_release(this: PH264Enc) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let attrs = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attrs
            .take();
        drop(attrs);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mft_get_stream_limits(
    this: PH264Enc,
    in_min: *mut DWORD,
    in_max: *mut DWORD,
    out_min: *mut DWORD,
    out_max: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if in_min.is_null() || in_max.is_null() || out_min.is_null() || out_max.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(in_min, 1);
    ptr::write_unaligned(in_max, 1);
    ptr::write_unaligned(out_min, 1);
    ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_count(
    this: PH264Enc,
    c_in: *mut DWORD,
    c_out: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if c_in.is_null() || c_out.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(c_in, 1);
    ptr::write_unaligned(c_out, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_ids(
    _this: PH264Enc,
    _in_size: DWORD,
    _in_ids: *mut DWORD,
    _out_size: DWORD,
    _out_ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_stream_info(
    this: PH264Enc,
    id: DWORD,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let cb_size = st.input.as_ref().map(|i| i.frame_byte_size() as u32).unwrap_or(0);
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES
                | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
                | MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
            cb_size,
            cb_max_lookahead: 0,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_stream_info(
    this: PH264Enc,
    id: DWORD,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let cb_size = st
        .output
        .as_ref()
        .map(|o| {
            let mb_w = (o.width + 15) / 16;
            let mb_h = (o.height + 15) / 16;
            (mb_w * mb_h * 400 + 256) as u32
        })
        .unwrap_or(65536);
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            cb_size,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_attributes(
    this: PH264Enc,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let held = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .clone();
    if let Some(a) = held {
        let p = a.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_attrs, p);
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn mft_get_input_stream_attributes(
    _this: PH264Enc,
    _id: DWORD,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_output_stream_attributes(
    _this: PH264Enc,
    _id: DWORD,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    if !pp_attrs.is_null() {
        write_null_out(pp_attrs);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_delete_input_stream(_this: PH264Enc, _id: DWORD) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_add_input_streams(
    _this: PH264Enc,
    _c_streams: DWORD,
    _ids: *mut DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_available_type(
    this: PH264Enc,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(&fmt) = H264_INPUT_FORMATS.get(idx as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &fmt.mf_subtype());
    let _ = mf_attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2); // Progressive
    ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn mft_get_output_available_type(
    this: PH264Enc,
    id: DWORD,
    idx: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if idx > 0 {
        return MF_E_NO_MORE_TYPES;
    }
    let inp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input
        .clone();
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_H264);
    let _ = mf_attr_set_u32(mt, &MF_MT_INTERLACE_MODE, 2);
    if let Some(ref spec) = inp {
        let fs = ((spec.width as u64) << 32) | (spec.height as u64);
        let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, fs);
        let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_RATE, spec.frame_rate);
        let _ = mf_attr_set_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO, spec.pixel_aspect);
    }
    ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn mft_set_input_type(
    this: PH264Enc,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.input = None;
            st.pending_out.clear();
        }
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(p_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if !H264_INPUT_FORMATS.contains(&spec.format) {
        return MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.input = Some(spec);
    S_OK
}

unsafe extern "win64" fn mft_set_output_type(
    this: PH264Enc,
    id: DWORD,
    p_type: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.output = None;
            st.pending_out.clear();
        }
        return S_OK;
    }
    let Some(major) = mf_attr_get_guid(p_type, &MF_MT_MAJOR_TYPE) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    if major != MF_MEDIA_TYPE_VIDEO {
        return MF_E_INVALIDMEDIATYPE;
    }
    let Some(sub) = mf_attr_get_guid(p_type, &MF_MT_SUBTYPE) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    if sub != MF_VIDEO_FORMAT_H264 {
        return MF_E_INVALIDMEDIATYPE;
    }
    let Some(fs) = mf_attr_get_u64(p_type, &MF_MT_FRAME_SIZE) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    let width = (fs >> 32) as usize;
    let height = (fs & 0xFFFF_FFFF) as usize;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return MF_E_INVALIDMEDIATYPE;
    }
    let frame_rate = mf_attr_get_u64(p_type, &MF_MT_FRAME_RATE).unwrap_or((30u64 << 32) | 1);
    let pixel_aspect =
        mf_attr_get_u64(p_type, &MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1u64 << 32) | 1);
    let bitrate = mf_attr_get_u32(p_type, &MF_MT_AVG_BITRATE).unwrap_or(2_000_000);

    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output = Some(H264OutputSpec {
        width,
        height,
        frame_rate,
        pixel_aspect,
        bitrate,
    });
    S_OK
}

unsafe extern "win64" fn mft_get_input_current_type(
    this: PH264Enc,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let inp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input
        .clone();
    let Some(spec) = inp else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => {
            ptr::write_unaligned(pp_type, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_current_type(
    this: PH264Enc,
    id: DWORD,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    let out_spec = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output
        .clone();
    let Some(spec) = out_spec else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() {
        return if hr != S_OK { hr } else { E_OUTOFMEMORY };
    }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_H264);
    let _ = mf_attr_set_u64(
        mt,
        &MF_MT_FRAME_SIZE,
        ((spec.width as u64) << 32) | (spec.height as u64),
    );
    let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_RATE, spec.frame_rate);
    let _ = mf_attr_set_u64(mt, &MF_MT_PIXEL_ASPECT_RATIO, spec.pixel_aspect);
    let _ = mf_attr_set_u32(mt, &MF_MT_AVG_BITRATE, spec.bitrate);
    let _ = mf_attr_set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1);
    ptr::write_unaligned(pp_type, mt);
    S_OK
}

unsafe extern "win64" fn mft_get_input_status(
    this: PH264Enc,
    id: DWORD,
    p_flags: *mut DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() || st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let flags = if st.pending_out.len() < 4 {
        MFT_INPUT_STATUS_ACCEPT_DATA
    } else {
        0
    };
    ptr::write_unaligned(p_flags, flags);
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: PH264Enc, p_flags: *mut DWORD) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_flags.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() || st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let flags = if !st.pending_out.is_empty() {
        MFT_OUTPUT_STATUS_SAMPLE_READY
    } else {
        0
    };
    ptr::write_unaligned(p_flags, flags);
    S_OK
}

unsafe extern "win64" fn mft_set_output_bounds(
    _this: PH264Enc,
    _lower: i64,
    _upper: i64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_event(
    _this: PH264Enc,
    _id: DWORD,
    _event: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_message(
    this: PH264Enc,
    msg: DWORD,
    _param: usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if msg == MFT_MESSAGE_COMMAND_FLUSH {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_out.clear();
        st.idr_counter = 0;
    } else if msg == MFT_MESSAGE_COMMAND_DRAIN
        || msg == MFT_MESSAGE_NOTIFY_START_OF_STREAM
        || msg == MFT_MESSAGE_NOTIFY_END_OF_STREAM
    {
        return S_OK;
    }
    S_OK
}

unsafe extern "win64" fn mft_process_input(
    this: PH264Enc,
    id: DWORD,
    sample: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }

    let (in_spec, idr_id) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref inp) = st.input else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending_out.len() >= 4 {
            return MF_E_NOTACCEPTING;
        }
        (inp.clone(), st.idr_counter)
    };

    let Some((raw_bytes, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };

    // Convert input frame (NV12/YV12/IYUV/YUY2) to tightly-packed IYUV for H.264 I_PCM encoding.
    let iyuv_spec = VideoStreamSpec {
        format: VideoPixelFormat::Iyuv,
        subtype: VideoPixelFormat::Iyuv.mf_subtype(),
        width: in_spec.width,
        height: in_spec.height,
        stride: VideoPixelFormat::Iyuv.default_stride(in_spec.width),
        top_down: true,
        rc_source: [0; 4],
        rc_target: [0; 4],
        frame_rate: in_spec.frame_rate,
        pixel_aspect: in_spec.pixel_aspect,
        avg_time_per_frame: in_spec.avg_time_per_frame,
    };

    let iyuv_bytes = if in_spec.format == VideoPixelFormat::Iyuv
        && in_spec.stride == iyuv_spec.stride
        && in_spec.top_down
    {
        raw_bytes
    } else {
        let Some(rgba) = decode_frame_to_rgba(&in_spec, &raw_bytes) else {
            return E_INVALIDARG;
        };
        let mut dst = vec![0u8; iyuv_spec.frame_byte_size()];
        if !encode_rgba_to_frame(&iyuv_spec, &rgba, &mut dst) {
            return E_INVALIDARG;
        }
        dst
    };

    let Some(annex_b) =
        encode_yuv420p_to_h264_annex_b(in_spec.width, in_spec.height, &iyuv_bytes, idr_id)
    else {
        return E_INVALIDARG;
    };

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.idr_counter = st.idr_counter.wrapping_add(1);
    st.pending_out.push_back(EncodedAccessUnit {
        data: annex_b,
        timestamp: ts,
        duration: dur,
    });
    S_OK
}

unsafe extern "win64" fn mft_process_output(
    this: PH264Enc,
    _flags: DWORD,
    count: DWORD,
    p_samples: *mut MftOutputDataBuffer,
    pdw_status: *mut DWORD,
) -> HRESULT {
    if !pdw_status.is_null() {
        ptr::write_unaligned(pdw_status, 0);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if p_samples.is_null() {
        return E_POINTER;
    }

    let maybe_au = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input.is_none() || st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        st.pending_out.pop_front()
    };

    let Some(au) = maybe_au else {
        return MF_E_TRANSFORM_NEED_MORE_INPUT;
    };

    let mut out_buf = ptr::read_unaligned(p_samples);
    out_buf.dw_status = 0;
    let hr = write_mf_sample(&mut out_buf.p_sample, &au.data, au.timestamp, au.duration);
    if hr != S_OK {
        return hr;
    }
    if !out_buf.p_sample.is_null() {
        let _ = mf_attr_set_u32(out_buf.p_sample, &MFSAMPLE_EXTENSION_CLEAN_POINT, 1);
    }
    ptr::write_unaligned(p_samples, out_buf);
    S_OK
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PCF,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    create_h264_encoder(&iid, ppv)
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_MSH264EncoderMFT {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner);
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::mfplat::format_helpers::MF_VIDEO_FORMAT_NV12;

    #[test]
    fn encode_nv12_frame_to_annex_b_h264() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSH264EncoderMFT, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut mft as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // Configure 16x16 NV12 input type
            let mut in_mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut in_mt), S_OK);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
            let _ = mf_attr_set_u64(in_mt, &MF_MT_FRAME_SIZE, (16u64 << 32) | 16);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);
            com_call_release(in_mt);

            // Configure 16x16 H.264 output type
            let mut out_mt: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, (&mut out_mt as *mut *mut c_void) as u64),
                S_OK
            );
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);
            com_call_release(out_mt);

            // Submit a 16x16 NV12 sample (256 Y + 128 UV = 384 bytes)
            let nv12 = vec![0x80u8; 16 * 16 * 3 / 2];
            let mut in_sample: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_sample, &nv12, Some(100_000), Some(333_333)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_sample as u64, 0), S_OK);
            com_call_release(in_sample);

            // Pull encoded H.264 Annex-B sample
            let mut odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let mut status = 0u32;
            let hr = crate::com::com_call_slot_raw(
                mft,
                25,
                &[
                    0,
                    1,
                    (&mut odb as *mut MftOutputDataBuffer) as u64,
                    (&mut status as *mut u32) as u64,
                ],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!odb.p_sample.is_null());

            let (h264, ts, dur) = read_mf_sample(odb.p_sample).expect("encoded sample");
            assert_eq!(ts, Some(100_000));
            assert_eq!(dur, Some(333_333));
            // Verify Annex-B SPS (00 00 00 01 67), PPS (00 00 00 01 68), and IDR (00 00 00 01 65)
            assert_eq!(&h264[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);
            assert!(h264.windows(5).any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x68]));
            assert!(h264.windows(5).any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x65]));

            com_call_release(odb.p_sample);
            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
