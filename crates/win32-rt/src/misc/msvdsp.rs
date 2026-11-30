// Ported from Wine 11.23 dlls/msvdsp/ (LGPL-2.1-or-later)

//! `msvdsp.dll`: Windows Media Video DSP Objects (`CLSID_CFrameRateConvertDmo`
//! and `CLSID_CColorControlDmo`).
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Implements multi-interface COM objects (`IMediaObject`,
//! `IMFTransform`, `IPropertyStore`) supporting:
//! - `CLSID_CFrameRateConvertDmo`: video frame-rate conversion with timestamp
//!   pacing (frame drop / duplication according to configured `MF_MT_FRAME_RATE`).
//! - `CLSID_CColorControlDmo`: real-time brightness, contrast, hue, and
//!   saturation adjustment across RGB/YUV formats via `crate::misc::colorcnv`.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_qi, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    create_video_mf_media_type, decode_frame_to_rgba, encode_rgba_to_frame, mf_attr_set_guid,
    parse_video_dmo_media_type, parse_video_mf_media_type, read_dmo_buffer, read_mf_sample,
    write_dmo_buffer, write_mf_sample, write_video_dmo_media_type, DmoMediaType,
    DmoOutputDataBuffer, MftInputStreamInfo, PropVariantRaw, PropertyKey, VideoStreamSpec,
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, DMO_E_INVALIDSTREAMINDEX, DMO_E_NOTACCEPTING,
    DMO_E_NO_MORE_ITEMS, DMO_E_TYPE_NOT_ACCEPTED, DMO_E_TYPE_NOT_SET,
    DMO_INPUT_DATA_BUFFERF_SYNCPOINT, DMO_INPUT_DATA_BUFFERF_TIME,
    DMO_INPUT_DATA_BUFFERF_TIMELENGTH, DMO_INPUT_STATUSF_ACCEPT_DATA,
    DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE, DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER,
    DMO_INPUT_STREAMF_WHOLE_SAMPLES, DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE,
    DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT, DMO_OUTPUT_DATA_BUFFERF_TIME,
    DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH, DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
    DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES,
    DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER, DMO_SET_TYPEF_CLEAR, DMO_SET_TYPEF_TEST_ONLY,
    IID_IMediaObject, IID_IPropertyStore, MFT_INPUT_STATUS_ACCEPT_DATA,
    MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE, MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER,
    MFT_INPUT_STREAM_WHOLE_SAMPLES, MFT_OUTPUT_STATUS_SAMPLE_READY,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_OUTPUT_STREAM_WHOLE_SAMPLES,
    MFT_SET_TYPE_TEST_ONLY, SUPPORTED_VIDEO_FORMATS,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_FLUSH,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO;
use crate::misc::mfplat::{
    MFCreateMediaType, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING,
    MF_E_NO_MORE_TYPES, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// CLSIDs & Color Control Property Keys
// ============================================================================

pub const CLSID_CFrameRateConvertDmo: Guid = guid("01f36ce2-0907-4d8b-979d-f151be91c883");
pub const CLSID_CColorControlDmo: Guid = guid("798059f0-89ca-4160-b325-aeb48efe4f9a");

const COLOR_PROP_FMTID: Guid = guid("174fb0ec-2635-45e1-8766-1f0d0f32e078");
pub(crate) const MFPKEY_COLOR_BRIGHTNESS: PropertyKey = PropertyKey { fmtid: COLOR_PROP_FMTID, pid: 1 };
pub(crate) const MFPKEY_COLOR_CONTRAST: PropertyKey = PropertyKey { fmtid: COLOR_PROP_FMTID, pid: 2 };
pub(crate) const MFPKEY_COLOR_HUE: PropertyKey = PropertyKey { fmtid: COLOR_PROP_FMTID, pid: 3 };
pub(crate) const MFPKEY_COLOR_SATURATION: PropertyKey = PropertyKey { fmtid: COLOR_PROP_FMTID, pid: 4 };

const VT_R4: u16 = 4;
const VT_R8: u16 = 5;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Pure-Rust Color Control Adjustment Kernel
// ============================================================================

fn prop_as_f32(pv: &PropVariantRaw) -> Option<f32> {
    match pv.vt {
        VT_R4 => {
            let v = f32::from_bits((pv.val1 & 0xFFFF_FFFF) as u32);
            v.is_finite().then_some(v)
        }
        VT_R8 => {
            let v = f64::from_bits(pv.val1) as f32;
            v.is_finite().then_some(v)
        }
        _ => None,
    }
}

/// Apply brightness (`[-1, 1]`), contrast (`[-1, 1]`), saturation (`[-1, 1]`),
/// and hue (`[-180, 180]` deg) adjustments to top-down RGBA8 pixels in-place.
fn apply_color_control_rgba(
    rgba: &mut [u8],
    brightness: f32,
    contrast: f32,
    saturation: f32,
    hue_deg: f32,
) {
    if brightness == 0.0 && contrast == 0.0 && saturation == 0.0 && hue_deg == 0.0 {
        return;
    }
    let c_gain = (1.0 + contrast).clamp(0.0, 4.0);
    let s_gain = (1.0 + saturation).clamp(0.0, 4.0);
    let rad = hue_deg.to_radians();
    let cos_h = rad.cos();
    let sin_h = rad.sin();
    let b_off = brightness * 255.0;

    for px in rgba.chunks_exact_mut(4) {
        let mut r = px[0] as f32;
        let mut g = px[1] as f32;
        let mut b = px[2] as f32;

        // Contrast around midpoint 128 + brightness shift
        r = (r - 128.0) * c_gain + 128.0 + b_off;
        g = (g - 128.0) * c_gain + 128.0 + b_off;
        b = (b - 128.0) * c_gain + 128.0 + b_off;

        // Saturation & hue rotation in YCbCr-like luma/chroma plane
        if s_gain != 1.0 || hue_deg != 0.0 {
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            let u = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
            let v = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
            let u2 = (u * cos_h - v * sin_h) * s_gain;
            let v2 = (u * sin_h + v * cos_h) * s_gain;
            r = y + 1.402 * v2;
            g = y - 0.344_136 * u2 - 0.714_136 * v2;
            b = y + 1.772 * u2;
        }

        px[0] = r.round().clamp(0.0, 255.0) as u8;
        px[1] = g.round().clamp(0.0, 255.0) as u8;
        px[2] = b.round().clamp(0.0, 255.0) as u8;
    }
}

fn parse_frame_rate(frame_rate: u64) -> (i128, i128) {
    let num = (frame_rate >> 32) as i128;
    let den = (frame_rate & 0xFFFF_FFFF) as i128;
    if num > 0 && den > 0 {
        (num, den)
    } else {
        (30, 1)
    }
}

fn frame_duration_hns(frame_rate: u64) -> i64 {
    let (num, den) = parse_frame_rate(frame_rate);
    ((10_000_000i128 * den + (num / 2)) / num).clamp(1, i64::MAX as i128) as i64
}

fn frame_timestamp_hns(base_ts: i64, frame_index: u64, frame_rate: u64) -> i64 {
    let (num, den) = parse_frame_rate(frame_rate);
    let offset = ((frame_index as i128) * 10_000_000i128 * den + (num / 2)) / num;
    base_ts.saturating_add(offset.clamp(0, i64::MAX as i128) as i64)
}

// ============================================================================
// Multi-Interface Video DSP Object (`IMediaObject` + `IMFTransform` + `IPropertyStore`)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoDspKind {
    FrameRateConvert,
    ColorControl,
}

struct QueuedFrame {
    data: Vec<u8>,
    flags: u32,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct VideoDspState {
    kind: VideoDspKind,
    input: Option<VideoStreamSpec>,
    output: Option<VideoStreamSpec>,
    out_queue: VecDeque<QueuedFrame>,
    out_base_ts: Option<i64>,
    out_frame_index: u64,
    props: HashMap<PropertyKey, PropVariantRaw>,
}

impl VideoDspState {
    fn new(kind: VideoDspKind) -> Self {
        Self {
            kind,
            input: None,
            output: None,
            out_queue: VecDeque::new(),
            out_base_ts: None,
            out_frame_index: 0,
            props: HashMap::new(),
        }
    }

    fn reset_pacing(&mut self) {
        self.out_queue.clear();
        self.out_base_ts = None;
        self.out_frame_index = 0;
    }

    fn process_frame(&mut self, raw: &[u8], flags: u32, ts: Option<i64>, dur: Option<i64>) -> bool {
        let (Some(ref in_spec), Some(ref out_spec)) = (&self.input, &self.output) else {
            return false;
        };
        let Some(mut rgba) = decode_frame_to_rgba(in_spec, raw) else {
            return false;
        };

        if self.kind == VideoDspKind::ColorControl {
            let br = self.props.get(&MFPKEY_COLOR_BRIGHTNESS).and_then(prop_as_f32).unwrap_or(0.0);
            let ct = self.props.get(&MFPKEY_COLOR_CONTRAST).and_then(prop_as_f32).unwrap_or(0.0);
            let hu = self.props.get(&MFPKEY_COLOR_HUE).and_then(prop_as_f32).unwrap_or(0.0);
            let sa = self.props.get(&MFPKEY_COLOR_SATURATION).and_then(prop_as_f32).unwrap_or(0.0);
            apply_color_control_rgba(&mut rgba, br, ct, sa, hu);
        }

        let mut dst = vec![0u8; out_spec.frame_byte_size()];
        if !encode_rgba_to_frame(out_spec, &rgba, &mut dst) {
            return false;
        }

        if self.kind == VideoDspKind::FrameRateConvert {
            let out_rate = out_spec.frame_rate;
            let in_dur = dur.unwrap_or_else(|| frame_duration_hns(in_spec.frame_rate));
            let base = match (self.out_base_ts, ts) {
                (Some(b), Some(t)) => {
                    let cur = frame_timestamp_hns(b, self.out_frame_index, out_rate);
                    let nom = frame_duration_hns(out_rate);
                    if cur < t.saturating_sub(nom) || cur > t.saturating_add(in_dur.saturating_mul(4)) {
                        self.out_base_ts = Some(t);
                        self.out_frame_index = 0;
                        t
                    } else {
                        b
                    }
                }
                (Some(b), None) => b,
                (None, Some(t)) => {
                    self.out_base_ts = Some(t);
                    self.out_frame_index = 0;
                    t
                }
                (None, None) => {
                    self.out_base_ts = Some(0);
                    self.out_frame_index = 0;
                    0
                }
            };
            let start_ts = ts.unwrap_or_else(|| frame_timestamp_hns(base, self.out_frame_index, out_rate));
            let end_ts = start_ts.saturating_add(in_dur.max(1));
            // Emit 0, 1, or N output frames covering [start_ts, end_ts) at the exact rational target rate
            let mut emitted = 0usize;
            while emitted < 8 {
                let cur_ts = frame_timestamp_hns(base, self.out_frame_index, out_rate);
                if cur_ts >= end_ts {
                    break;
                }
                let next_ts = frame_timestamp_hns(base, self.out_frame_index + 1, out_rate);
                let out_dur = next_ts.saturating_sub(cur_ts).max(1);
                self.out_queue.push_back(QueuedFrame {
                    data: dst.clone(),
                    flags,
                    timestamp: Some(cur_ts),
                    duration: Some(out_dur),
                });
                self.out_frame_index = self.out_frame_index.saturating_add(1);
                emitted += 1;
            }
        } else {
            self.out_queue.push_back(QueuedFrame {
                data: dst,
                flags,
                timestamp: ts,
                duration: dur,
            });
        }
        true
    }
}

#[repr(C)]
struct VideoDspObj {
    vtbl_dmo: *const usize,
    vtbl_mft: *const usize,
    vtbl_props: *const usize,
    refs: AtomicU32,
    state: Mutex<VideoDspState>,
}

fn dmo_vtbl() -> *const usize {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dmo_qi as *const () as usize,
            dmo_add_ref as *const () as usize,
            dmo_release as *const () as usize,
            dmo_get_stream_count as *const () as usize,
            dmo_get_input_stream_info as *const () as usize,
            dmo_get_output_stream_info as *const () as usize,
            dmo_get_input_type as *const () as usize,
            dmo_get_output_type as *const () as usize,
            dmo_set_input_type as *const () as usize,
            dmo_set_output_type as *const () as usize,
            dmo_get_input_current_type as *const () as usize,
            dmo_get_output_current_type as *const () as usize,
            dmo_get_input_size_info as *const () as usize,
            dmo_get_output_size_info as *const () as usize,
            dmo_get_input_max_latency as *const () as usize,
            dmo_set_input_max_latency as *const () as usize,
            dmo_flush as *const () as usize,
            dmo_discontinuity as *const () as usize,
            dmo_allocate_streaming_resources as *const () as usize,
            dmo_free_streaming_resources as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ]
    })
}

fn mft_vtbl() -> *const usize {
    static V: OnceLock<[usize; 26]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            mft_qi as *const () as usize,
            mft_add_ref as *const () as usize,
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

fn props_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            props_qi as *const () as usize,
            props_add_ref as *const () as usize,
            props_release as *const () as usize,
            props_get_count as *const () as usize,
            props_get_at as *const () as usize,
            props_get_value as *const () as usize,
            props_set_value as *const () as usize,
            props_commit as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn obj_from_dmo(this: usize) -> *mut VideoDspObj {
    this as *mut VideoDspObj
}
#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut VideoDspObj {
    let off = offset_of!(VideoDspObj, vtbl_mft);
    if this <= off { ptr::null_mut() } else { (this - off) as *mut VideoDspObj }
}
#[inline]
unsafe fn obj_from_props(this: usize) -> *mut VideoDspObj {
    let off = offset_of!(VideoDspObj, vtbl_props);
    if this <= off { ptr::null_mut() } else { (this - off) as *mut VideoDspObj }
}

unsafe fn dsp_qi(obj: *mut VideoDspObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as usize;
    let target = if iid == IID_IUnknown || iid == IID_IMediaObject {
        base
    } else if iid == IID_IMFTransform {
        base + offset_of!(VideoDspObj, vtbl_mft)
    } else if iid == IID_IPropertyStore {
        base + offset_of!(VideoDspObj, vtbl_props)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn dsp_add_ref(obj: *mut VideoDspObj) -> u32 {
    if obj.is_null() { return 0; }
    (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn dsp_release(obj: *mut VideoDspObj) -> u32 {
    if obj.is_null() { return 0; }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    dsp_qi(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 { dsp_add_ref(obj_from_dmo(this)) }
unsafe extern "win64" fn dmo_release(this: usize) -> u32 { dsp_release(obj_from_dmo(this)) }
unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    dsp_qi(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 { dsp_add_ref(obj_from_mft(this)) }
unsafe extern "win64" fn mft_release(this: usize) -> u32 { dsp_release(obj_from_mft(this)) }
unsafe extern "win64" fn props_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    dsp_qi(obj_from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: usize) -> u32 { dsp_add_ref(obj_from_props(this)) }
unsafe extern "win64" fn props_release(this: usize) -> u32 { dsp_release(obj_from_props(this)) }

// --- IMediaObject ---

unsafe extern "win64" fn dmo_get_stream_count(this: usize, ci: *mut DWORD, co: *mut DWORD) -> HRESULT {
    if obj_from_dmo(this).is_null() { return E_INVALIDARG; }
    if ci.is_null() || co.is_null() { return E_POINTER; }
    ptr::write_unaligned(ci, 1);
    ptr::write_unaligned(co, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_input_stream_info(this: usize, idx: DWORD, f: *mut DWORD) -> HRESULT {
    if obj_from_dmo(this).is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if f.is_null() { return E_POINTER; }
    ptr::write_unaligned(
        f,
        DMO_INPUT_STREAMF_WHOLE_SAMPLES
            | DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
    S_OK
}
unsafe extern "win64" fn dmo_get_output_stream_info(this: usize, idx: DWORD, f: *mut DWORD) -> HRESULT {
    if obj_from_dmo(this).is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if f.is_null() { return E_POINTER; }
    ptr::write_unaligned(
        f,
        DMO_OUTPUT_STREAMF_WHOLE_SAMPLES
            | DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
    S_OK
}
unsafe extern "win64" fn dmo_get_input_type(this: usize, idx: DWORD, tidx: DWORD, pmt: *mut DmoMediaType) -> HRESULT {
    if obj_from_dmo(this).is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(tidx as usize) else { return DMO_E_NO_MORE_ITEMS; };
    if pmt.is_null() { return S_OK; }
    ptr::write_unaligned(
        pmt,
        DmoMediaType {
            majortype: MF_MEDIA_TYPE_VIDEO,
            subtype: fmt.dmo_subtype(),
            b_fixed_size_samples: 1,
            b_temporal_compression: 0,
            l_sample_size: 0,
            formattype: Guid::ZERO,
            p_unk: ptr::null_mut(),
            cb_format: 0,
            pb_format: ptr::null_mut(),
        },
    );
    S_OK
}
unsafe extern "win64" fn dmo_get_output_type(this: usize, idx: DWORD, tidx: DWORD, pmt: *mut DmoMediaType) -> HRESULT {
    dmo_get_input_type(this, idx, tidx, pmt)
}
unsafe extern "win64" fn dmo_set_input_type(this: usize, idx: DWORD, pmt: *const DmoMediaType, flags: DWORD) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.input = None;
        st.out_queue.clear();
        return S_OK;
    }
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.input = Some(spec);
        st.out_queue.clear();
    }
    S_OK
}
unsafe extern "win64" fn dmo_set_output_type(this: usize, idx: DWORD, pmt: *const DmoMediaType, flags: DWORD) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 || pmt.is_null() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.output = None;
        st.out_queue.clear();
        return S_OK;
    }
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref inp) = st.input {
        if inp.width != spec.width || inp.height != spec.height {
            return DMO_E_TYPE_NOT_ACCEPTED;
        }
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        st.output = Some(spec);
        st.out_queue.clear();
    }
    S_OK
}
unsafe extern "win64" fn dmo_get_input_current_type(this: usize, idx: DWORD, pmt: *mut DmoMediaType) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let spec = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input.clone();
    let Some(spec) = spec else { return DMO_E_TYPE_NOT_SET; };
    write_video_dmo_media_type(pmt, &spec, true)
}
unsafe extern "win64" fn dmo_get_output_current_type(this: usize, idx: DWORD, pmt: *mut DmoMediaType) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    let spec = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).output.clone();
    let Some(spec) = spec else { return DMO_E_TYPE_NOT_SET; };
    write_video_dmo_media_type(pmt, &spec, true)
}
unsafe extern "win64" fn dmo_get_input_size_info(
    this: usize, idx: DWORD, ps: *mut DWORD, pl: *mut DWORD, pa: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if ps.is_null() || pl.is_null() || pa.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref inp) = st.input else { return DMO_E_TYPE_NOT_SET; };
    ptr::write_unaligned(ps, inp.frame_byte_size() as u32);
    ptr::write_unaligned(pl, 0);
    ptr::write_unaligned(pa, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_output_size_info(
    this: usize, idx: DWORD, ps: *mut DWORD, pa: *mut DWORD,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if ps.is_null() || pa.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref out_s) = st.output else { return DMO_E_TYPE_NOT_SET; };
    ptr::write_unaligned(ps, out_s.frame_byte_size() as u32);
    ptr::write_unaligned(pa, 1);
    S_OK
}
unsafe extern "win64" fn dmo_get_input_max_latency(_this: usize, _idx: DWORD, _l: *mut i64) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn dmo_set_input_max_latency(_this: usize, _idx: DWORD, _l: i64) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn dmo_flush(this: usize) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.reset_pacing();
    S_OK
}
unsafe extern "win64" fn dmo_discontinuity(_this: usize, _idx: DWORD) -> HRESULT { S_OK }
unsafe extern "win64" fn dmo_allocate_streaming_resources(_this: usize) -> HRESULT { S_OK }
unsafe extern "win64" fn dmo_free_streaming_resources(this: usize) -> HRESULT { dmo_flush(this) }
unsafe extern "win64" fn dmo_get_input_status(this: usize, idx: DWORD, pf: *mut DWORD) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if pf.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() || st.output.is_none() { return DMO_E_TYPE_NOT_SET; }
    ptr::write_unaligned(pf, if st.out_queue.is_empty() { DMO_INPUT_STATUSF_ACCEPT_DATA } else { 0 });
    S_OK
}
unsafe extern "win64" fn dmo_process_input(
    this: usize, idx: DWORD, p_buf: *mut c_void, flags: DWORD, ts: i64, dur: i64,
) -> HRESULT {
    let obj = obj_from_dmo(this);
    if obj.is_null() { return E_INVALIDARG; }
    if idx != 0 { return DMO_E_INVALIDSTREAMINDEX; }
    if p_buf.is_null() { return E_POINTER; }
    {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input.is_none() || st.output.is_none() { return DMO_E_TYPE_NOT_SET; }
        if !st.out_queue.is_empty() { return DMO_E_NOTACCEPTING; }
    }
    let Some(raw) = read_dmo_buffer(p_buf) else { return E_INVALIDARG; };
    let t = if (flags & DMO_INPUT_DATA_BUFFERF_TIME) != 0 { Some(ts) } else { None };
    let d = if (flags & DMO_INPUT_DATA_BUFFERF_TIMELENGTH) != 0 { Some(dur) } else { None };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.process_frame(&raw, flags, t, d) { S_OK } else { E_INVALIDARG }
}
unsafe extern "win64" fn dmo_process_output(
    this: usize, flags: DWORD, count: DWORD, p_out: *mut DmoOutputDataBuffer, p_stat: *mut DWORD,
) -> HRESULT {
    if !p_stat.is_null() { ptr::write_unaligned(p_stat, 0); }
    let obj = obj_from_dmo(this);
    if obj.is_null() || count != 1 { return E_INVALIDARG; }
    if p_out.is_null() { return E_POINTER; }
    let (frame, more) = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input.is_none() || st.output.is_none() { return DMO_E_TYPE_NOT_SET; }
        let Some(f) = st.out_queue.pop_front() else { return S_FALSE; };
        (f, !st.out_queue.is_empty())
    };
    let mut odb = ptr::read_unaligned(p_out);
    odb.dw_status = 0;
    if odb.p_buffer.is_null() {
        if (flags & DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER) == 0 {
            (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).out_queue.push_front(frame);
            return S_FALSE;
        }
        return S_OK;
    }
    let hr = write_dmo_buffer(odb.p_buffer, &frame.data);
    if hr != S_OK { return hr; }
    if (frame.flags & DMO_INPUT_DATA_BUFFERF_SYNCPOINT) != 0 {
        odb.dw_status |= DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT;
    }
    if let Some(t) = frame.timestamp {
        odb.rt_timestamp = t;
        odb.dw_status |= DMO_OUTPUT_DATA_BUFFERF_TIME;
    }
    if let Some(d) = frame.duration {
        odb.rt_timelength = d;
        odb.dw_status |= DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
    }
    if more {
        odb.dw_status |= DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE;
    }
    ptr::write_unaligned(p_out, odb);
    S_OK
}
unsafe extern "win64" fn dmo_lock(_this: usize, _l: i32) -> HRESULT { S_OK }

// --- IMFTransform ---

unsafe extern "win64" fn mft_get_stream_limits(
    this: usize, imin: *mut DWORD, imax: *mut DWORD, omin: *mut DWORD, omax: *mut DWORD,
) -> HRESULT {
    if obj_from_mft(this).is_null() { return E_INVALIDARG; }
    if imin.is_null() || imax.is_null() || omin.is_null() || omax.is_null() { return E_POINTER; }
    ptr::write_unaligned(imin, 1);
    ptr::write_unaligned(imax, 1);
    ptr::write_unaligned(omin, 1);
    ptr::write_unaligned(omax, 1);
    S_OK
}
unsafe extern "win64" fn mft_get_stream_count(this: usize, ci: *mut DWORD, co: *mut DWORD) -> HRESULT {
    if obj_from_mft(this).is_null() { return E_INVALIDARG; }
    if ci.is_null() || co.is_null() { return E_POINTER; }
    ptr::write_unaligned(ci, 1);
    ptr::write_unaligned(co, 1);
    S_OK
}
unsafe extern "win64" fn mft_get_stream_ids(_t: usize, _a: DWORD, _b: *mut DWORD, _c: DWORD, _d: *mut DWORD) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn mft_get_input_stream_info(this: usize, id: DWORD, info: *mut MftInputStreamInfo) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if info.is_null() { return E_POINTER; }
    let cb = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input.as_ref().map(|s| s.frame_byte_size() as u32).unwrap_or(0);
    ptr::write_unaligned(info, MftInputStreamInfo {
        hns_max_latency: 0,
        dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER | MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
        cb_size: cb,
        cb_max_lookahead: 0,
        cb_alignment: 1,
    });
    S_OK
}
unsafe extern "win64" fn mft_get_output_stream_info(this: usize, id: DWORD, info: *mut MftOutputStreamInfo) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if info.is_null() { return E_POINTER; }
    let cb = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).output.as_ref().map(|s| s.frame_byte_size() as u32).unwrap_or(0);
    ptr::write_unaligned(info, MftOutputStreamInfo {
        dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES | MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
        cb_size: cb,
        cb_alignment: 1,
    });
    S_OK
}
unsafe extern "win64" fn mft_get_attributes(_t: usize, pp: *mut *mut c_void) -> HRESULT { if !pp.is_null() { write_null_out(pp); } E_NOTIMPL }
unsafe extern "win64" fn mft_get_input_stream_attributes(_t: usize, _id: DWORD, pp: *mut *mut c_void) -> HRESULT { if !pp.is_null() { write_null_out(pp); } E_NOTIMPL }
unsafe extern "win64" fn mft_get_output_stream_attributes(_t: usize, _id: DWORD, pp: *mut *mut c_void) -> HRESULT { if !pp.is_null() { write_null_out(pp); } E_NOTIMPL }
unsafe extern "win64" fn mft_delete_input_stream(_t: usize, _id: DWORD) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn mft_add_input_streams(_t: usize, _c: DWORD, _ids: *mut DWORD) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn mft_get_input_available_type(this: usize, id: DWORD, idx: DWORD, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    if obj_from_mft(this).is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(idx as usize) else { return MF_E_NO_MORE_TYPES; };
    let mut mt: *mut c_void = ptr::null_mut();
    let hr = MFCreateMediaType(&mut mt);
    if hr != S_OK || mt.is_null() { return if hr != S_OK { hr } else { E_OUTOFMEMORY }; }
    let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
    let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &fmt.mf_subtype());
    ptr::write_unaligned(pp, mt);
    S_OK
}
unsafe extern "win64" fn mft_get_output_available_type(this: usize, id: DWORD, idx: DWORD, pp: *mut *mut c_void) -> HRESULT {
    mft_get_input_available_type(this, id, idx, pp)
}
unsafe extern "win64" fn mft_set_input_type(this: usize, id: DWORD, p_type: *mut c_void, flags: DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
            st.input = None;
            st.out_queue.clear();
        }
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(p_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.input = Some(spec);
        st.out_queue.clear();
    }
    S_OK
}
unsafe extern "win64" fn mft_set_output_type(this: usize, id: DWORD, p_type: *mut c_void, flags: DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
            st.output = None;
            st.out_queue.clear();
        }
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(p_type) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref inp) = st.input {
        if inp.width != spec.width || inp.height != spec.height {
            return MF_E_INVALIDMEDIATYPE;
        }
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        st.output = Some(spec);
        st.out_queue.clear();
    }
    S_OK
}
unsafe extern "win64" fn mft_get_input_current_type(this: usize, id: DWORD, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    let spec = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).input.clone();
    let Some(spec) = spec else { return MF_E_TRANSFORM_TYPE_NOT_SET; };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => { ptr::write_unaligned(pp, mt); S_OK }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn mft_get_output_current_type(this: usize, id: DWORD, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    let spec = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).output.clone();
    let Some(spec) = spec else { return MF_E_TRANSFORM_TYPE_NOT_SET; };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => { ptr::write_unaligned(pp, mt); S_OK }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn mft_get_input_status(this: usize, id: DWORD, pf: *mut DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if pf.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() || st.output.is_none() { return MF_E_TRANSFORM_TYPE_NOT_SET; }
    ptr::write_unaligned(pf, if st.out_queue.is_empty() { MFT_INPUT_STATUS_ACCEPT_DATA } else { 0 });
    S_OK
}
unsafe extern "win64" fn mft_get_output_status(this: usize, pf: *mut DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if pf.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.input.is_none() || st.output.is_none() { return MF_E_TRANSFORM_TYPE_NOT_SET; }
    ptr::write_unaligned(pf, if !st.out_queue.is_empty() { MFT_OUTPUT_STATUS_SAMPLE_READY } else { 0 });
    S_OK
}
unsafe extern "win64" fn mft_set_output_bounds(_t: usize, _l: i64, _u: i64) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn mft_process_event(_t: usize, _id: DWORD, _e: *mut c_void) -> HRESULT { E_NOTIMPL }
unsafe extern "win64" fn mft_process_message(this: usize, msg: DWORD, _p: usize) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if msg == MFT_MESSAGE_COMMAND_FLUSH {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.reset_pacing();
    }
    S_OK
}
unsafe extern "win64" fn mft_process_input(this: usize, id: DWORD, sample: *mut c_void, _flags: DWORD) -> HRESULT {
    let obj = obj_from_mft(this);
    if obj.is_null() { return E_INVALIDARG; }
    if id != 0 { return MF_E_INVALIDSTREAMNUMBER; }
    if sample.is_null() { return E_POINTER; }
    {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input.is_none() || st.output.is_none() { return MF_E_TRANSFORM_TYPE_NOT_SET; }
        if !st.out_queue.is_empty() { return MF_E_NOTACCEPTING; }
    }
    let Some((raw, ts, dur)) = read_mf_sample(sample) else { return E_INVALIDARG; };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.process_frame(&raw, DMO_INPUT_DATA_BUFFERF_SYNCPOINT, ts, dur) { S_OK } else { E_INVALIDARG }
}
unsafe extern "win64" fn mft_process_output(
    this: usize, _flags: DWORD, count: DWORD, p_out: *mut MftOutputDataBuffer, p_stat: *mut DWORD,
) -> HRESULT {
    if !p_stat.is_null() { ptr::write_unaligned(p_stat, 0); }
    let obj = obj_from_mft(this);
    if obj.is_null() || count != 1 { return E_INVALIDARG; }
    if p_out.is_null() { return E_POINTER; }
    let frame = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.input.is_none() || st.output.is_none() { return MF_E_TRANSFORM_TYPE_NOT_SET; }
        let Some(f) = st.out_queue.pop_front() else { return MF_E_TRANSFORM_NEED_MORE_INPUT; };
        f
    };
    let mut odb = ptr::read_unaligned(p_out);
    odb.dw_status = 0;
    let hr = write_mf_sample(&mut odb.p_sample, &frame.data, frame.timestamp, frame.duration);
    if hr != S_OK { return hr; }
    ptr::write_unaligned(p_out, odb);
    S_OK
}

// --- IPropertyStore ---

unsafe extern "win64" fn props_get_count(this: usize, pc: *mut DWORD) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() { return E_INVALIDARG; }
    if pc.is_null() { return E_POINTER; }
    let n = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).props.len() as u32;
    ptr::write_unaligned(pc, n);
    S_OK
}
unsafe extern "win64" fn props_get_at(this: usize, idx: DWORD, pkey: *mut PropertyKey) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() { return E_INVALIDARG; }
    if pkey.is_null() { return E_POINTER; }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(k) = st.props.keys().nth(idx as usize) else { return E_INVALIDARG; };
    ptr::write_unaligned(pkey, *k);
    S_OK
}
unsafe extern "win64" fn props_get_value(this: usize, pkey: *const PropertyKey, pval: *mut PropVariantRaw) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() { return E_INVALIDARG; }
    if pkey.is_null() || pval.is_null() { return E_POINTER; }
    let key = ptr::read_unaligned(pkey);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let val = st.props.get(&key).copied().unwrap_or_default();
    ptr::write_unaligned(pval, val);
    S_OK
}
unsafe extern "win64" fn props_set_value(this: usize, pkey: *const PropertyKey, pval: *const PropVariantRaw) -> HRESULT {
    let obj = obj_from_props(this);
    if obj.is_null() { return E_INVALIDARG; }
    if pkey.is_null() || pval.is_null() { return E_POINTER; }
    let key = ptr::read_unaligned(pkey);
    let val = ptr::read_unaligned(pval);
    (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).props.insert(key, val);
    S_OK
}
unsafe extern "win64" fn props_commit(_this: usize) -> HRESULT { S_OK }

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner {
    kind: VideoDspKind,
}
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
    if this.is_null() { return 0; }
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
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    let kind = ComObj::inner(this).kind;
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(VideoDspObj {
        vtbl_dmo: dmo_vtbl(),
        vtbl_mft: mft_vtbl(),
        vtbl_props: props_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(VideoDspState::new(kind)),
    }));
    let hr = com_call_qi(obj as *mut c_void, &iid, ppv);
    dsp_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)));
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
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_POINTER; };
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    let kind = if clsid == CLSID_CFrameRateConvertDmo {
        VideoDspKind::FrameRateConvert
    } else if clsid == CLSID_CColorControlDmo {
        VideoDspKind::ColorControl
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner { kind });
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::colorcnv::mf_attr_set_u64;
    use crate::misc::mfplat::format_helpers::{
        MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_RGB32,
    };

    #[test]
    fn color_control_brightness_transform() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CColorControlDmo, &IID_IClassFactory, &mut cf), S_OK);
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_IMFTransform as *const Guid) as u64, (&mut mft as *mut _) as u64),
                S_OK
            );

            // Set +0.25 brightness via IPropertyStore
            let mut ps: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IPropertyStore, &mut ps), S_OK);
            let pv = PropVariantRaw {
                vt: VT_R4,
                val1: (0.25f32).to_bits() as u64,
                ..Default::default()
            };
            assert_eq!(
                com_call_slot(ps, 6, (&MFPKEY_COLOR_BRIGHTNESS as *const _) as u64, (&pv as *const _) as u64, 0),
                S_OK
            );

            let mut mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            let _ = mf_attr_set_guid(mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            let _ = mf_attr_set_u64(mt, &MF_MT_FRAME_SIZE, (2u64 << 32) | 2);
            assert_eq!(com_call_slot(mft, 15, 0, mt as u64, 0), S_OK);
            assert_eq!(com_call_slot(mft, 16, 0, mt as u64, 0), S_OK);
            com_call_release(mt);

            let in_px = vec![100u8; 2 * 2 * 4];
            let mut in_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp, &in_px, Some(0), Some(333_333)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp as u64, 0), S_OK);
            com_call_release(in_samp);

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
                &[0, 1, (&mut odb as *mut _) as u64, (&mut status as *mut _) as u64],
            )
            .unwrap_or(0) as HRESULT;
            assert_eq!(hr, S_OK);
            let (out_px, _, _) = read_mf_sample(odb.p_sample).unwrap();
            assert!(out_px[0] > 150, "expected brightened pixel, got {}", out_px[0]);

            com_call_release(odb.p_sample);
            com_call_release(ps);
            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn frame_rate_converter_doubles_30fps_to_60fps() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CFrameRateConvertDmo, &IID_IClassFactory, &mut cf), S_OK);
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_IMFTransform as *const Guid) as u64, (&mut mft as *mut _) as u64),
                S_OK
            );

            let mut in_mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut in_mt), S_OK);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(in_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            let _ = mf_attr_set_u64(in_mt, &MF_MT_FRAME_SIZE, (2u64 << 32) | 2);
            let _ = mf_attr_set_u64(in_mt, &MF_MT_FRAME_RATE, (30u64 << 32) | 1);
            assert_eq!(com_call_slot(mft, 15, 0, in_mt as u64, 0), S_OK);
            com_call_release(in_mt);

            let mut out_mt: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut out_mt), S_OK);
            let _ = mf_attr_set_guid(out_mt, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let _ = mf_attr_set_guid(out_mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            let _ = mf_attr_set_u64(out_mt, &MF_MT_FRAME_SIZE, (2u64 << 32) | 2);
            let _ = mf_attr_set_u64(out_mt, &MF_MT_FRAME_RATE, (60u64 << 32) | 1);
            assert_eq!(com_call_slot(mft, 16, 0, out_mt as u64, 0), S_OK);
            com_call_release(out_mt);

            let mut in_samp: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_samp, &[42u8; 16], Some(0), Some(333_333)), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_samp as u64, 0), S_OK);
            com_call_release(in_samp);

            // Should yield 2 output frames at 60 fps (~166666 hns each)
            let mut pulled = 0usize;
            for _ in 0..4 {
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
                    &[0, 1, (&mut odb as *mut _) as u64, (&mut status as *mut _) as u64],
                )
                .unwrap_or(0) as HRESULT;
                if hr == S_OK {
                    pulled += 1;
                    com_call_release(odb.p_sample);
                } else {
                    assert_eq!(hr, MF_E_TRANSFORM_NEED_MORE_INPUT);
                    break;
                }
            }
            assert_eq!(pulled, 2);

            com_call_release(mft);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
