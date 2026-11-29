//! `vidreszr.dll` — Windows Media Video Resizer DMO / MFT (`CLSID_CResizerDMO`).
//!
//! Ported from Wine 11.23 `dlls/vidreszr/` (LGPL-2.1-or-later).
//!
//! Implements `IMediaObject`, `IMFTransform`, `IPropertyStore`, and `IPropertyBag`
//! with a pure-Rust pixel-center bilinear resizer supporting arbitrary input/output
//! resolutions, source/destination crop rectangles, and all 12 RGB/YUV formats.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, guid, read_guid, register_vtable_once, write_null_out, ComObj,
    Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::colorcnv::{
    create_video_mf_media_type, decode_frame_to_rgba, encode_rgba_to_frame,
    parse_video_dmo_media_type, parse_video_mf_media_type, read_dmo_buffer, read_mf_sample,
    write_dmo_buffer, write_mf_sample, write_video_dmo_media_type, DmoMediaType,
    DmoOutputDataBuffer, MftInputStreamInfo, PropVariantRaw, PropertyKey, VideoStreamSpec,
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, DMO_E_INVALIDSTREAMINDEX, DMO_E_NOTACCEPTING,
    DMO_E_NO_MORE_ITEMS, DMO_E_TYPE_NOT_ACCEPTED, DMO_E_TYPE_NOT_SET,
    DMO_INPUT_DATA_BUFFERF_SYNCPOINT, DMO_INPUT_DATA_BUFFERF_TIME,
    DMO_INPUT_DATA_BUFFERF_TIMELENGTH, DMO_INPUT_STATUSF_ACCEPT_DATA,
    DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE, DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER,
    DMO_INPUT_STREAMF_WHOLE_SAMPLES, DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT,
    DMO_OUTPUT_DATA_BUFFERF_TIME, DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH,
    DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE, DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER,
    DMO_OUTPUT_STREAMF_WHOLE_SAMPLES, DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER,
    DMO_SET_TYPEF_CLEAR, DMO_SET_TYPEF_TEST_ONLY, IID_IMediaObject, IID_IPropertyBag,
    IID_IPropertyStore, MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER, MFT_INPUT_STREAM_WHOLE_SAMPLES,
    MFT_OUTPUT_STATUS_SAMPLE_READY, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE, MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY, SUPPORTED_VIDEO_FORMATS,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING, MF_E_NO_MORE_TYPES,
};
use crate::strings::from_wide;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_CResizerDMO: Guid = guid("1ea1ea14-48f4-4054-ad1a-e8aee10ac805");

// ============================================================================
// Pure-Rust Bilinear Image Resizer
// ============================================================================

/// Resample a top-down RGBA8 image (`src_w x src_h`) into (`dst_w x dst_h`)
/// using pixel-center bilinear interpolation, honoring an optional non-empty
/// source crop rectangle `[left, top, right, bottom]`.
pub(crate) fn bilinear_resize_rgba(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    rc_src: [i32; 4],
    dst_w: usize,
    dst_h: usize,
) -> Option<Vec<u8>> {
    let src_bytes = src_w.checked_mul(src_h)?.checked_mul(4)?;
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || src.len() < src_bytes {
        return None;
    }

    let (crop_x, crop_y, crop_w, crop_h) = if rc_src[2] > rc_src[0] && rc_src[3] > rc_src[1] {
        let x0 = (rc_src[0].max(0) as usize).min(src_w - 1);
        let y0 = (rc_src[1].max(0) as usize).min(src_h - 1);
        let x1 = (rc_src[2].max(0) as usize).min(src_w).max(x0 + 1);
        let y1 = (rc_src[3].max(0) as usize).min(src_h).max(y0 + 1);
        (x0, y0, x1 - x0, y1 - y0)
    } else {
        (0usize, 0usize, src_w, src_h)
    };

    // Fast path: identical geometry and uncropped.
    if crop_x == 0 && crop_y == 0 && crop_w == src_w && crop_h == src_h && dst_w == src_w && dst_h == src_h {
        return Some(src[..src_bytes].to_vec());
    }

    let mut dst = vec![0u8; dst_w.checked_mul(dst_h)?.checked_mul(4)?];
    let scale_x = crop_w as f64 / dst_w as f64;
    let scale_y = crop_h as f64 / dst_h as f64;
    let min_x = crop_x as f64;
    let max_x = (crop_x + crop_w - 1) as f64;
    let min_y = crop_y as f64;
    let max_y = (crop_y + crop_h - 1) as f64;

    for dy in 0..dst_h {
        let fy = (min_y + (dy as f64 + 0.5) * scale_y - 0.5).clamp(min_y, max_y);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(crop_y + crop_h - 1);
        let wy = fy - y0 as f64;
        let inv_wy = 1.0 - wy;

        for dx in 0..dst_w {
            let fx = (min_x + (dx as f64 + 0.5) * scale_x - 0.5).clamp(min_x, max_x);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(crop_x + crop_w - 1);
            let wx = fx - x0 as f64;
            let inv_wx = 1.0 - wx;

            let p00 = (y0 * src_w + x0) * 4;
            let p10 = (y0 * src_w + x1) * 4;
            let p01 = (y1 * src_w + x0) * 4;
            let p11 = (y1 * src_w + x1) * 4;
            let out = (dy * dst_w + dx) * 4;

            let w00 = inv_wx * inv_wy;
            let w10 = wx * inv_wy;
            let w01 = inv_wx * wy;
            let w11 = wx * wy;

            for c in 0..4 {
                let v = src[p00 + c] as f64 * w00
                    + src[p10 + c] as f64 * w10
                    + src[p01 + c] as f64 * w01
                    + src[p11 + c] as f64 * w11;
                dst[out + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Some(dst)
}

// ============================================================================
// CResizerDMO Multi-Interface COM Object
// ============================================================================

struct PendingResizerFrame {
    rgba: Vec<u8>,
    src_w: usize,
    src_h: usize,
    rc_source: [i32; 4],
    flags: u32,
    timestamp: Option<i64>,
    duration: Option<i64>,
}

struct ResizerState {
    input: Option<VideoStreamSpec>,
    output: Option<VideoStreamSpec>,
    pending: Option<PendingResizerFrame>,
    properties: HashMap<PropertyKey, PropVariantRaw>,
    bag_props: HashMap<String, PropVariantRaw>,
}

impl ResizerState {
    fn new() -> Self {
        Self {
            input: None,
            output: None,
            pending: None,
            properties: HashMap::new(),
            bag_props: HashMap::new(),
        }
    }
}

#[repr(C)]
struct ResizerObj {
    vtbl_dmo: *const usize,
    vtbl_mft: *const usize,
    vtbl_props: *const usize,
    vtbl_bag: *const usize,
    ref_count: AtomicU32,
    state: Mutex<ResizerState>,
}

static DMO_VTBL: OnceLock<[usize; 24]> = OnceLock::new();
static MFT_VTBL: OnceLock<[usize; 26]> = OnceLock::new();
static PROPS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static BAG_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

macro_rules! require_obj {
    ($expr:expr) => {{
        let p = $expr;
        if p.is_null() {
            return E_POINTER;
        }
        p
    }};
}

#[inline]
unsafe fn obj_from_dmo(this: usize) -> *mut ResizerObj {
    if this == 0 {
        ptr::null_mut()
    } else {
        this as *mut ResizerObj
    }
}
#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut ResizerObj {
    let off = offset_of!(ResizerObj, vtbl_mft);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ResizerObj
    }
}
#[inline]
unsafe fn obj_from_props(this: usize) -> *mut ResizerObj {
    let off = offset_of!(ResizerObj, vtbl_props);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ResizerObj
    }
}
#[inline]
unsafe fn obj_from_bag(this: usize) -> *mut ResizerObj {
    let off = offset_of!(ResizerObj, vtbl_bag);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut ResizerObj
    }
}

unsafe fn rz_qi_inner(obj: *mut ResizerObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        base + offset_of!(ResizerObj, vtbl_mft)
    } else if iid == IID_IPropertyStore {
        base + offset_of!(ResizerObj, vtbl_props)
    } else if iid == IID_IPropertyBag {
        base + offset_of!(ResizerObj, vtbl_bag)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn rz_add_ref_inner(obj: *mut ResizerObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn rz_release_inner(obj: *mut ResizerObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
    }
    prev - 1
}

// --- IUnknown thunks ---

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rz_qi_inner(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    rz_add_ref_inner(obj_from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    rz_release_inner(obj_from_dmo(this))
}

unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rz_qi_inner(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
    rz_add_ref_inner(obj_from_mft(this))
}
unsafe extern "win64" fn mft_release(this: usize) -> u32 {
    rz_release_inner(obj_from_mft(this))
}

unsafe extern "win64" fn props_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    rz_qi_inner(obj_from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: usize) -> u32 {
    rz_add_ref_inner(obj_from_props(this))
}
unsafe extern "win64" fn props_release(this: usize) -> u32 {
    rz_release_inner(obj_from_props(this))
}

unsafe extern "win64" fn bag_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rz_qi_inner(obj_from_bag(this), riid, ppv)
}
unsafe extern "win64" fn bag_add_ref(this: usize) -> u32 {
    rz_add_ref_inner(obj_from_bag(this))
}
unsafe extern "win64" fn bag_release(this: usize) -> u32 {
    rz_release_inner(obj_from_bag(this))
}

// --- IMediaObject (slots 3..23) ---

unsafe extern "win64" fn dmo_get_stream_count(
    this: usize,
    pc_in: *mut DWORD,
    pc_out: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if pc_in.is_null() || pc_out.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(pc_in, 1);
    ptr::write_unaligned(pc_out, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        flags,
        DMO_INPUT_STREAMF_WHOLE_SAMPLES
            | DMO_INPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_INPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
    S_OK
}

unsafe extern "win64" fn dmo_get_output_stream_info(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        flags,
        DMO_OUTPUT_STREAMF_WHOLE_SAMPLES
            | DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER
            | DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
    );
    S_OK
}

unsafe extern "win64" fn dmo_get_input_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let spec = VideoStreamSpec {
        format: fmt,
        subtype: fmt.dmo_subtype(),
        width: 0,
        height: 0,
        stride: 0,
        top_down: !fmt.is_rgb(),
        rc_source: [0; 4],
        rc_target: [0; 4],
        frame_rate: 0,
        pixel_aspect: 0,
        avg_time_per_frame: 0,
    };
    write_video_dmo_media_type(pmt, &spec, false)
}

unsafe extern "win64" fn dmo_get_output_type(
    this: usize,
    idx: DWORD,
    type_idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let in_spec = (*obj).state.lock().unwrap().input.clone();
    let spec = match in_spec {
        Some(s) => VideoStreamSpec {
            format: fmt,
            subtype: fmt.dmo_subtype(),
            width: s.width,
            height: s.height,
            stride: fmt.default_stride(s.width),
            top_down: !fmt.is_rgb(),
            rc_source: s.rc_source,
            rc_target: s.rc_target,
            frame_rate: s.frame_rate,
            pixel_aspect: s.pixel_aspect,
            avg_time_per_frame: s.avg_time_per_frame,
        },
        None => VideoStreamSpec {
            format: fmt,
            subtype: fmt.dmo_subtype(),
            width: 0,
            height: 0,
            stride: 0,
            top_down: !fmt.is_rgb(),
            rc_source: [0; 4],
            rc_target: [0; 4],
            frame_rate: 0,
            pixel_aspect: 0,
            avg_time_per_frame: 0,
        },
    };
    write_video_dmo_media_type(pmt, &spec, spec.width > 0)
}

unsafe extern "win64" fn dmo_set_input_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = None;
        st.pending = None;
        return S_OK;
    }
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending = None;
    }
    S_OK
}

unsafe extern "win64" fn dmo_set_output_type(
    this: usize,
    idx: DWORD,
    pmt: *const DmoMediaType,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if (flags & DMO_SET_TYPEF_CLEAR) != 0 {
        (*obj).state.lock().unwrap().output = None;
        return S_OK;
    }
    let spec = match parse_video_dmo_media_type(pmt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if spec.width == 0 || spec.height == 0 {
        return DMO_E_TYPE_NOT_ACCEPTED;
    }
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        st.output = Some(spec);
    }
    S_OK
}

unsafe extern "win64" fn dmo_get_input_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(spec) = (*obj).state.lock().unwrap().input.clone() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_video_dmo_media_type(pmt, &spec, true)
}

unsafe extern "win64" fn dmo_get_output_current_type(
    this: usize,
    idx: DWORD,
    pmt: *mut DmoMediaType,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(spec) = (*obj).state.lock().unwrap().output.clone() else {
        return DMO_E_TYPE_NOT_SET;
    };
    write_video_dmo_media_type(pmt, &spec, true)
}

unsafe extern "win64" fn dmo_get_input_size_info(
    this: usize,
    idx: DWORD,
    pcb_size: *mut DWORD,
    pcb_lookahead: *mut DWORD,
    pcb_align: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pcb_size.is_null() || pcb_lookahead.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let Some(ref inp) = st.input else {
        return DMO_E_TYPE_NOT_SET;
    };
    if st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    ptr::write_unaligned(pcb_size, inp.frame_byte_size() as u32);
    ptr::write_unaligned(pcb_lookahead, 0);
    ptr::write_unaligned(pcb_align, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_output_size_info(
    this: usize,
    idx: DWORD,
    pcb_size: *mut DWORD,
    pcb_align: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if pcb_size.is_null() || pcb_align.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let Some(ref out) = st.output else {
        return DMO_E_TYPE_NOT_SET;
    };
    ptr::write_unaligned(pcb_size, out.frame_byte_size() as u32);
    ptr::write_unaligned(pcb_align, 1);
    S_OK
}

unsafe extern "win64" fn dmo_get_input_max_latency(
    this: usize,
    idx: DWORD,
    _prt: *mut i64,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn dmo_set_input_max_latency(
    this: usize,
    idx: DWORD,
    _rt: i64,
) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn dmo_flush(this: usize) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    (*obj).state.lock().unwrap().pending = None;
    S_OK
}

unsafe extern "win64" fn dmo_discontinuity(this: usize, idx: DWORD) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    S_OK
}

unsafe extern "win64" fn dmo_alloc_streaming(this: usize) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    S_OK
}

unsafe extern "win64" fn dmo_free_streaming(this: usize) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    (*obj).state.lock().unwrap().pending = None;
    S_OK
}

unsafe extern "win64" fn dmo_get_input_status(
    this: usize,
    idx: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    ptr::write_unaligned(
        flags,
        if st.pending.is_none() {
            DMO_INPUT_STATUSF_ACCEPT_DATA
        } else {
            0
        },
    );
    S_OK
}

unsafe extern "win64" fn dmo_process_input(
    this: usize,
    idx: DWORD,
    p_buffer: *mut c_void,
    dw_flags: DWORD,
    rt_timestamp: i64,
    rt_timelength: i64,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    let in_spec = {
        let st = (*obj).state.lock().unwrap();
        let Some(ref inp) = st.input else {
            return DMO_E_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        if st.pending.is_some() {
            return DMO_E_NOTACCEPTING;
        }
        inp.clone()
    };

    let Some(bytes) = read_dmo_buffer(p_buffer) else {
        return E_INVALIDARG;
    };
    let Some(rgba) = decode_frame_to_rgba(&in_spec, &bytes) else {
        return E_INVALIDARG;
    };

    let mut st = (*obj).state.lock().unwrap();
    if st.pending.is_some() {
        return DMO_E_NOTACCEPTING;
    }
    st.pending = Some(PendingResizerFrame {
        rgba,
        src_w: in_spec.width,
        src_h: in_spec.height,
        rc_source: in_spec.rc_source,
        flags: dw_flags,
        timestamp: if (dw_flags & DMO_INPUT_DATA_BUFFERF_TIME) != 0 {
            Some(rt_timestamp)
        } else {
            None
        },
        duration: if (dw_flags & DMO_INPUT_DATA_BUFFERF_TIMELENGTH) != 0 {
            Some(rt_timelength)
        } else {
            None
        },
    });
    S_OK
}

unsafe extern "win64" fn dmo_process_output(
    this: usize,
    dw_flags: DWORD,
    count: DWORD,
    p_outputs: *mut DmoOutputDataBuffer,
    pdw_status: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if !pdw_status.is_null() {
        ptr::write_unaligned(pdw_status, 0);
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if p_outputs.is_null() {
        return E_POINTER;
    }
    let (out_spec, frame) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return DMO_E_TYPE_NOT_SET;
        };
        let Some(frame) = st.pending.take() else {
            return S_FALSE;
        };
        (out, frame)
    };

    let mut out_buf = ptr::read_unaligned(p_outputs);
    out_buf.dw_status = 0;

    if out_buf.p_buffer.is_null() {
        if (dw_flags & DMO_PROCESS_OUTPUT_DISCARD_WHEN_NO_BUFFER) != 0 {
            ptr::write_unaligned(p_outputs, out_buf);
            return S_OK;
        }
        (*obj).state.lock().unwrap().pending = Some(frame);
        return S_FALSE;
    }

    let Some(resized) = bilinear_resize_rgba(
        &frame.rgba,
        frame.src_w,
        frame.src_h,
        frame.rc_source,
        out_spec.width,
        out_spec.height,
    ) else {
        return E_INVALIDARG;
    };
    let Some(out_bytes) = out_spec.frame_byte_size_checked() else {
        return E_INVALIDARG;
    };
    let mut encoded = vec![0u8; out_bytes];
    if !encode_rgba_to_frame(&out_spec, &resized, &mut encoded) {
        return E_INVALIDARG;
    }

    let hr = write_dmo_buffer(out_buf.p_buffer, &encoded);
    if hr != S_OK {
        (*obj).state.lock().unwrap().pending = Some(frame);
        return hr;
    }

    let mut status = 0u32;
    if (frame.flags & DMO_INPUT_DATA_BUFFERF_SYNCPOINT) != 0 {
        status |= DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT;
    }
    if let Some(ts) = frame.timestamp {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIME;
        out_buf.rt_timestamp = ts;
    }
    if let Some(dur) = frame.duration {
        status |= DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH;
        out_buf.rt_timelength = dur;
    }
    out_buf.dw_status = status;
    ptr::write_unaligned(p_outputs, out_buf);
    S_OK
}

unsafe extern "win64" fn dmo_lock(this: usize, _b_lock: i32) -> HRESULT {
    let _obj = require_obj!(obj_from_dmo(this));
    S_OK
}

// --- IMFTransform (slots 3..25) ---

unsafe extern "win64" fn mft_get_stream_limits(
    this: usize,
    in_min: *mut DWORD,
    in_max: *mut DWORD,
    out_min: *mut DWORD,
    out_max: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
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
    this: usize,
    inputs: *mut DWORD,
    outputs: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(inputs, 1);
    ptr::write_unaligned(outputs, 1);
    S_OK
}

unsafe extern "win64" fn mft_get_stream_ids(
    this: usize,
    _in_sz: DWORD,
    _inputs: *mut DWORD,
    _out_sz: DWORD,
    _outputs: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftInputStreamInfo,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let sz = st.input.as_ref().map_or(0, |s| s.frame_byte_size() as u32);
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES
                | MFT_INPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
                | MFT_INPUT_STREAM_FIXED_SAMPLE_SIZE,
            cb_size: sz,
            cb_max_lookahead: 0,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_stream_info(
    this: usize,
    id: DWORD,
    info: *mut MftOutputStreamInfo,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let sz = st.output.as_ref().map_or(0, |s| s.frame_byte_size() as u32);
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES
                | MFT_OUTPUT_STREAM_SINGLE_SAMPLE_PER_BUFFER
                | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            cb_size: sz,
            cb_alignment: 1,
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_attributes(this: usize, out: *mut *mut c_void) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if out.is_null() {
        return E_POINTER;
    }
    MFCreateAttributes(out, 0)
}

unsafe extern "win64" fn mft_get_input_stream_attributes(
    this: usize,
    id: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_output_stream_attributes(
    this: usize,
    id: DWORD,
    out: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_delete_input_stream(this: usize, _id: DWORD) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_add_input_streams(
    this: usize,
    _streams: DWORD,
    _ids: *mut DWORD,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_get_input_available_type(
    this: usize,
    id: DWORD,
    index: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    match create_video_mf_media_type(None, fmt) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_available_type(
    this: usize,
    id: DWORD,
    index: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(&fmt) = SUPPORTED_VIDEO_FORMATS.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let in_spec = (*obj).state.lock().unwrap().input.clone();
    match create_video_mf_media_type(in_spec.as_ref(), fmt) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_set_input_type(
    this: usize,
    id: DWORD,
    mt: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if mt.is_null() {
        let mut st = (*obj).state.lock().unwrap();
        st.input = None;
        st.pending = None;
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(mt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending = None;
    }
    S_OK
}

unsafe extern "win64" fn mft_set_output_type(
    this: usize,
    id: DWORD,
    mt: *mut c_void,
    flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if mt.is_null() {
        (*obj).state.lock().unwrap().output = None;
        return S_OK;
    }
    let spec = match parse_video_mf_media_type(mt) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        st.output = Some(spec);
    }
    S_OK
}

unsafe extern "win64" fn mft_get_input_current_type(
    this: usize,
    id: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(spec) = (*obj).state.lock().unwrap().input.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_output_current_type(
    this: usize,
    id: DWORD,
    out_mt: *mut *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if out_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(out_mt);
    let Some(spec) = (*obj).state.lock().unwrap().output.clone() else {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    };
    match create_video_mf_media_type(Some(&spec), spec.format) {
        Ok(mt) => {
            ptr::write_unaligned(out_mt, mt);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mft_get_input_status(
    this: usize,
    id: DWORD,
    flags: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    ptr::write_unaligned(
        flags,
        if st.pending.is_none() {
            MFT_INPUT_STATUS_ACCEPT_DATA
        } else {
            0
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_get_output_status(this: usize, flags: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    ptr::write_unaligned(
        flags,
        if st.pending.is_some() {
            MFT_OUTPUT_STATUS_SAMPLE_READY
        } else {
            0
        },
    );
    S_OK
}

unsafe extern "win64" fn mft_set_output_bounds(this: usize, _lower: i64, _upper: i64) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_event(
    this: usize,
    id: DWORD,
    _event: *mut c_void,
) -> HRESULT {
    let _obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mft_process_message(this: usize, msg: u32, _param: usize) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    match msg {
        MFT_MESSAGE_COMMAND_FLUSH => {
            (*obj).state.lock().unwrap().pending = None;
            S_OK
        }
        MFT_MESSAGE_COMMAND_DRAIN
        | MFT_MESSAGE_NOTIFY_START_OF_STREAM
        | MFT_MESSAGE_NOTIFY_END_OF_STREAM => S_OK,
        _ => S_OK,
    }
}

unsafe extern "win64" fn mft_process_input(
    this: usize,
    id: DWORD,
    sample: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if id != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }
    let in_spec = {
        let st = (*obj).state.lock().unwrap();
        let Some(ref inp) = st.input else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        if st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending.is_some() {
            return MF_E_NOTACCEPTING;
        }
        inp.clone()
    };

    let Some((bytes, ts, dur)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let Some(rgba) = decode_frame_to_rgba(&in_spec, &bytes) else {
        return E_INVALIDARG;
    };

    let mut st = (*obj).state.lock().unwrap();
    if st.pending.is_some() {
        return MF_E_NOTACCEPTING;
    }
    st.pending = Some(PendingResizerFrame {
        rgba,
        src_w: in_spec.width,
        src_h: in_spec.height,
        rc_source: in_spec.rc_source,
        flags: 0,
        timestamp: ts,
        duration: dur,
    });
    S_OK
}

unsafe extern "win64" fn mft_process_output(
    this: usize,
    _flags: DWORD,
    count: DWORD,
    samples: *mut MftOutputDataBuffer,
    status: *mut DWORD,
) -> HRESULT {
    let obj = require_obj!(obj_from_mft(this));
    if !status.is_null() {
        ptr::write_unaligned(status, 0);
    }
    if count != 1 {
        return E_INVALIDARG;
    }
    if samples.is_null() {
        return E_POINTER;
    }
    let (out_spec, frame) = {
        let mut st = (*obj).state.lock().unwrap();
        if st.input.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        let Some(out) = st.output.clone() else {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        };
        let Some(frame) = st.pending.take() else {
            return MF_E_TRANSFORM_NEED_MORE_INPUT;
        };
        (out, frame)
    };

    let Some(resized) = bilinear_resize_rgba(
        &frame.rgba,
        frame.src_w,
        frame.src_h,
        frame.rc_source,
        out_spec.width,
        out_spec.height,
    ) else {
        return E_INVALIDARG;
    };
    let Some(out_bytes) = out_spec.frame_byte_size_checked() else {
        return E_INVALIDARG;
    };
    let mut encoded = vec![0u8; out_bytes];
    if !encode_rgba_to_frame(&out_spec, &resized, &mut encoded) {
        return E_INVALIDARG;
    }

    let mut out_buf = ptr::read_unaligned(samples);
    let hr = write_mf_sample(
        &mut out_buf.p_sample,
        &encoded,
        frame.timestamp,
        frame.duration,
    );
    if hr != S_OK {
        (*obj).state.lock().unwrap().pending = Some(frame);
        return hr;
    }
    out_buf.dw_status = 0;
    out_buf.p_events = ptr::null_mut();
    ptr::write_unaligned(samples, out_buf);
    S_OK
}

// --- IPropertyStore (slots 3..7) ---

unsafe extern "win64" fn props_get_count(this: usize, out: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if out.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    ptr::write_unaligned(out, st.properties.len() as u32);
    S_OK
}

unsafe extern "win64" fn props_get_at(
    this: usize,
    idx: DWORD,
    out_key: *mut PropertyKey,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if out_key.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap();
    let Some(key) = st.properties.keys().nth(idx as usize) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(out_key, *key);
    S_OK
}

unsafe extern "win64" fn props_get_value(
    this: usize,
    key: *const PropertyKey,
    out_pv: *mut PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if key.is_null() || out_pv.is_null() {
        return E_POINTER;
    }
    let k = ptr::read_unaligned(key);
    let st = (*obj).state.lock().unwrap();
    ptr::write_unaligned(out_pv, st.properties.get(&k).copied().unwrap_or_default());
    S_OK
}

unsafe extern "win64" fn props_set_value(
    this: usize,
    key: *const PropertyKey,
    pv: *const PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if key.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let k = ptr::read_unaligned(key);
    let v = ptr::read_unaligned(pv);
    (*obj).state.lock().unwrap().properties.insert(k, v);
    S_OK
}

unsafe extern "win64" fn props_commit(this: usize) -> HRESULT {
    let _obj = require_obj!(obj_from_props(this));
    S_OK
}

// --- IPropertyBag (slots 3..4) ---

unsafe extern "win64" fn bag_read(
    this: usize,
    name: *const u16,
    out_var: *mut PropVariantRaw,
    _err_log: *mut c_void,
) -> HRESULT {
    let obj = require_obj!(obj_from_bag(this));
    if name.is_null() || out_var.is_null() {
        return E_POINTER;
    }
    let key = from_wide(name);
    let st = (*obj).state.lock().unwrap();
    match st.bag_props.get(&key) {
        Some(&v) => {
            ptr::write_unaligned(out_var, v);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn bag_write(
    this: usize,
    name: *const u16,
    var: *const PropVariantRaw,
) -> HRESULT {
    let obj = require_obj!(obj_from_bag(this));
    if name.is_null() || var.is_null() {
        return E_POINTER;
    }
    let key = from_wide(name);
    let val = ptr::read_unaligned(var);
    (*obj).state.lock().unwrap().bag_props.insert(key, val);
    S_OK
}

// ============================================================================
// Vtable Registration & ClassFactory
// ============================================================================

fn dmo_vtable() -> *const usize {
    register_vtable_once(&DMO_VTBL, || {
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
            dmo_alloc_streaming as *const () as usize,
            dmo_free_streaming as *const () as usize,
            dmo_get_input_status as *const () as usize,
            dmo_process_input as *const () as usize,
            dmo_process_output as *const () as usize,
            dmo_lock as *const () as usize,
        ]
    })
}

fn mft_vtable() -> *const usize {
    register_vtable_once(&MFT_VTBL, || {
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

fn props_vtable() -> *const usize {
    register_vtable_once(&PROPS_VTBL, || {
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

fn bag_vtable() -> *const usize {
    register_vtable_once(&BAG_VTBL, || {
        [
            bag_qi as *const () as usize,
            bag_add_ref as *const () as usize,
            bag_release as *const () as usize,
            bag_read as *const () as usize,
            bag_write as *const () as usize,
        ]
    })
}

unsafe fn create_resizer_instance(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(ResizerObj {
        vtbl_dmo: dmo_vtable(),
        vtbl_mft: mft_vtable(),
        vtbl_props: props_vtable(),
        vtbl_bag: bag_vtable(),
        ref_count: AtomicU32::new(1),
        state: Mutex::new(ResizerState::new()),
    }));
    let hr = rz_qi_inner(obj, riid, ppv);
    rz_release_inner(obj);
    hr
}

struct ResizerClassFactory;

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper::<ResizerClassFactory>(
        this as *mut ComObj<ResizerClassFactory>,
        riid,
        ppv,
        &[IID_IClassFactory],
    )
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    crate::com::com_add_ref::<ResizerClassFactory>(this as *mut ComObj<ResizerClassFactory>)
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    crate::com::com_release::<ResizerClassFactory>(this as *mut ComObj<ResizerClassFactory>)
}
unsafe extern "win64" fn cf_create_instance(
    _this: usize,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_resizer_instance(riid, ppv)
}
unsafe extern "win64" fn cf_lock_server(_this: usize, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtable() -> *const usize {
    register_vtable_once(&CF_VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported Win64 Entry Points
// ============================================================================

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
    if clsid != CLSID_CResizerDMO {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), ResizerClassFactory) as *mut c_void;
    let hr = com_call_qi(cf, riid, ppv);
    com_call_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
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
    use crate::com::{com_call_slot, com_call_slot_raw};
    use crate::misc::colorcnv::{mf_attr_set_guid, mf_attr_set_u64};
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_RGB32,
    };
    use crate::misc::mfplat::{MFCreateMediaType, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE};

    #[test]
    fn vidreszr_bilinear_upscale_and_downscale_kernel() {
        // 2x1 horizontal gradient [0, 255] -> 4x1 should produce smooth ramp [0, 64, 191, 255]
        let src: [u8; 8] = [0, 0, 0, 255, 255, 128, 64, 255];
        let up = bilinear_resize_rgba(&src, 2, 1, [0; 4], 4, 1).unwrap();
        assert_eq!(up.len(), 16);
        assert_eq!(up[0], 0);
        assert!((up[4] as i32 - 64).abs() <= 1, "got {}", up[4]);
        assert!((up[8] as i32 - 191).abs() <= 1, "got {}", up[8]);
        assert_eq!(up[12], 255);

        // 4x4 image where each 2x2 block is uniform -> 2x2 downscale preserves exact block values
        let mut src4 = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let val = match (x / 2, y / 2) {
                    (0, 0) => [10, 20, 30, 255],
                    (1, 0) => [100, 110, 120, 255],
                    (0, 1) => [50, 60, 70, 255],
                    _ => [200, 210, 220, 255],
                };
                let o = (y * 4 + x) * 4;
                src4[o..o + 4].copy_from_slice(&val);
            }
        }
        let down = bilinear_resize_rgba(&src4, 4, 4, [0; 4], 2, 2).unwrap();
        assert_eq!(&down[0..4], &[10, 20, 30, 255]);
        assert_eq!(&down[4..8], &[100, 110, 120, 255]);
        assert_eq!(&down[8..12], &[50, 60, 70, 255]);
        assert_eq!(&down[12..16], &[200, 210, 220, 255]);
    }

    #[test]
    fn vidreszr_mft_resize_4x4_to_2x2_and_com_identity() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CResizerDMO, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mft: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IMFTransform as *const Guid as u64,
                    &mut mft as *mut *mut c_void as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            let mut dmo: *mut c_void = ptr::null_mut();
            let mut unk_m: *mut c_void = ptr::null_mut();
            let mut unk_d: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IMediaObject, &mut dmo), S_OK);
            assert_eq!(com_call_qi(mft, &IID_IUnknown, &mut unk_m), S_OK);
            assert_eq!(com_call_qi(dmo, &IID_IUnknown, &mut unk_d), S_OK);
            assert_eq!(unk_m, unk_d);
            com_call_release(unk_m);
            com_call_release(unk_d);
            com_call_release(dmo);

            let mut mt_in: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_in), S_OK);
            mf_attr_set_guid(mt_in, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            mf_attr_set_guid(mt_in, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            mf_attr_set_u64(mt_in, &MF_MT_FRAME_SIZE, (4u64 << 32) | 4);

            let mut mt_out: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_out), S_OK);
            mf_attr_set_guid(mt_out, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            mf_attr_set_guid(mt_out, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
            mf_attr_set_u64(mt_out, &MF_MT_FRAME_SIZE, (2u64 << 32) | 2);

            assert_eq!(com_call_slot(mft, 15, 0, mt_in as u64, 0), S_OK);
            assert_eq!(com_call_slot(mft, 16, 0, mt_out as u64, 0), S_OK);
            com_call_release(mt_in);
            com_call_release(mt_out);

            // Solid BGRX [30, 80, 190, 255] across 4x4 -> 2x2
            let mut src_rgb32 = vec![0u8; 4 * 4 * 4];
            for px in src_rgb32.chunks_exact_mut(4) {
                px.copy_from_slice(&[30, 80, 190, 255]);
            }
            let mut in_sample: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_sample, &src_rgb32, Some(500), Some(100)), S_OK);

            assert_eq!(com_call_slot(mft, 24, 0, in_sample as u64, 0), S_OK);
            let mut odb = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: ptr::null_mut(),
            };
            let mut status = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    mft,
                    25,
                    &[
                        0,
                        1,
                        &mut odb as *mut MftOutputDataBuffer as u64,
                        &mut status as *mut u32 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let (out_bytes, ts, dur) = read_mf_sample(odb.p_sample).unwrap();
            assert_eq!(ts, Some(500));
            assert_eq!(dur, Some(100));
            assert_eq!(out_bytes.len(), 2 * 2 * 4);
            for px in out_bytes.chunks_exact(4) {
                assert_eq!(px, &[30, 80, 190, 255]);
            }

            com_call_release(odb.p_sample);
            com_call_release(in_sample);
            com_call_release(mft);
        }
    }

    #[test]
    fn vidreszr_null_this_and_overflow_guards() {
        unsafe {
            let mut out: *mut c_void = ptr::null_mut();
            let mut flags = 0u32;
            assert_eq!(dmo_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(dmo_add_ref(0), 0);
            assert_eq!(dmo_release(0), 0);
            assert_eq!(dmo_flush(0), E_POINTER);
            assert_eq!(mft_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_qi(4, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(mft_release(0), 0);
            assert_eq!(mft_get_output_status(0, &mut flags), E_POINTER);
            assert_eq!(props_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(props_release(4), 0);
            assert_eq!(bag_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(bag_release(4), 0);
        }
        assert!(bilinear_resize_rgba(&[0u8; 16], usize::MAX, 4, [0; 4], 2, 2).is_none());
        assert!(bilinear_resize_rgba(&[0u8; 16], 2, 2, [0; 4], usize::MAX, 4).is_none());
    }
}
