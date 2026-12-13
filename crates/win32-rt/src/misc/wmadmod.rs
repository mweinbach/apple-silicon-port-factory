//! `wmadmod.dll` — Windows Media Audio Decoder DMO / MFT (`CLSID_CWMADecMediaObject`).
//!
//! Ported from Wine 11.23 `dlls/wmadmod/` (LGPL-2.1-or-later).
//!
//! Implements `IMediaObject`, `IMFTransform`, `IPropertyStore`, and `IPropertyBag`
//! with canonical `IUnknown` identity, supporting `MSAUDIO1`, `WMAUDIO2`, `WMAUDIO3`,
//! and `WMAUDIO_LOSSLESS` input media-type negotiation to PCM/IEEE-float outputs.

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
    read_dmo_buffer, read_mf_sample, DmoMediaType, DmoOutputDataBuffer, MftInputStreamInfo,
    PropVariantRaw, PropertyKey, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION,
    DMO_E_INVALIDSTREAMINDEX, DMO_E_NOTACCEPTING, DMO_E_NO_MORE_ITEMS, DMO_E_TYPE_NOT_ACCEPTED,
    DMO_E_TYPE_NOT_SET, DMO_INPUT_STATUSF_ACCEPT_DATA, DMO_INPUT_STREAMF_WHOLE_SAMPLES,
    DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE, DMO_OUTPUT_STREAMF_WHOLE_SAMPLES, DMO_SET_TYPEF_CLEAR,
    DMO_SET_TYPEF_TEST_ONLY, IID_IMediaObject, IID_IPropertyBag, IID_IPropertyStore,
    MFT_INPUT_STATUS_ACCEPT_DATA, MFT_INPUT_STREAM_WHOLE_SAMPLES, MFT_OUTPUT_STATUS_SAMPLE_READY,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE,
    MFT_OUTPUT_STREAM_WHOLE_SAMPLES, MFT_SET_TYPE_TEST_ONLY,
};
use crate::misc::mf::source_reader::{
    IID_IMFTransform, MftOutputDataBuffer, MftOutputStreamInfo, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_TYPE_NOT_SET, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
};
use crate::misc::mfplat::format_helpers::{
    mediatype_guid, MF_AUDIO_FORMAT_FLOAT, MF_AUDIO_FORMAT_PCM, WAVE_FORMAT_IEEE_FLOAT,
    WAVE_FORMAT_PCM,
};
use crate::misc::mfplat::{
    MFCreateAttributes, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_NOTACCEPTING,
    MF_E_NO_MORE_TYPES,
};
use crate::misc::mp3dmod::{
    create_audio_mf_media_type, parse_audio_dmo_media_type, parse_audio_mf_media_type,
    write_audio_dmo_media_type, AudioStreamSpec,
};
use crate::strings::from_wide;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK,
};

mod wine;
pub(in crate::misc) use wine::create_wine_decoder;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_CWMADecMediaObject: Guid = guid("2eeb4adf-4578-4d10-bca7-bb955f56320a");

pub(crate) const WAVE_FORMAT_MSAUDIO1: u16 = 0x0160;
pub(crate) const WAVE_FORMAT_WMAUDIO2: u16 = 0x0161;
pub(crate) const WAVE_FORMAT_WMAUDIO3: u16 = 0x0162;
pub(crate) const WAVE_FORMAT_WMAUDIO_LOSSLESS: u16 = 0x0163;

pub(crate) const MEDIASUBTYPE_MSAUDIO1: Guid = mediatype_guid(WAVE_FORMAT_MSAUDIO1 as u32);
pub(crate) const MEDIASUBTYPE_WMAUDIO2: Guid = mediatype_guid(WAVE_FORMAT_WMAUDIO2 as u32);
pub(crate) const MEDIASUBTYPE_WMAUDIO3: Guid = mediatype_guid(WAVE_FORMAT_WMAUDIO3 as u32);
pub(crate) const MEDIASUBTYPE_WMAUDIO_LOSSLESS: Guid =
    mediatype_guid(WAVE_FORMAT_WMAUDIO_LOSSLESS as u32);

const WMA_INPUT_SUBTYPES: &[Guid] = &[
    MEDIASUBTYPE_MSAUDIO1,
    MEDIASUBTYPE_WMAUDIO2,
    MEDIASUBTYPE_WMAUDIO3,
    MEDIASUBTYPE_WMAUDIO_LOSSLESS,
];
const WMA_OUTPUT_SUBTYPES: &[Guid] = &[MF_AUDIO_FORMAT_PCM, MF_AUDIO_FORMAT_FLOAT];

// ============================================================================
// CWMADecMediaObject Multi-Interface COM Object
// ============================================================================

struct WmaDecState {
    input: Option<AudioStreamSpec>,
    output: Option<AudioStreamSpec>,
    pending_packet: Option<Vec<u8>>,
    properties: HashMap<PropertyKey, PropVariantRaw>,
    bag_props: HashMap<String, PropVariantRaw>,
}

impl WmaDecState {
    fn new() -> Self {
        Self {
            input: None,
            output: None,
            pending_packet: None,
            properties: HashMap::new(),
            bag_props: HashMap::new(),
        }
    }

    fn output_candidate(&self, idx: usize) -> Option<AudioStreamSpec> {
        let inp = self.input.as_ref()?;
        let list = [
            AudioStreamSpec::pcm(inp.channels, inp.sample_rate, 16),
            AudioStreamSpec::ieee_float(inp.channels, inp.sample_rate),
            AudioStreamSpec::pcm(inp.channels, inp.sample_rate, 24),
            AudioStreamSpec::pcm(inp.channels, inp.sample_rate, 8),
        ];
        list.get(idx).cloned()
    }

    fn validate_output(&self, out: &AudioStreamSpec) -> bool {
        let Some(ref inp) = self.input else {
            return false;
        };
        if out.sample_rate != inp.sample_rate || out.channels != inp.channels {
            return false;
        }
        match out.format_tag {
            WAVE_FORMAT_PCM => matches!(out.bits_per_sample, 8 | 16 | 24),
            WAVE_FORMAT_IEEE_FLOAT => out.bits_per_sample == 32,
            _ => false,
        }
    }
}

#[repr(C)]
struct WmaDecObj {
    vtbl_dmo: *const usize,
    vtbl_mft: *const usize,
    vtbl_props: *const usize,
    vtbl_bag: *const usize,
    ref_count: AtomicU32,
    state: Mutex<WmaDecState>,
    // Only set by the private winegstreamer factory. Standalone instances
    // retain the original DMO, MFT and property vtables unchanged.
    wine: Option<Box<wine::Extension>>,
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
unsafe fn obj_from_dmo(this: usize) -> *mut WmaDecObj {
    if this == 0 {
        ptr::null_mut()
    } else {
        this as *mut WmaDecObj
    }
}
#[inline]
unsafe fn obj_from_mft(this: usize) -> *mut WmaDecObj {
    let off = offset_of!(WmaDecObj, vtbl_mft);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut WmaDecObj
    }
}
#[inline]
unsafe fn obj_from_props(this: usize) -> *mut WmaDecObj {
    let off = offset_of!(WmaDecObj, vtbl_props);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut WmaDecObj
    }
}
#[inline]
unsafe fn obj_from_bag(this: usize) -> *mut WmaDecObj {
    let off = offset_of!(WmaDecObj, vtbl_bag);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut WmaDecObj
    }
}

unsafe fn wma_qi_inner(obj: *mut WmaDecObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        base + offset_of!(WmaDecObj, vtbl_mft)
    } else if iid == IID_IPropertyStore {
        base + offset_of!(WmaDecObj, vtbl_props)
    } else if iid == IID_IPropertyBag {
        base + offset_of!(WmaDecObj, vtbl_bag)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn wma_add_ref(obj: *mut WmaDecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn wma_release(obj: *mut WmaDecObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::Release);
    if prev <= 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

// --- IUnknown thunks ---

unsafe extern "win64" fn dmo_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wma_qi_inner(obj_from_dmo(this), riid, ppv)
}
unsafe extern "win64" fn dmo_add_ref(this: usize) -> u32 {
    wma_add_ref(obj_from_dmo(this))
}
unsafe extern "win64" fn dmo_release(this: usize) -> u32 {
    wma_release(obj_from_dmo(this))
}
unsafe extern "win64" fn mft_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wma_qi_inner(obj_from_mft(this), riid, ppv)
}
unsafe extern "win64" fn mft_add_ref(this: usize) -> u32 {
    wma_add_ref(obj_from_mft(this))
}
unsafe extern "win64" fn mft_release(this: usize) -> u32 {
    wma_release(obj_from_mft(this))
}
unsafe extern "win64" fn props_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    wma_qi_inner(obj_from_props(this), riid, ppv)
}
unsafe extern "win64" fn props_add_ref(this: usize) -> u32 {
    wma_add_ref(obj_from_props(this))
}
unsafe extern "win64" fn props_release(this: usize) -> u32 {
    wma_release(obj_from_props(this))
}
unsafe extern "win64" fn bag_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wma_qi_inner(obj_from_bag(this), riid, ppv)
}
unsafe extern "win64" fn bag_add_ref(this: usize) -> u32 {
    wma_add_ref(obj_from_bag(this))
}
unsafe extern "win64" fn bag_release(this: usize) -> u32 {
    wma_release(obj_from_bag(this))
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
    ptr::write_unaligned(flags, DMO_INPUT_STREAMF_WHOLE_SAMPLES);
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
        DMO_OUTPUT_STREAMF_WHOLE_SAMPLES | DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE,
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
    let Some(&sub) = WMA_INPUT_SUBTYPES.get(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    if pmt.is_null() {
        return S_OK;
    }
    let spec = AudioStreamSpec {
        subtype: sub,
        format_tag: (sub.d1 & 0xFFFF) as u16,
        channels: 0,
        sample_rate: 0,
        avg_bytes_per_sec: 0,
        block_align: 0,
        bits_per_sample: 0,
        extra_data: Vec::new(),
    };
    write_audio_dmo_media_type(pmt, &spec, false)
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
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    let Some(spec) = st.output_candidate(type_idx as usize) else {
        return DMO_E_NO_MORE_ITEMS;
    };
    drop(st);
    if pmt.is_null() {
        return S_OK;
    }
    write_audio_dmo_media_type(pmt, &spec, true)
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
        st.pending_packet = None;
        return S_OK;
    }
    let spec = match parse_audio_dmo_media_type(pmt, WMA_INPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & DMO_SET_TYPEF_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending_packet = None;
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
    let spec = match parse_audio_dmo_media_type(pmt, WMA_OUTPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if !st.validate_output(&spec) {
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
    write_audio_dmo_media_type(pmt, &spec, true)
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
    write_audio_dmo_media_type(pmt, &spec, true)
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
    ptr::write_unaligned(pcb_size, inp.block_align as u32);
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
    ptr::write_unaligned(pcb_size, out.avg_bytes_per_sec.max(8192));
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
    (*obj).state.lock().unwrap().pending_packet = None;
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
    dmo_flush(this)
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
        if st.pending_packet.is_none() {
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
    _dw_flags: DWORD,
    _rt_timestamp: i64,
    _rt_timelength: i64,
) -> HRESULT {
    let obj = require_obj!(obj_from_dmo(this));
    if idx != 0 {
        return DMO_E_INVALIDSTREAMINDEX;
    }
    if p_buffer.is_null() {
        return E_POINTER;
    }
    {
        let st = (*obj).state.lock().unwrap();
        if st.input.is_none() || st.output.is_none() {
            return DMO_E_TYPE_NOT_SET;
        }
        if st.pending_packet.is_some() {
            return DMO_E_NOTACCEPTING;
        }
    }
    let Some(bytes) = read_dmo_buffer(p_buffer) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.pending_packet.is_some() {
        return DMO_E_NOTACCEPTING;
    }
    st.pending_packet = Some(bytes);
    S_OK
}

unsafe extern "win64" fn dmo_process_output(
    this: usize,
    _dw_flags: DWORD,
    count: DWORD,
    p_outputs: *mut DmoOutputDataBuffer,
    pdw_status: *mut DWORD,
) -> HRESULT {
    if !pdw_status.is_null() {
        ptr::write_unaligned(pdw_status, 0);
    }
    let obj = require_obj!(obj_from_dmo(this));
    if count != 1 {
        return E_INVALIDARG;
    }
    if p_outputs.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return DMO_E_TYPE_NOT_SET;
    }
    if st.pending_packet.take().is_none() {
        return S_FALSE;
    }
    drop(st);
    log::warn!(target: "wmadmod", "WMA bitstream decoding is not implemented");
    E_NOTIMPL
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
    let cb = st.input.as_ref().map_or(0, |i| i.block_align as u32);
    ptr::write_unaligned(
        info,
        MftInputStreamInfo {
            hns_max_latency: 0,
            dw_flags: MFT_INPUT_STREAM_WHOLE_SAMPLES,
            cb_size: cb,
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
    let cb = st
        .output
        .as_ref()
        .map_or(8192, |o| o.avg_bytes_per_sec.max(8192));
    ptr::write_unaligned(
        info,
        MftOutputStreamInfo {
            dw_flags: MFT_OUTPUT_STREAM_WHOLE_SAMPLES
                | MFT_OUTPUT_STREAM_FIXED_SAMPLE_SIZE
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
            cb_size: cb,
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
    let Some(&sub) = WMA_INPUT_SUBTYPES.get(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    let spec = AudioStreamSpec {
        subtype: sub,
        format_tag: (sub.d1 & 0xFFFF) as u16,
        channels: 0,
        sample_rate: 0,
        avg_bytes_per_sec: 0,
        block_align: 0,
        bits_per_sample: 0,
        extra_data: Vec::new(),
    };
    match create_audio_mf_media_type(&spec) {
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
    let st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    let Some(spec) = st.output_candidate(index as usize) else {
        return MF_E_NO_MORE_TYPES;
    };
    drop(st);
    match create_audio_mf_media_type(&spec) {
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
        st.pending_packet = None;
        return S_OK;
    }
    let spec = match parse_audio_mf_media_type(mt, WMA_INPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
        let mut st = (*obj).state.lock().unwrap();
        st.input = Some(spec);
        st.pending_packet = None;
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
    let spec = match parse_audio_mf_media_type(mt, WMA_OUTPUT_SUBTYPES) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if !st.validate_output(&spec) {
        return MF_E_INVALIDMEDIATYPE;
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
    match create_audio_mf_media_type(&spec) {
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
    match create_audio_mf_media_type(&spec) {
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
        if st.pending_packet.is_none() {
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
        if st.pending_packet.is_some() {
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
            (*obj).state.lock().unwrap().pending_packet = None;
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
    {
        let st = (*obj).state.lock().unwrap();
        if st.input.is_none() || st.output.is_none() {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if st.pending_packet.is_some() {
            return MF_E_NOTACCEPTING;
        }
    }
    let Some((bytes, _, _)) = read_mf_sample(sample) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap();
    if st.pending_packet.is_some() {
        return MF_E_NOTACCEPTING;
    }
    st.pending_packet = Some(bytes);
    S_OK
}

unsafe extern "win64" fn mft_process_output(
    this: usize,
    _flags: DWORD,
    count: DWORD,
    samples: *mut MftOutputDataBuffer,
    status: *mut DWORD,
) -> HRESULT {
    if !status.is_null() {
        ptr::write_unaligned(status, 0);
    }
    let obj = require_obj!(obj_from_mft(this));
    if count != 1 {
        return E_INVALIDARG;
    }
    if samples.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap();
    if st.input.is_none() || st.output.is_none() {
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    }
    if st.pending_packet.take().is_none() {
        return MF_E_TRANSFORM_NEED_MORE_INPUT;
    }
    drop(st);
    log::warn!(target: "wmadmod", "WMA bitstream decoding (MFT) is not implemented");
    E_NOTIMPL
}

// --- IPropertyStore (slots 3..7) ---

unsafe extern "win64" fn props_get_count(this: usize, out: *mut DWORD) -> HRESULT {
    let obj = require_obj!(obj_from_props(this));
    if out.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(
        out,
        (*obj).state.lock().unwrap().properties.len() as u32,
    );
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
    (*obj)
        .state
        .lock()
        .unwrap()
        .properties
        .insert(k, v);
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
    (*obj)
        .state
        .lock()
        .unwrap()
        .bag_props
        .insert(key, val);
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

unsafe fn create_wma_instance(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(WmaDecObj {
        vtbl_dmo: dmo_vtable(),
        vtbl_mft: mft_vtable(),
        vtbl_props: props_vtable(),
        vtbl_bag: bag_vtable(),
        ref_count: AtomicU32::new(1),
        state: Mutex::new(WmaDecState::new()),
        wine: None,
    }));
    let hr = wma_qi_inner(obj, riid, ppv);
    wma_release(obj);
    hr
}

struct WmaClassFactory;

unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper::<WmaClassFactory>(
        this as *mut ComObj<WmaClassFactory>,
        riid,
        ppv,
        &[IID_IClassFactory],
    )
}
unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
    crate::com::com_add_ref::<WmaClassFactory>(this as *mut ComObj<WmaClassFactory>)
}
unsafe extern "win64" fn cf_release(this: usize) -> u32 {
    crate::com::com_release::<WmaClassFactory>(this as *mut ComObj<WmaClassFactory>)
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
    create_wma_instance(riid, ppv)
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
    if clsid != CLSID_CWMADecMediaObject {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), WmaClassFactory) as *mut c_void;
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
    use crate::misc::colorcnv::{mf_attr_get_guid, mf_attr_set_guid, mf_attr_set_u32, write_mf_sample};
    use crate::misc::mfplat::format_helpers::{
        MF_MEDIA_TYPE_AUDIO, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    };
    use crate::misc::mfplat::{MFCreateMediaType, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE};

    #[test]
    fn wmadmod_mft_type_negotiation_and_honest_notimpl() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_CWMADecMediaObject, &IID_IClassFactory, &mut cf),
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

            // Verify canonical IUnknown across IMediaObject, IMFTransform, IPropertyStore, IPropertyBag
            let mut dmo: *mut c_void = ptr::null_mut();
            let mut ps: *mut c_void = ptr::null_mut();
            let mut pb: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IMediaObject, &mut dmo), S_OK);
            assert_eq!(com_call_qi(mft, &IID_IPropertyStore, &mut ps), S_OK);
            assert_eq!(com_call_qi(mft, &IID_IPropertyBag, &mut pb), S_OK);

            let mut u1: *mut c_void = ptr::null_mut();
            let mut u2: *mut c_void = ptr::null_mut();
            let mut u3: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(mft, &IID_IUnknown, &mut u1), S_OK);
            assert_eq!(com_call_qi(dmo, &IID_IUnknown, &mut u2), S_OK);
            assert_eq!(com_call_qi(ps, &IID_IUnknown, &mut u3), S_OK);
            assert_eq!(u1, u2);
            assert_eq!(u2, u3);
            com_call_release(u1);
            com_call_release(u2);
            com_call_release(u3);
            com_call_release(ps);
            com_call_release(pb);
            com_call_release(dmo);

            // Set WMAUDIO2 48kHz stereo input via IMFTransform
            let mut mt_in: *mut c_void = ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt_in), S_OK);
            mf_attr_set_guid(mt_in, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
            mf_attr_set_guid(mt_in, &MF_MT_SUBTYPE, &MEDIASUBTYPE_WMAUDIO2);
            mf_attr_set_u32(mt_in, &MF_MT_AUDIO_NUM_CHANNELS, 2);
            mf_attr_set_u32(mt_in, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000);

            assert_eq!(com_call_slot(mft, 15, 0, mt_in as u64, 0), S_OK);
            com_call_release(mt_in);

            let mut mt_out: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(mft, 14, 0, 0, &mut mt_out as *mut *mut c_void as u64),
                S_OK
            );
            assert_eq!(
                mf_attr_get_guid(mt_out, &MF_MT_SUBTYPE),
                Some(MF_AUDIO_FORMAT_PCM)
            );
            assert_eq!(com_call_slot(mft, 16, 0, mt_out as u64, 0), S_OK);
            com_call_release(mt_out);

            // Empty ProcessOutput -> MF_E_TRANSFORM_NEED_MORE_INPUT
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
                MF_E_TRANSFORM_NEED_MORE_INPUT
            );

            // Feeding a WMA packet -> ProcessOutput honestly returns E_NOTIMPL
            let mut in_sample: *mut c_void = ptr::null_mut();
            assert_eq!(write_mf_sample(&mut in_sample, &[0x11, 0x22, 0x33, 0x44], None, None), S_OK);
            assert_eq!(com_call_slot(mft, 24, 0, in_sample as u64, 0), S_OK);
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
                E_NOTIMPL
            );

            com_call_release(in_sample);
            com_call_release(mft);
        }
    }

    #[test]
    fn wmadmod_null_this_guards() {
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
            assert_eq!(props_get_count(0, &mut flags), E_POINTER);
            assert_eq!(bag_qi(0, &IID_IUnknown, &mut out), E_POINTER);
            assert_eq!(bag_release(4), 0);
        }
    }
}
